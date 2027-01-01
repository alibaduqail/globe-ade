//! Input for a leased device over the lease's socket, in expo serve-sim's format
//! as Simlock documents it: one tag byte, then UTF-8 JSON. The socket belongs
//! to one watch. When that watch ends, its sender is dropped and its flag set,
//! so nothing queued for one lease can reach another. The socket first lifts
//! any key the watch still holds down, then closes.
use super::{Event, InputState, Stopper};
use gpui::Modifiers;
use serde_json::json;
use std::{
    collections::BTreeSet,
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
const CONTROL: u8 = 0xe0;
const SHIFT: u8 = 0xe1;
const ALT: u8 = 0xe2;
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::shell::devices) enum Stroke {
    Down,
    Up,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::shell::devices) enum Press {
    Home,
    Back,
    Recents,
    Enter,
    Delete,
}

/// What a watch asks of its device. The socket's worker turns each into messages.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::shell::devices) enum Command {
    /// A touch at a fraction of the device's own frame, from 0 to 1 across and down.
    Touch(Phase, f32, f32),
    Button(&'static str),
    /// A key, as a USB HID usage.
    Key(Stroke, u8),
    /// The modifiers held on this computer's keyboard now. Control, Shift and
    /// Alt reach the device. Command, Super and Fn stay with this computer.
    Modifiers(Modifiers),
    /// Lifts every key still held down.
    Lift,
}

/// The keys Globe holds down on the device. It lifts only keys it pressed, so a
/// release without a press sends nothing.
#[derive(Default)]
struct Keys(BTreeSet<u8>);

impl Keys {
    /// The messages one command sends.
    fn messages(&mut self, command: Command) -> Vec<Vec<u8>> {
        match command {
            Command::Touch(phase, x, y) => vec![touch(phase, x, y)],
            Command::Button(name) => vec![tagged(BUTTON, &json!({ "button": name }))],
            Command::Key(Stroke::Down, usage) => {
                // A key held on this computer repeats, as T3 Code sends it.
                self.0.insert(usage);
                vec![key(Stroke::Down, usage)]
            }
            Command::Key(Stroke::Up, usage) => match self.0.remove(&usage) {
                true => vec![key(Stroke::Up, usage)],
                false => Vec::new(),
            },
            Command::Modifiers(held) => {
                let mut out = Vec::new();
                for (usage, on) in [
                    (CONTROL, held.control),
                    (SHIFT, held.shift),
                    (ALT, held.alt),
                ] {
                    if self.0.contains(&usage) != on {
                        let stroke = if on { Stroke::Down } else { Stroke::Up };
                        out.extend(self.messages(Command::Key(stroke, usage)));
                    }
                }
                out
            }
            // Modifiers have the highest usages, so they come up last.
            Command::Lift => std::mem::take(&mut self.0)
                .into_iter()
                .map(|usage| key(Stroke::Up, usage))
                .collect(),
        }
    }
}

fn touch(phase: Phase, x: f32, y: f32) -> Vec<u8> {
    let kind = match phase {
        Phase::Begin => "begin",
        Phase::Move => "move",
        Phase::End => "end",
    };
    let at = |n: f32| f64::from(if n.is_finite() { n.clamp(0., 1.) } else { 0.5 });
    tagged(TOUCH, &json!({ "type": kind, "x": at(x), "y": at(y) }))
}

fn key(stroke: Stroke, usage: u8) -> Vec<u8> {
    let kind = match stroke {
        Stroke::Down => "down",
        Stroke::Up => "up",
    };
    tagged(KEY, &json!({ "type": kind, "usage": usage }))
}

fn tap(usage: u8) -> [Command; 2] {
    [
        Command::Key(Stroke::Down, usage),
        Command::Key(Stroke::Up, usage),
    ]
}

/// The commands for one press of a button or key.
pub(in crate::shell::devices) fn press(press: Press) -> Vec<Command> {
    match press {
        Press::Home => vec![Command::Button("home")],
        Press::Back => vec![Command::Button("back")],
        Press::Recents => vec![Command::Button("app_switcher")],
        Press::Enter => tap(ENTER).into(),
        Press::Delete => tap(BACKSPACE).into(),
    }
}

/// Text as key presses on a US keyboard, which both platforms read.
pub(in crate::shell::devices) fn typed(text: &str) -> Result<Vec<Command>, &'static str> {
    if text.is_empty() || text.chars().count() > MOST_TYPED {
        return Err(UNTYPABLE);
    }
    let mut commands = Vec::new();
    for c in text.chars() {
        let (usage, shift) = usage(c).ok_or(UNTYPABLE)?;
        if shift {
            commands.push(Command::Key(Stroke::Down, SHIFT));
        }
        commands.extend(tap(usage));
        if shift {
            commands.push(Command::Key(Stroke::Up, SHIFT));
        }
    }
    Ok(commands)
}

/// The USB HID usage of a key as GPUI names it. A symbol and the one Shift
/// makes of it share a key, so `1` and `!` are the same usage. Keys T3 Code
/// does not send, such as function keys, have none.
pub(in crate::shell::devices) fn keyboard(key: &str) -> Option<u8> {
    Some(match key {
        "enter" => ENTER,
        "escape" => 0x29,
        "backspace" => BACKSPACE,
        "tab" => 0x2b,
        "space" => 0x2c,
        "delete" => 0x4c,
        "right" => 0x4f,
        "left" => 0x50,
        "down" => 0x51,
        "up" => 0x52,
        _ => {
            let mut chars = key.chars();
            let (Some(c), None) = (chars.next(), chars.next()) else {
                return None;
            };
            usage(c)?.0
        }
    })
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::shell::devices) enum Orientation {
    Portrait,
    UpsideDown,
    LandscapeLeft,
    LandscapeRight,
}

/// The screen as `0x82` describes it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::shell::devices) struct Screen {
    pub width: f64,
    pub height: f64,
    pub orientation: Orientation,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    #[serde(default)]
    width: f64,
    #[serde(default)]
    height: f64,
    #[serde(default)]
    orientation: String,
    #[serde(default)]
    input_unavailable: bool,
}

/// What the socket has said about input so far. Simlock admits input with
/// `0x83` and then describes the screen with `0x82`, once it knows it. Either
/// can come first, as T3 Code reads them, and `0x82` may never come.
struct Admission {
    admitted: bool,
    unavailable: bool,
    said: InputState,
    screen: Option<Screen>,
}

impl Default for Admission {
    fn default() -> Self {
        Self {
            admitted: false,
            unavailable: false,
            said: InputState::Connecting,
            screen: None,
        }
    }
}

impl Admission {
    /// Whether the device takes what is sent now.
    fn open(&self) -> bool {
        self.admitted && !self.unavailable
    }

    /// The reports one message from the gateway makes, when it changes something.
    fn heard(&mut self, data: &[u8]) -> Vec<Event> {
        let mut events = Vec::new();
        match data.split_first() {
            Some((&ADMITTED, _)) => self.admitted = true,
            Some((&SCREEN, body)) => {
                let Ok(config) = serde_json::from_slice::<Config>(body) else {
                    return events;
                };
                self.unavailable = config.input_unavailable;
                let screen = Screen {
                    width: config.width,
                    height: config.height,
                    orientation: match config.orientation.as_str() {
                        "portrait_upside_down" => Orientation::UpsideDown,
                        "landscape_left" => Orientation::LandscapeLeft,
                        "landscape_right" => Orientation::LandscapeRight,
                        _ => Orientation::Portrait,
                    },
                };
                if self.screen.replace(screen) != Some(screen) {
                    events.push(Event::Screen(screen));
                }
            }
            _ => return events,
        }
        let state = match (self.unavailable, self.admitted) {
            (true, _) => InputState::Off(NO_INPUT),
            (false, true) => InputState::Ready,
            (false, false) => InputState::Connecting,
        };
        if std::mem::replace(&mut self.said, state) != state {
            events.push(Event::Input(state));
        }
        events
    }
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

type Socket = WebSocket<MaybeTlsStream<TcpStream>>;

/// Runs one input socket until its watch stops or the socket closes. What is
/// sent before the gateway admits input is dropped, as the gateway would.
pub(in crate::shell::devices) fn pump(
    mut socket: Socket,
    outgoing: mpsc::Receiver<Vec<Command>>,
    stopper: Arc<Stopper>,
    events: async_channel::Sender<Event>,
) {
    let mut admission = Admission::default();
    let mut keys = Keys::default();
    let report = |event| events.try_send(event).is_ok();
    loop {
        if stopper.stopped() {
            return finish(socket, &mut keys);
        }
        loop {
            match outgoing.try_recv() {
                Ok(commands) if admission.open() => {
                    for message in commands.into_iter().flat_map(|c| keys.messages(c)) {
                        if socket.send(Message::binary(message)).is_err() {
                            report(Event::Input(InputState::Off(LOST)));
                            return;
                        }
                    }
                }
                Ok(_) => {}
                Err(mpsc::TryRecvError::Empty) => break,
                // The watch dropped its sender: input is revoked.
                Err(mpsc::TryRecvError::Disconnected) => return finish(socket, &mut keys),
            }
        }
        match socket.read() {
            Ok(Message::Binary(data)) => {
                for event in admission.heard(&data) {
                    if !report(event) {
                        return finish(socket, &mut keys);
                    }
                }
            }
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

/// Lifts what the watch still holds down, then closes the socket. Nothing
/// else that was queued is sent.
fn finish(mut socket: Socket, keys: &mut Keys) {
    for message in keys.messages(Command::Lift) {
        if socket.send(Message::binary(message)).is_err() {
            break;
        }
    }
    let _ = socket.close(None);
    let _ = socket.flush();
}

#[cfg(test)]
#[path = "input_tests.rs"]
mod tests;
