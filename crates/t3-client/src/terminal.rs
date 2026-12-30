//! One terminal on the owning T3 server. An attachment is a subscription.
//! Leaving it never kills the remote shell or opens a local PTY.
use crate::{Checkout, Error};
use uuid::Uuid;

const WRITE_UNITS: usize = 65_536;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub checkout: Checkout,
    pub id: String,
}

impl Target {
    pub fn new(checkout: Checkout) -> Self {
        Self {
            checkout,
            id: format!("orbit-{}", Uuid::new_v4()),
        }
    }
}

#[derive(Clone)]
pub enum Command {
    /// Start the server PTY on first open. Resume only observes that exact session.
    Attach {
        target: Target,
        resume: bool,
        cols: u16,
        rows: u16,
    },
    Detach(Target),
    Write {
        target: Target,
        pid: u32,
        data: String,
    },
    Resize {
        target: Target,
        cols: u16,
        rows: u16,
    },
    Close(Target),
}

#[derive(Clone)]
pub struct Update {
    pub target: Target,
    pub event: Change,
}

#[derive(Clone)]
pub enum Change {
    Snapshot {
        history: String,
        label: String,
        pid: Option<u32>,
        status: String,
        exit: Exit,
    },
    Output(String),
    Activity {
        label: String,
        busy: bool,
    },
    Cleared,
    Exited(Exit),
    Closed,
    Failed(Error),
}

/// PTY implementations may set the code to zero when a signal killed the
/// process. Preserve both fields across live events and reattachment.
#[derive(Clone, Copy, Debug, Default, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Exit {
    pub exit_code: Option<i32>,
    pub exit_signal: Option<i32>,
}

use crate::{Shell, projection::decode};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;

impl Command {
    /// Rio can send a paste or fast keystrokes one character at a time. Pack
    /// adjacent writes already waiting in the same batch into one RPC without
    /// changing the target or moving input past a resize, close or interrupt.
    pub(super) fn append_input(&mut self, next: &Self) -> bool {
        let (
            Self::Write { target, pid, data },
            Self::Write {
                target: other,
                pid: process,
                data: more,
            },
        ) = (self, next)
        else {
            return false;
        };
        if target != other || pid != process || data.is_empty() || more.is_empty() {
            return false;
        }
        if data.len() + more.len() > WRITE_UNITS
            && data
                .encode_utf16()
                .chain(more.encode_utf16())
                .take(WRITE_UNITS + 1)
                .count()
                > WRITE_UNITS
        {
            return false;
        }
        data.push_str(more);
        true
    }

    pub(super) fn target(&self) -> &Target {
        match self {
            Self::Attach { target, .. }
            | Self::Write { target, .. }
            | Self::Resize { target, .. }
            | Self::Close(target)
            | Self::Detach(target) => target,
        }
    }

    pub(super) fn request(&self) -> Request {
        match self {
            Self::Attach { .. } => Request::Attach,
            Self::Close(_) => Request::Close,
            Self::Write { .. } => Request::Write,
            Self::Resize { .. } => Request::Resize,
            Self::Detach(_) => Request::Detach,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Request {
    Attach,
    Write,
    Resize,
    Close,
    Detach,
}

impl Request {
    pub(super) fn method(self) -> &'static str {
        match self {
            Self::Attach => "terminal.attach",
            Self::Write => "terminal.write",
            Self::Resize => "terminal.resize",
            Self::Close => "terminal.close",
            Self::Detach => "Interrupt",
        }
    }
}

impl Target {
    pub(super) fn update(&self, event: Change) -> crate::Event {
        crate::Event::Terminal(Update {
            target: self.clone(),
            event,
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Location {
    thread_id: String,
    terminal_id: String,
}

impl Location {
    fn check(&self, target: &Target) -> Result<(), Error> {
        if self.thread_id == target.checkout.thread_id && self.terminal_id == target.id {
            Ok(())
        } else {
            Err(Error::Protocol)
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    #[serde(flatten)]
    location: Location,
    history: String,
    label: String,
    status: String,
    pid: Option<u32>,
    sequence: Option<u64>,
    worktree_path: Option<String>,
    #[serde(flatten)]
    exit: Exit,
}

#[derive(Deserialize)]
struct SessionEvent {
    #[serde(flatten)]
    location: Location,
    sequence: Option<u64>,
    #[serde(flatten)]
    event: EventBody,
}

#[derive(Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
enum EventBody {
    Output {
        data: String,
    },
    Activity {
        label: String,
        has_running_subprocess: bool,
    },
    Cleared,
    Exited(Exit),
    Closed,
    Error,
    #[serde(other)]
    Unknown,
}

// Server subscriptions and terminal lifetimes are independent. Only one
// subscription is active. Close can only address a known server session.
#[derive(Default)]
pub(super) struct Sessions {
    active: Option<Attached>,
    known: HashMap<String, Target>,
}

struct Attached {
    target: Target,
    pid: Option<u32>,
    sequence: Option<u64>,
    ready: bool,
}

fn dimensions(cols: u16, rows: u16) -> Result<(), Error> {
    if (1..=1000).contains(&cols) && (1..=500).contains(&rows) {
        Ok(())
    } else {
        Err(Error::InvalidCommand)
    }
}

#[test]
fn input_batches_respect_target_process_order_and_utf16_limit() {
    let checkout = Checkout {
        thread_id: "thread".into(),
        project_id: "project".into(),
        cwd: "/project".into(),
        branch: None,
        worktree: false,
        repository: None,
    };
    let target = Target::new(checkout.clone());
    let write = |target: &Target, pid, text: &str| Command::Write {
        target: target.clone(),
        pid,
        data: text.to_owned(),
    };
    let mut input = write(&target, 9, "a");
    assert!(!input.append_input(&write(&target, 10, "b")));
    assert!(!input.append_input(&write(&Target::new(checkout), 9, "c")));
    assert!(!input.append_input(&Command::Close(target.clone())));
    assert!(!input.append_input(&write(&target, 9, "")));
    let text = "🎯".repeat(WRITE_UNITS / 2 - 1);
    assert!(input.append_input(&write(&target, 9, &text)));
    assert!(!input.append_input(&write(&target, 9, "🎯")));
    assert!(input.append_input(&write(&target, 9, "\r")));
    assert!(!input.append_input(&write(&target, 9, "d")));
    assert!(matches!(input, Command::Write { data, .. } if data == format!("a{text}\r")));
}

impl Sessions {
    pub(super) fn active(&self) -> Option<&Target> {
        self.active.as_ref().map(|a| &a.target)
    }

    pub(super) fn detached(&mut self) {
        self.active = None;
    }

    pub(super) fn closed(&mut self, target: &Target) {
        if self.active() == Some(target) {
            self.active = None;
        }
        self.known.remove(&target.id);
    }

    pub(super) fn prepare(
        &mut self,
        command: Command,
        shell: &Shell,
        thread: Option<&str>,
    ) -> Result<Value, Error> {
        let target = command.target();
        let checkout = &target.checkout;
        let valid = target
            .id
            .strip_prefix("orbit-")
            .and_then(|id| Uuid::try_parse(id).ok())
            .is_some();
        if !valid {
            return Err(Error::InvalidCommand);
        }
        let mut input = json!({"threadId":checkout.thread_id,"terminalId":target.id});
        if matches!(&command, Command::Close(_)) {
            if self.known.get(&target.id) != Some(target) {
                return Err(Error::StaleSelection);
            }
            return Ok(input);
        }
        if thread != Some(&checkout.thread_id)
            || shell.checkout(&checkout.thread_id).as_ref() != Some(checkout)
        {
            return Err(Error::StaleSelection);
        }
        if let Command::Attach {
            resume, cols, rows, ..
        } = &command
        {
            dimensions(*cols, *rows)?;
            if self.active.is_some() {
                return Err(Error::Busy);
            }
            if let Some(existing) = self.known.get(&target.id)
                && (!resume || existing != target)
            {
                return Err(Error::StaleSelection);
            }
            input["cols"] = json!(cols);
            input["rows"] = json!(rows);
            input["maxHistoryBytes"] = json!(524_288);
            if *resume {
                // A missing session plus cwd creates a new shell on T3. Leave
                // cwd out entirely, even after an authenticated reconnect.
                input["resume"] = json!(true);
            } else {
                input["cwd"] = json!(checkout.cwd);
                input["stopOnSettle"] = json!(true);
                if checkout.worktree {
                    input["worktreePath"] = json!(checkout.cwd);
                }
            }
            self.active = Some(Attached {
                target: target.clone(),
                pid: None,
                sequence: None,
                ready: false,
            });
            return Ok(input);
        }
        let attached = self
            .active
            .as_ref()
            .filter(|s| s.ready && s.target == *target)
            .ok_or(Error::StaleSelection)?;
        match command {
            Command::Write { pid, data, .. } => {
                if attached.pid != Some(pid) || pid == 0 {
                    return Err(Error::StaleSelection);
                }
                if data.is_empty() || data.encode_utf16().count() > WRITE_UNITS {
                    return Err(Error::InvalidCommand);
                }
                input["data"] = json!(data);
                input["expectedPid"] = json!(pid);
            }
            Command::Resize { cols, rows, .. } => {
                dimensions(cols, rows)?;
                input["cols"] = json!(cols);
                input["rows"] = json!(rows);
            }
            _ => return Err(Error::InvalidCommand),
        }
        Ok(input)
    }

    pub(super) fn apply(&mut self, target: &Target, value: Value) -> Result<Option<Change>, Error> {
        let Some(attached) = self.active.as_mut().filter(|s| s.target == *target) else {
            return Ok(None);
        };
        if matches!(value["type"].as_str(), Some("snapshot" | "restarted")) {
            if value["type"] == "restarted" {
                decode::<Location>(value.clone())?.check(target)?;
            }
            let mut value = value;
            let snapshot: Snapshot = decode(value["snapshot"].take())?;
            snapshot.location.check(target)?;
            let expected = target.checkout.worktree.then_some(&target.checkout.cwd);
            if snapshot.worktree_path.as_ref() != expected {
                return Err(Error::StaleSelection);
            }
            attached.pid = snapshot
                .pid
                .filter(|pid| *pid > 0 && snapshot.status == "running");
            attached.sequence = snapshot.sequence;
            attached.ready = true;
            self.known.insert(target.id.clone(), target.clone());
            return Ok(Some(Change::Snapshot {
                history: snapshot.history,
                label: snapshot.label,
                pid: attached.pid,
                status: snapshot.status,
                exit: snapshot.exit,
            }));
        }
        let frame: SessionEvent = decode(value)?;
        frame.location.check(target)?;
        if !attached.ready && !matches!(frame.event, EventBody::Closed | EventBody::Error) {
            return Err(Error::Protocol);
        }
        // Sequence numbers refer to the output stream. Metadata and exit
        // notifications can share the current output sequence.
        let change = match frame.event {
            EventBody::Output { data } => {
                if let Some(sequence) = frame.sequence {
                    if attached.sequence.is_some_and(|last| sequence <= last) {
                        return Ok(None);
                    }
                    attached.sequence = Some(sequence);
                }
                Change::Output(data)
            }
            EventBody::Activity {
                label,
                has_running_subprocess,
            } => Change::Activity {
                label,
                busy: has_running_subprocess,
            },
            EventBody::Exited(exit) => {
                attached.pid = None;
                Change::Exited(exit)
            }
            EventBody::Cleared => Change::Cleared,
            EventBody::Closed => {
                self.closed(target);
                Change::Closed
            }
            EventBody::Error => {
                attached.pid = None;
                Change::Failed(Error::Unavailable)
            }
            EventBody::Unknown => return Ok(None),
        };
        Ok(Some(change))
    }
}
