//! Retain safe identifiers for Effect failures, never the client's paths or input.
use super::{Action, Method, Request};
use crate::Fault;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{num::NonZeroU32, path::Path};

const MAX_HISTORY: usize = 512 * 1024;
const MAX_WRITE_UNITS: usize = 65_536;

#[derive(Clone)]
pub(crate) struct Call {
    method: Method,
    thread: String,
    id: String,
}

fn identity(value: &Value, limit: usize) -> String {
    value
        .as_str()
        .filter(|id| {
            !matches!(*id, "" | "." | "..")
                && id.len() <= limit
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
        })
        .unwrap_or_default()
        .to_owned()
}

impl Call {
    pub(crate) fn new(method: Method, payload: &Value) -> Self {
        Self {
            method,
            thread: identity(&payload["threadId"], 256),
            id: identity(&payload["terminalId"], 128),
        }
    }

    pub(crate) fn snapshot_only(&self) -> bool {
        self.method == Method::Open
    }

    pub(crate) fn writes_to(&self, attachment: &Self) -> bool {
        self.method == Method::Write
            && attachment.method == Method::Attach
            && self.thread == attachment.thread
            && self.id == attachment.id
    }

    pub(crate) fn request(self, mut payload: Value) -> Result<Request, Fault> {
        if self.thread.is_empty() || self.id.is_empty() {
            return Err(Fault::Invalid);
        }
        let fields = payload.as_object_mut().ok_or(Fault::Invalid)?;
        fields.remove("threadId");
        fields.remove("terminalId");
        let action = match self.method {
            Method::Open if fields.contains_key("resume") => return Err(Fault::Invalid),
            Method::Open => Attach::parse(payload, MAX_HISTORY)?,
            Method::Attach => {
                let history = history_limit(fields)?;
                Attach::parse(payload, history)?
            }
            Method::Observe => {
                let history = history_limit(fields)?;
                if !fields.is_empty() {
                    return Err(Fault::Invalid);
                }
                Action::Observe { history }
            }
            Method::Write => {
                let Write { expected_pid, data } =
                    serde_json::from_value(payload).map_err(|_| Fault::Invalid)?;
                if data.is_empty() || data.encode_utf16().count() > MAX_WRITE_UNITS {
                    return Err(Fault::Invalid);
                }
                Action::Write {
                    expected_pid: expected_pid.get(),
                    data,
                }
            }
            Method::Resize => {
                let Size { cols, rows } =
                    serde_json::from_value(payload).map_err(|_| Fault::Invalid)?;
                dimensions(cols, rows)?;
                Action::Resize { cols, rows }
            }
            Method::Clear if fields.is_empty() => Action::Clear,
            Method::Close
                if fields.is_empty()
                    || (fields.len() == 1
                        && fields.get("deleteHistory") == Some(&Value::Bool(true))) =>
            {
                Action::Close
            }
            Method::Clear | Method::Close => return Err(Fault::Invalid),
        };
        Ok(Request {
            thread: self.thread,
            id: self.id,
            action,
        })
    }

    pub(crate) fn failure(&self, fault: Fault, message: &str) -> Value {
        let tag = match fault {
            Fault::Denied => {
                let scope = if self.method == Method::Observe {
                    "terminal:read"
                } else {
                    "terminal:operate"
                };
                return json!({"_tag":"EnvironmentAuthorizationError","requiredScope":scope,"message":message});
            }
            Fault::Stale if self.method == Method::Write => {
                return json!({"_tag":"TerminalProcessChangedError"});
            }
            Fault::Unavailable | Fault::Unknown | Fault::Busy => "TerminalNotRunningError",
            _ => "TerminalSessionLookupError",
        };
        json!({"_tag":tag, "threadId":self.thread, "terminalId":self.id})
    }
}

// A full snapshot is valid for every client cursor. Never replay a suffix
// from a terminal with a different generation.
fn history_limit(fields: &mut Map<String, Value>) -> Result<usize, Fault> {
    if fields
        .remove("supportsSnapshotSequenceState")
        .is_some_and(|v| !v.is_boolean())
        || fields.remove("afterSequence").is_some_and(|v| !v.is_u64())
        || fields.remove("sessionGeneration").is_some_and(|v| {
            v.as_str()
                .is_none_or(|s| s.trim().is_empty() || s.encode_utf16().count() > 128)
        })
    {
        return Err(Fault::Invalid);
    }
    let Some(limit) = fields.remove("maxHistoryBytes") else {
        return Ok(MAX_HISTORY);
    };
    Ok(limit
        .as_u64()
        .ok_or(Fault::Invalid)?
        .min(MAX_HISTORY as u64) as usize)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
struct Attach {
    cwd: Option<String>,
    worktree_path: Option<String>,
    resume: bool,
    stop_on_settle: bool,
    cols: u16,
    rows: u16,
}

impl Default for Attach {
    fn default() -> Self {
        Self {
            cwd: None,
            worktree_path: None,
            resume: false,
            stop_on_settle: true,
            cols: 80,
            rows: 24,
        }
    }
}

impl Attach {
    fn parse(payload: Value, history: usize) -> Result<Action, Fault> {
        // Shared clients resend the entire launch on resume. Any supplied
        // paths must still match the published checkout in Scope::paths.
        let paths = payload.get("cwd").is_some() || payload.get("worktreePath").is_some();
        let input: Self = serde_json::from_value(payload).map_err(|_| Fault::Invalid)?;
        dimensions(input.cols, input.rows)?;
        if !input.stop_on_settle || ((!input.resume || paths) && input.cwd.is_none()) {
            return Err(Fault::Invalid);
        }
        for path in input.cwd.iter().chain(&input.worktree_path) {
            if !Path::new(path).is_absolute()
                || path.len() > 4096
                || path.chars().any(char::is_control)
            {
                return Err(Fault::Invalid);
            }
        }
        Ok(Action::Attach {
            cwd: input.cwd,
            worktree: input.worktree_path,
            resume: input.resume,
            cols: input.cols,
            rows: input.rows,
            history,
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Write {
    expected_pid: NonZeroU32,
    data: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Size {
    cols: u16,
    rows: u16,
}

fn dimensions(cols: u16, rows: u16) -> Result<(), Fault> {
    if !(1..=1000).contains(&cols) || !(1..=500).contains(&rows) {
        return Err(Fault::Invalid);
    }
    Ok(())
}
