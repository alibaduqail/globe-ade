use async_channel::Receiver;
use globe_core::process::{self, Leftovers, Limit};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex, MutexGuard},
    thread,
    time::Duration,
};

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Options {
    pub language: Option<String>,
    pub microphone: Option<String>,
    pub dictionary: Vec<String>,
    pub punctuation: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            language: None,
            microphone: None,
            dictionary: Vec::new(),
            punctuation: true,
        }
    }
}

#[derive(Deserialize)]
pub(super) struct Choice {
    pub id: String,
    pub name: String,
}

#[derive(Deserialize)]
pub(super) struct Catalog {
    pub languages: Vec<Choice>,
    pub microphones: Vec<Choice>,
    pub microphone: Access,
    pub speech: Access,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Access {
    Allowed,
    Ask,
    Denied,
    Restricted,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Failure {
    MicrophoneDenied,
    SpeechDenied,
    UnsupportedLanguage,
    Unavailable,
    MissingMicrophone,
    CaptureFailed,
    RecognitionFailed,
    NoSpeech,
    Timeout,
    InvalidRequest,
    Helper,
}

impl Failure {
    pub fn message(self) -> &'static str {
        match self {
            Self::MicrophoneDenied => {
                "Allow Globe ADE in System Settings → Privacy & Security → Microphone."
            }
            Self::SpeechDenied => {
                "Allow Globe ADE in System Settings → Privacy & Security → Speech Recognition."
            }
            Self::UnsupportedLanguage => {
                "On-device recognition is unavailable for this language. Choose another in Voice settings."
            }
            Self::Unavailable => {
                "Apple Speech is unavailable. Check Dictation in System Settings → Keyboard."
            }
            Self::MissingMicrophone => {
                "Connect the selected microphone or choose another in Voice settings."
            }
            Self::CaptureFailed => {
                "Recording stopped. Check the microphone in System Settings → Sound → Input."
            }
            Self::RecognitionFailed => {
                "Apple Speech couldn’t transcribe this recording. Try again."
            }
            Self::NoSpeech => "No speech detected. Check your microphone and try again.",
            Self::Timeout => "Dictation timed out. Your draft is unchanged.",
            Self::InvalidRequest => {
                "Check your language, microphone and dictionary in Voice settings."
            }
            Self::Helper => {
                "Couldn’t run on-device dictation. Open the packaged Globe ADE app and try again."
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub(super) enum Event {
    RequestingMicrophone,
    RequestingSpeech,
    Recording,
    Stopping,
    Transcript { text: String, language: String },
    Cancelled,
    Error { code: Failure },
}

fn command(mode: &str) -> io::Result<Command> {
    let helper = std::env::current_exe()?.with_file_name("globe-voice");
    if !helper.ends_with("Contents/MacOS/globe-voice") || helper.is_symlink() {
        return Err(io::ErrorKind::NotFound.into());
    }
    let mut command = Command::new(helper);
    command
        .arg(mode)
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    Ok(command)
}

pub(super) fn catalog() -> io::Result<Catalog> {
    list("list")
}

pub(super) fn list<T: serde::de::DeserializeOwned>(mode: &str) -> io::Result<T> {
    let output = process::capture(
        &mut command(mode)?,
        Duration::from_secs(12),
        Limit::Complete(256 << 10),
        Leftovers::Stop,
        |_| false,
    )?;
    if !output.status.success() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}

pub(super) enum VoiceProcess {
    Live(Arc<Mutex<Child>>),
    #[cfg(test)]
    Fixture,
    #[cfg(test)]
    Player(async_channel::Sender<String>),
}

impl VoiceProcess {
    fn child(&self) -> Option<MutexGuard<'_, Child>> {
        match self {
            Self::Live(process) => Some(process.lock().unwrap_or_else(|e| e.into_inner())),
            #[cfg(test)]
            Self::Fixture | Self::Player(_) => None,
        }
    }

    pub fn start(options: &Options) -> io::Result<(Self, Receiver<Event>)> {
        let mut start = serde_json::to_vec(options)?;
        start.push(b'\n');
        let pair = Self::launch("dictate", None, 256 << 10, |event| {
            matches!(
                event,
                Event::Transcript { .. } | Event::Cancelled | Event::Error { .. }
            )
        })?;
        pair.0.write(&start)?;
        Ok(pair)
    }

    pub fn launch<T: serde::de::DeserializeOwned + Send + 'static>(
        mode: &'static str,
        request: Option<Vec<u8>>,
        output_limit: u64,
        terminal: fn(&T) -> bool,
    ) -> io::Result<(Self, Receiver<T>)> {
        let (mut child, output) = process::companion(command(mode)?)?;
        // A reply can exceed the pipe capacity. Leave the child killable while the
        // worker writes it, and give the UI back stdin before the first event.
        let initial = request.and_then(|data| child.stdin.take().map(|input| (data, input)));
        let process = Arc::new(Mutex::new(child));
        let recorder = Self::Live(process.clone());
        let (send, events) = async_channel::bounded(32);
        let worker = thread::Builder::new()
            .name("globe-voice".into())
            .spawn(move || {
                if let Some((request, mut input)) = initial {
                    let sent = input.write_all(&request);
                    let mut child = process.lock().unwrap_or_else(|e| e.into_inner());
                    if sent.is_err() {
                        let _ = process::stop_group(&mut child);
                        return;
                    }
                    child.stdin = Some(input);
                }
                for line in BufReader::new(output.take(output_limit)).lines() {
                    let Some(event) = line.ok().and_then(|line| serde_json::from_str(&line).ok())
                    else {
                        break;
                    };
                    let done = terminal(&event);
                    if send.try_send(event).is_err() || done {
                        break;
                    }
                }
                drop(send);
                let mut child = process.lock().unwrap_or_else(|e| e.into_inner());
                let _ = globe_core::process::stop_group(&mut child);
            });
        if let Err(error) = worker {
            if let Some(mut child) = recorder.child() {
                let _ = globe_core::process::stop_group(&mut child);
            }
            return Err(error);
        }
        Ok((recorder, events))
    }

    pub fn write(&self, bytes: &[u8]) -> io::Result<()> {
        #[cfg(test)]
        if let Self::Player(sent) = self {
            return sent
                .try_send(String::from_utf8_lossy(bytes).trim().into())
                .map_err(|_| io::ErrorKind::BrokenPipe.into());
        }
        let Some(mut child) = self.child() else {
            return Ok(());
        };
        child
            .stdin
            .as_mut()
            .ok_or(io::ErrorKind::BrokenPipe)?
            .write_all(bytes)
    }

    pub fn stop(&self) -> io::Result<()> {
        self.write(b"stop\n")
    }
}

impl Drop for VoiceProcess {
    fn drop(&mut self) {
        #[cfg(test)]
        if let Self::Player(sent) = self {
            let _ = sent.try_send("cancel".into());
        }
        // Covers Escape, changing threads, closing the window and a stuck
        // permission prompt. The reader reaps only the child we spawned.
        let Some(mut child) = self.child() else {
            return;
        };
        if let Some(mut input) = child.stdin.take() {
            let _ = input.write_all(b"cancel\n");
        }
        let _ = child.kill();
    }
}
