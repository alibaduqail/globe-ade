use async_channel::Receiver;
use globe_core::process::{self, Leftovers, Limit};
use gpui::{App, Task};
use serde::Deserialize;
use std::{
    io::{self, BufRead, BufReader, Read},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) enum Failure {
    ScreenPermission,
    Changed,
    NoWindow,
    Unavailable,
    ShortcutInUse,
    Timeout,
    Helper,
    Invalid,
    Save,
}

impl Failure {
    pub fn message(self) -> &'static str {
        match self {
            Self::ScreenPermission => {
                "Allow Screen Recording in SnapShots settings, then try again."
            }
            Self::Changed => "The window changed or closed. Choose it again to attach a snapshot.",
            Self::NoWindow => {
                "No window available. Bring the window you want to the front and try again."
            }
            Self::Unavailable => "macOS couldn’t capture that window. Try a different window.",
            Self::ShortcutInUse => "That shortcut is in use. Choose another shortcut.",
            Self::Timeout => "SnapShots timed out. Try again when the app is responding.",
            Self::Helper => "Open the packaged Globe ADE app to use SnapShots.",
            Self::Invalid => "Globe couldn’t read the snapshot. Try again.",
            Self::Save => "Globe couldn’t save the snapshot. Check the free space on this Mac.",
        }
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct Choice {
    pub key: String,
    pub app: String,
    pub title: String,
    pub width: u32,
    pub height: u32,
}

fn valid_key(value: &str) -> bool {
    value.len() == 44
        && value.ends_with('=')
        && value
            .bytes()
            .take(43)
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
}

impl Choice {
    fn valid(&self) -> bool {
        valid_key(&self.key)
            && !self.app.trim().is_empty()
            && self.app.len() <= 800
            && self.title.len() <= 800
            && (1..=32_768).contains(&self.width)
            && (1..=32_768).contains(&self.height)
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct Access {
    pub screen: bool,
    pub accessibility: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub(super) enum Event {
    Access(Access),
    Windows {
        windows: Vec<Choice>,
    },
    Image {
        window: Choice,
        text: Option<String>,
        #[serde(skip)]
        png: Vec<u8>,
    },
    Error {
        code: Failure,
    },
    Registered,
    Picker,
    Shortcut {
        key: String,
    },
}

pub(super) enum Request {
    Status {
        text: bool,
    },
    AskScreen,
    AskText,
    List,
    Capture {
        key: String,
        front: bool,
        text: bool,
    },
}

fn command() -> Result<Command, Failure> {
    let helper = std::env::current_exe()
        .map_err(|_| Failure::Helper)?
        .with_file_name("globe-snapshots");
    if cfg!(test) || !helper.ends_with("Contents/MacOS/globe-snapshots") || helper.is_symlink() {
        return Err(Failure::Helper);
    }
    let mut command = Command::new(helper);
    command
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    Ok(command)
}

impl Request {
    fn run(&self, cancelled: &AtomicBool) -> Result<Vec<u8>, Failure> {
        let mut cmd = command()?;
        match self {
            Self::Status { text: false } => cmd.arg("status"),
            Self::Status { text: true } => cmd.args(["status", "text"]),
            Self::AskScreen => cmd.arg("request-screen"),
            Self::AskText => cmd.arg("request-text"),
            Self::List => cmd.arg("list"),
            Self::Capture { key, front, text } => cmd.args([
                if *front { "front" } else { "capture" },
                key,
                if *text { "text" } else { "image" },
            ]),
        };
        let seconds = if matches!(self, Self::AskScreen | Self::AskText) {
            60
        } else {
            12
        };
        let limit = if matches!(self, Self::Capture { .. }) {
            32 << 20
        } else {
            1 << 20
        };
        let output = process::capture(
            &mut cmd,
            Duration::from_secs(seconds),
            Limit::Complete(limit),
            Leftovers::Stop,
            |_| cancelled.load(Ordering::Relaxed),
        )
        .map_err(|err| match err.kind() {
            io::ErrorKind::TimedOut => Failure::Timeout,
            io::ErrorKind::NotFound => Failure::Helper,
            _ => Failure::Unavailable,
        })?;
        output
            .status
            .success()
            .then_some(output.stdout)
            .ok_or(Failure::Unavailable)
    }

    fn decode(&self, mut data: Vec<u8>) -> Result<Event, Failure> {
        let end = data
            .iter()
            .position(|b| *b == b'\n')
            .filter(|n| *n <= 1 << 20)
            .ok_or(Failure::Invalid)?;
        let mut event: Event =
            serde_json::from_slice(&data[..end]).map_err(|_| Failure::Invalid)?;
        match (&mut event, self) {
            (Event::Error { code }, _) => return Err(*code),
            (
                Event::Image { window, text, png },
                Self::Capture {
                    key,
                    text: opted_in,
                    ..
                },
            ) if window.valid() && &window.key == key => {
                if !opted_in {
                    *text = None;
                }
                if text.as_ref().is_some_and(|s| s.len() > 40 << 10)
                    || !data[end + 1..].starts_with(b"\x89PNG\r\n\x1a\n")
                {
                    return Err(Failure::Invalid);
                }
                data.drain(..=end);
                *png = data;
            }
            _ if data.len() != end + 1 => return Err(Failure::Invalid),
            (Event::Windows { windows }, Self::List)
                if (1..=200).contains(&windows.len()) && windows.iter().all(Choice::valid) => {}
            (Event::Access(_), Self::Status { .. } | Self::AskScreen | Self::AskText) => {}
            _ => return Err(Failure::Invalid),
        }
        Ok(event)
    }
}

#[derive(Default)]
pub(super) struct Bridge {
    #[cfg(test)]
    pub fixture: Option<Receiver<Vec<u8>>>,
}

pub(super) struct Cancel(pub Arc<AtomicBool>);

impl Drop for Cancel {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl Bridge {
    pub fn start(&self, request: Request, cx: &App) -> (Cancel, Task<Result<Event, Failure>>) {
        let cancel = Cancel(Arc::default());
        let flag = cancel.0.clone();
        let testing = cfg!(test) || cx.background_executor().is_test();
        #[cfg(test)]
        let fixture = self.fixture.clone();
        let work = cx.background_executor().spawn(async move {
            #[cfg(test)]
            if let Some(data) = fixture {
                return request.decode(data.recv().await.map_err(|_| Failure::Helper)?);
            }
            if testing {
                return Err(Failure::Helper);
            }
            request.decode(request.run(&flag)?)
        });
        (cancel, work)
    }
}

pub(super) struct Watch(Arc<Mutex<Child>>);

impl Watch {
    pub fn listen(chord: &str, cx: &App) -> Result<(Self, Receiver<Event>), Failure> {
        if cfg!(test) || cx.background_executor().is_test() {
            return Err(Failure::Helper);
        }
        let mut cmd = command()?;
        cmd.args(["watch", chord]);
        let (child, output) = process::companion(cmd).map_err(|_| Failure::Helper)?;
        let owner = Arc::new(Mutex::new(child));
        let watch = Self(owner.clone());
        let (send, events) = async_channel::bounded(4);
        let worker = thread::Builder::new()
            .name("globe-snapshot-shortcut".into())
            .spawn(move || {
                let mut output = BufReader::new(output);
                let mut line = Vec::new();
                loop {
                    line.clear();
                    if output
                        .by_ref()
                        .take(1024)
                        .read_until(b'\n', &mut line)
                        .is_err()
                        || line.last() != Some(&b'\n')
                    {
                        break;
                    }
                    let Ok(event) = serde_json::from_slice::<Event>(&line) else {
                        break;
                    };
                    match &event {
                        Event::Shortcut { key } if valid_key(key) => {}
                        Event::Registered | Event::Picker | Event::Error { .. } => {}
                        _ => break,
                    }
                    if send.try_send(event).is_err() {
                        break;
                    }
                }
                drop(output);
                let _ = process::stop_group(&mut owner.lock().unwrap_or_else(|e| e.into_inner()));
            });
        if worker.is_err() {
            let _ = process::stop_group(&mut watch.0.lock().unwrap_or_else(|e| e.into_inner()));
            return Err(Failure::Helper);
        }
        Ok((watch, events))
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.0.lock().unwrap_or_else(|e| e.into_inner()).kill();
    }
}
