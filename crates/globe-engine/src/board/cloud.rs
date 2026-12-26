//! A cloud seat has a connection to the host and never starts a local thread.

use super::{Agent, Board, By, Fact, State, TaskId, TaskState, Who, words};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Maker {
    Chatgpt,
    Grok,
}

impl Maker {
    pub fn brand(self) -> &'static str {
        match self {
            Self::Chatgpt => "ChatGPT dot",
            Self::Grok => "Grok Bot",
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::Chatgpt => "chatgpt",
            Self::Grok => "grok",
        }
    }
}

/// One space's name for a connection. The host owns the connection itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudSeat {
    pub assistant: String,
    pub maker: Maker,
    pub name: String,
    pub title: String,
}

impl CloudSeat {
    pub fn label(&self) -> String {
        format!("{} {}", self.maker.brand(), self.title)
    }
}

/// Board entries waiting to reach an assistant. The relay number is assigned
/// by the host because one connection can have tasks in several spaces.
#[derive(Clone, Debug, PartialEq)]
pub struct CloudStep {
    pub entry: u64,
    pub task: TaskId,
    pub assistant: String,
    pub fact: Fact,
}

impl Board {
    pub fn remove_cloud_seats(&mut self, remaining: &[CloudSeat]) {
        self.team.cloud.retain(|seat| {
            remaining
                .iter()
                .any(|kept| kept.assistant == seat.assistant)
        });
    }

    pub fn cloud_steps(&self) -> impl Iterator<Item = &CloudStep> {
        self.state.cloud_pending.values().filter(|step| {
            self.state
                .tasks
                .get(&step.task)
                .is_some_and(|task| task.cloud_started)
        })
    }

    /// A result goes in the same log as the work, before the host retires its
    /// pending relay sequence.
    pub fn cloud_carried(&mut self, entry: u64, sequence: u64) -> Result<(), String> {
        if self.state.cloud_pending.contains_key(&entry) {
            self.add(By::Globe, Fact::CloudCarried { entry, sequence })?;
        }
        Ok(())
    }

    /// The host checks the active connection before calling this. Only a
    /// saved log entry, or a permanent refusal, allows an acknowledgement.
    /// An unsuccessful save leaves the report for the next connection.
    pub fn cloud_said(
        &mut self,
        assistant: &str,
        task: TaskId,
        n: u64,
        report: Option<TaskState>,
        text: &str,
    ) -> bool {
        let id = format!("cloud-{assistant}-{n}");
        if self.state.knows(&id) {
            return true;
        }
        let Ok(owned) = self.state.open_task(task) else {
            return true;
        };
        if !owned.cloud_started
            || owned
                .cloud
                .as_ref()
                .is_none_or(|seat| seat.assistant != assistant)
        {
            return true;
        }
        let (tool, arguments) = match report {
            None => ("board_post", json!({ "task": task.0, "text": text })),
            Some(TaskState::Ready) => ("task_report", json!({ "state": "ready", "text": text })),
            Some(TaskState::Blocked) => {
                ("task_report", json!({ "state": "blocked", "text": text }))
            }
            _ => return true,
        };
        self.call_as(Who::Agent(Agent::Task(task)), tool, &arguments, Some(&id))
            .err()
            .is_none_or(|why| why != words::UNSAVED)
    }

    /// One ordinary board note. It does not wake an agent.
    pub fn cloud_delayed(&mut self, task: TaskId) -> Result<(), String> {
        let Some(task_state) = self.state.tasks.get(&task) else {
            return Ok(());
        };
        if task_state.state.open() && !task_state.cloud_delayed {
            self.add(By::Globe, Fact::CloudDelayed { task })?;
        }
        Ok(())
    }
}

impl State {
    pub(super) fn queue_cloud(&mut self, entry: u64, task: TaskId, fact: &Fact) {
        let Some(seat) = self.tasks.get(&task).and_then(|task| {
            (task.state.open() || task.cloud_started)
                .then_some(task.cloud.as_ref())
                .flatten()
        }) else {
            return;
        };
        let assistant = seat.assistant.clone();
        let step = CloudStep {
            entry,
            task,
            assistant,
            fact: fact.clone(),
        };
        self.cloud_pending.insert(entry, step);
    }

    pub fn cloud_reply(&self, post: u64) -> Option<u64> {
        let post = self.posts.get(&post)?;
        let id = post.id.as_deref()?.strip_prefix("cloud-")?;
        let (_, n) = id.rsplit_once('-')?;
        matches!(post.by, By::Task(_))
            .then(|| n.parse().ok())
            .flatten()
    }

    pub fn cloud_sequence(&self, post: u64) -> Option<u64> {
        self.cloud_sent.get(&post).copied()
    }
}

/// A request made in the team editor. Routine credentials go only to the host
/// and relay and are kept out of the space and the board log.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub enum CloudAsk {
    List,
    Add {
        assistant: String,
        maker: Maker,
    },
    Code {
        assistant: String,
    },
    Wake {
        assistant: String,
        url: Option<String>,
        key: Option<String>,
    },
    Remove {
        assistant: String,
    },
}

impl std::fmt::Debug for CloudAsk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::List => "List",
            Self::Add { .. } => "Add",
            Self::Code { .. } => "Code",
            Self::Wake { .. } => "Wake",
            Self::Remove { .. } => "Remove",
        })
    }
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudStatus {
    pub assistant: String,
    pub maker: Option<Maker>,
    pub linked: bool,
    pub looked: Option<u64>,
    pub wakes: bool,
    pub code: Option<(String, u64)>,
    pub removing: bool,
    pub problem: Option<String>,
}

impl std::fmt::Debug for CloudStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CloudStatus")
            .field("assistant", &self.assistant)
            .finish_non_exhaustive()
    }
}
