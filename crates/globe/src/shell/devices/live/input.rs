//! Input for a leased device over the lease's socket, in expo serve-sim's format
//! as Simlock documents it: one tag byte, then UTF-8 JSON. The socket belongs
//! to one watch. When that watch ends, its sender is dropped and its flag set,
//! so nothing queued for one lease can reach another.
use super::{Event, InputState, Stopper};
use serde_json::json;
use std::{
    io,
    net::TcpStream,
    sync::{Arc, mpsc},
};
use tungstenite::{Message, WebSocket, stream::MaybeTlsStream};

const TOUCH: u8 = 0x03;
const BUTTON: u8 = 0x04;
const KEY: u8 = 0x06;
const SCREEN: u8 = 0x82;
const ADMITTED: u8 = 0x83;
const SHIFT: u8 = 0xe1;
const ENTER: u8 = 0x28;
const BACKSPACE: u8 = 0x2a;
/// Enough for a test sign-in or a search, as the local Android path allows.
const MOST_TYPED: usize = 256;
pub(in crate::shell::devices) const UNTYPABLE: &str =
    "Type up to 256 letters, digits, spaces or US keyboard symbols.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::shell::devices) enum Phase {
    Begin,
    Move,
    End,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::shell::devices) enum Press {
    Home,
    Back,
    Recents,
    Enter,
    Delete,
}

/// A touch at a fraction of the screen, from 0 to 1 across and down.
pub(in crate::shell::devices) fn touch(phase: Phase, x: f32, y: f32) -> Vec<u8> {
    let kind = match phase {
        Phase::Begin => "begin",
        Phase::Move => "move",
        Phase::End => "end",
    };
    let at = |n: f32| f64::from(if n.is_finite() { n.clamp(0., 1.) } else { 0.5 });
    tagged(TOUCH, &json!({ "type": kind, "x": at(x), "y": at(y) }))
}

/// The messages for one press of a button or key.
pub(in crate::shell::devices) fn press(press: Press) -> Vec<Vec<u8>> {
    let button = |name: &str| vec![tagged(BUTTON, &json!({ "button": name }))];
    match press {
        Press::Home => button("home"),
        Press::Back => button("back"),
        Press::Recents => button("app_switcher"),
        Press::Enter => key(ENTER, false),
        Press::Delete => key(BACKSPACE, false),
    }
}

/// Text as key presses on a US keyboard, which both platforms read.
pub(in crate::shell::devices) fn typed(text: &str) -> Result<Vec<Vec<u8>>, &'static str> {
    if text.is_empty() || text.chars().count() > MOST_TYPED {
        return Err(UNTYPABLE);
    }
    let mut messages = Vec::new();
    for c in text.chars() {
        let (usage, shift) = usage(c).ok_or(UNTYPABLE)?;
        messages.extend(key(usage, shift));
    }
    Ok(messages)
}

fn key(usage: u8, shift: bool) -> Vec<Vec<u8>> {
    let event = |kind: &str, usage: u8| tagged(KEY, &json!({ "type": kind, "usage": usage }));
    let mut out = vec![event("down", usage), event("up", usage)];
    if shift {
        out.insert(0, event("down", SHIFT));
        out.push(event("up", SHIFT));
    }
    out
}

/// The USB HID usage for a character on a US keyboard, and whether it needs Shift.
fn usage(c: char) -> Option<(u8, bool)> {
    const ROW: &[(char, char, u8)] = &[
        ('-', '_', 0x2d),
        ('=', '+', 0x2e),
        ('[', '{', 0x2f),
        (']', '}', 0x30),
        ('\\', '|', 0x31),
        (';', ':', 0x33),
        ('\'', '"', 0x34),
        ('`', '~', 0x35),
        (',', '<', 0x36),
        ('.', '>', 0x37),
        ('/', '?', 0x38),
    ];
    const SHIFTED_DIGITS: &str = "!@#$%^&*()";
    let byte = u8::try_from(c).ok()?;
    Some(match c {
        'a'..='z' => (0x04 + byte - b'a', false),
        'A'..='Z' => (0x04 + byte - b'A', true),
        '1'..='9' => (0x1e + byte - b'1', false),
        '0' => (0x27, false),
        ' ' => (0x2c, false),
        _ => {
            if let Some(index) = SHIFTED_DIGITS.find(c) {
                return Some((0x1e + index as u8, true));
            }
            let (plain, _, usage) = ROW
                .iter()
                .find(|(plain, shifted, _)| c == *plain || c == *shifted)?;
            (*usage, c != *plain)
        }
    })
}

fn tagged(tag: u8, body: &serde_json::Value) -> Vec<u8> {
    let mut out = vec![tag];
    out.extend(body.to_string().into_bytes());
    out
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Screen {
    #[serde(default)]
    input_unavailable: bool,
}

/// Why the socket closed, from its close code and reason.
fn closed(code: u16, reason: &str) -> Event {
    match (code, reason) {
        (4001, "identity expired") | (4003, _) => Event::Failed(REFUSED),
        (4001, reason) => Event::Gone(super::frames::ending(
            json!({ "reason": reason }).to_string().as_bytes(),
        )),
        (1013, _) => Event::Input(InputState::Off(UNAVAILABLE)),
        _ => Event::Input(InputState::Off(LOST)),
    }
}

const REFUSED: &str = "The Simlock gateway no longer accepts the agent token.";
const UNAVAILABLE: &str = "The pool can't take input for this device now.";
const LOST: &str = "Input stopped. Watch the device again to retry.";
pub(in crate::shell::devices) const NO_INPUT: &str = "This device takes no input from Globe.";

/// Runs one input socket until its watch stops or the socket closes. Messages
/// sent before the gateway admits input are dropped, as the gateway would.
pub(in crate::shell::devices) fn pump(
    mut socket: WebSocket<MaybeTlsStream<TcpStream>>,
    outgoing: mpsc::Receiver<Vec<Vec<u8>>>,
    stopper: Arc<Stopper>,
    events: async_channel::Sender<Event>,
) {
    let mut admitted = false;
    let report = |event| events.try_send(event).is_ok();
    loop {
        if stopper.stopped() {
            let _ = socket.close(None);
            let _ = socket.flush();
            return;
        }
        loop {
            match outgoing.try_recv() {
                Ok(messages) if admitted => {
                    for message in messages {
                        if socket.send(Message::binary(message)).is_err() {
                            report(Event::Input(InputState::Off(LOST)));
                            return;
                        }
                    }
                }
                Ok(_) => {}
                Err(mpsc::TryRecvError::Empty) => break,
                // The watch dropped its sender: input is revoked.
                Err(mpsc::TryRecvError::Disconnected) => {
                    let _ = socket.close(None);
                    let _ = socket.flush();
                    return;
                }
            }
        }
        match socket.read() {
            Ok(Message::Binary(data)) => match data.split_first() {
                Some((&ADMITTED, _)) => admitted = true,
                Some((&SCREEN, body)) if admitted => {
                    let Ok(screen) = serde_json::from_slice::<Screen>(body) else {
                        continue;
                    };
                    let state = if screen.input_unavailable {
                        InputState::Off(NO_INPUT)
                    } else {
                        InputState::Ready
                    };
                    if !report(Event::Input(state)) {
                        return;
                    }
                }
                _ => {}
            },
            Ok(Message::Close(frame)) => {
                let event = frame.map_or(Event::Input(InputState::Off(LOST)), |frame| {
                    closed(u16::from(frame.code), frame.reason.as_str())
                });
                report(event);
                return;
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(error))
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                let _ = socket.flush();
            }
            Err(_) => {
                if !stopper.stopped() {
                    report(Event::Input(InputState::Off(LOST)));
                }
                return;
            }
        }
    }
}

#[cfg(test)]
#[path = "input_tests.rs"]
mod tests;
