use super::{Action, Change, Choice};

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Running,
    Waiting,
    Paused,
    Completed,
    Stopped,
    Skipped,
    Cancelled,
}

impl Status {
    pub fn ended(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Stopped | Self::Skipped | Self::Cancelled
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Waiting => "waiting",
            Self::Paused => "paused",
            Self::Completed => "completed",
            Self::Stopped => "stopped",
            Self::Skipped => "skipped",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_run_id: Option<String>,
    pub workflow: String,
    pub version: u32,
    pub project: Option<String>,
    pub title: String,
    pub status: Status,
    pub detail: Option<String>,
    pub result: Option<Value>,
    pub tags: Vec<String>,
    pub subject: Option<String>,
    pub pauses: u32,
    pub revision: u64,
    pub started_at: String,
    pub updated_at: String,
    pub ended_at: Option<String>,
    pub progress: Progress,
    pub uncertain: bool,
    pub cancelling: bool,
}

impl Run {
    pub fn change(&self, change: Change) -> Action {
        Action::Change {
            run_id: self.run_id.clone(),
            revision: self.revision,
            change,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub done: usize,
    pub failed: usize,
    pub total: usize,
    pub step: Option<Current>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Current {
    pub name: String,
    pub kind: String,
    pub status: StepStatus,
    pub started_at: String,
    pub thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_run_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StepStatus {
    Running,
    Completed,
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StepRecord {
    pub name: String,
    pub kind: String,
    pub status: StepStatus,
    pub attempts: u32,
    pub thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_run_id: Option<String>,
    pub detail: Option<String>,
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) no_answer: bool,
    // An if or else left this step out.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) skipped: bool,
    // The position in the queue of a pool. Lower numbers asked first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) place: Option<u64>,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub failures: Vec<Failure>,
}

pub(super) fn mcp_kind(name: &str) -> &str {
    match name {
        "wait" | "agent" | "ask" | "sleep" | super::pools::KIND => name,
        _ => "step",
    }
}

impl StepRecord {
    pub(super) fn visible(&self) -> bool {
        !self.skipped && (self.kind != "body" || self.status == StepStatus::Failed)
    }

    // Option<Value> decodes both an absent output and JSON null as None.
    pub(super) fn output(&self) -> Option<&Value> {
        self.result.as_ref().or_else(|| {
            (self.status == StepStatus::Completed
                && !self.skipped
                && matches!(self.kind.as_str(), "wait" | "store"))
            .then_some(&Value::Null)
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Failure {
    // A manual resume begins a new series of attempts. Old failures
    // predate automatic retries and always mark an explicit resume.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) retrying: bool,
    pub thread_id: Option<String>,
    pub detail: String,
    pub ended_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Question {
    pub run_id: String,
    pub name: String,
    pub request: Prompt,
    pub kind: Option<String>,
    pub asked_at: String,
    pub thread: Option<Thread>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Thread {
    pub thread_id: String,
    pub environment_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Prompt {
    pub title: String,
    pub choices: Vec<Choice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<QuestionLink>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuestionLink {
    pub label: String,
    pub url: String,
}

impl QuestionLink {
    pub fn web_url(&self) -> Option<&str> {
        super::definition::web_address(&self.url).then_some(&self.url)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Detail {
    pub run: Run,
    pub input: Value,
    pub key: Option<String>,
    pub steps: Vec<StepRecord>,
    pub questions: Vec<Question>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Entry {
    #[serde(skip)]
    pub(super) expanded: Option<std::sync::Arc<super::Definition>>,
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<super::Actor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_run_id: Option<String>,
    pub workflow: String,
    pub version: u32,
    pub project: Option<String>,
    pub title: String,
    pub tags: Vec<String>,
    pub subject: Option<String>,
    pub input: Value,
    pub key: Option<String>,
    pub total: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible_steps: Option<usize>,
    pub steps: Vec<StepRecord>,
    pub phase: Phase,
    // One journal per member of the concurrent group that is running.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lanes: Vec<Lane>,
    // The start approved running its concurrent groups side by side. Older
    // runs, and runs of triggers approved before, keep them in order.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub parallel: bool,
    pub revision: u64,
    pub pauses: u32,
    pub started_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_end: Option<super::ending::End>,
}

// An unstarted lane has no steps and waits as Ready.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Lane {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<StepRecord>,
    pub phase: Phase,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) enum Phase {
    Ready,
    Child {
        cancel: Option<String>,
    },
    Agent {
        waiting: bool,
        stop: Option<Interrupt>,
    },
    // Each lane of a concurrent group has its own phase.
    Group,
    Ask {
        request: Prompt,
        kind: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until: Option<i64>,
    },
    Sleep {
        until: i64,
    },
    Wait {
        channel: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until: Option<i64>,
    },
    // A new run asks for the place of its current step. A returning one was
    // resumed, holds nothing and takes back all the places it had.
    Queue {
        returning: bool,
    },
    Retry {
        until: i64,
    },
    Paused {
        uncertain: bool,
    },
    Completed,
    Returned(Value),
    Stopped(String),
    Skipped(String),
    Cancelled(String),
    // The body ended and its onEnd cleanup is due. Its record keeps how.
    Ending,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) enum Interrupt {
    Cancel(String),
    Timeout,
}

impl Phase {
    pub fn status(&self) -> Status {
        match self {
            Self::Agent { stop: Some(_), .. }
            | Self::Child { cancel: Some(_) }
            | Self::Agent { waiting: false, .. }
            | Self::Group
            | Self::Ready
            | Self::Ending => Status::Running,
            Self::Agent { waiting: true, .. }
            | Self::Child { cancel: None }
            | Self::Ask { .. }
            | Self::Sleep { .. }
            | Self::Queue { .. }
            | Self::Retry { .. }
            | Self::Wait { .. } => Status::Waiting,
            Self::Paused { .. } => Status::Paused,
            Self::Completed | Self::Returned(_) => Status::Completed,
            Self::Stopped(_) => Status::Stopped,
            Self::Skipped(_) => Status::Skipped,
            Self::Cancelled(_) => Status::Cancelled,
        }
    }
}

fn phase_detail(phase: &Phase, steps: &[StepRecord]) -> Option<String> {
    match phase {
        Phase::Stopped(reason) | Phase::Skipped(reason) | Phase::Cancelled(reason) => {
            Some(reason.clone())
        }
        Phase::Agent {
            stop: Some(Interrupt::Cancel(_)),
            ..
        } => Some("Cancelling the active turn…".into()),
        Phase::Agent {
            stop: Some(Interrupt::Timeout),
            ..
        } => Some("Stopping the timed-out turn…".into()),
        Phase::Agent { waiting: true, .. } => Some("Answer the agent in its thread.".into()),
        Phase::Child { cancel: Some(_) } => Some("Stopping the child workflow…".into()),
        Phase::Child { cancel: None } => Some("Waiting for the child workflow.".into()),
        Phase::Wait { channel, .. } => Some(match channel {
            Some(channel) => format!("Waiting for a signal on {channel}."),
            None => "Waiting for a JSON signal.".into(),
        }),
        Phase::Ask { request, .. } => Some(request.title.chars().take(256).collect()),
        Phase::Queue { .. } | Phase::Retry { .. } => {
            steps.last().and_then(|step| step.detail.clone())
        }
        Phase::Paused { .. } | Phase::Sleep { .. } => steps
            .iter()
            .rev()
            .find(|s| s.visible())
            .and_then(|step| step.detail.clone()),
        _ => None,
    }
}

impl Entry {
    // A group waits when none of its lanes has anything to do but wait.
    pub(super) fn status(&self) -> Status {
        let halted = self.halted();
        let busy = |lane: &Lane| match lane.phase {
            Phase::Agent { waiting: false, .. } | Phase::Agent { stop: Some(_), .. } => true,
            Phase::Ready => !halted && !lane.steps.is_empty(),
            _ => false,
        };
        if matches!(self.phase, Phase::Group) && !self.lanes.iter().any(busy) {
            return Status::Waiting;
        }
        self.phase.status()
    }

    pub(super) fn summary(&self, full: bool) -> Run {
        let status = self.status();
        // An unconfirmed member requires different recovery from a known failure.
        let detail = match &self.phase {
            _ if self.on_end.is_some() && !status.ended() => self.end_detail(),
            phase if self.lanes.is_empty() => phase_detail(phase, &self.steps),
            Phase::Queue { .. } => Some("Queued to take back its places.".into()),
            Phase::Cancelled(reason) => Some(reason.clone()),
            Phase::Paused { uncertain: true } => self
                .lanes
                .iter()
                .filter(|lane| matches!(lane.phase, Phase::Paused { uncertain: true }))
                .find_map(|lane| phase_detail(&lane.phase, &lane.steps)),
            _ => self
                .lanes
                .iter()
                .filter(|lane| !matches!(lane.phase, Phase::Cancelled(_)))
                .find_map(|lane| phase_detail(&lane.phase, &lane.steps)),
        };
        let result = if status == Status::Completed {
            match &self.phase {
                Phase::Returned(value) => Some(value),
                _ => self.steps.iter().rev().find_map(StepRecord::output),
            }
            .map(|v| match v {
                Value::String(text) if !full => Value::String(
                    text.lines()
                        .next()
                        .unwrap_or("")
                        .chars()
                        .take(256)
                        .collect(),
                ),
                _ => v.clone(),
            })
        } else {
            None
        };
        Run {
            run_id: self.run_id.clone(),
            parent_run_id: self.parent_run_id.clone(),
            workflow: self.workflow.clone(),
            version: self.version,
            project: self.project.clone(),
            title: self.title.clone(),
            tags: self.tags.clone(),
            subject: self.subject.clone(),
            status,
            detail,
            result,
            pauses: self.pauses,
            revision: self.revision,
            started_at: self.started_at.clone(),
            updated_at: self.updated_at.clone(),
            ended_at: status.ended().then(|| self.updated_at.clone()),
            uncertain: matches!(self.phase, Phase::Paused { uncertain: true }),
            cancelling: self.stopping() || matches!(self.phase, Phase::Child { cancel: Some(_) }),
            progress: self.progress(),
        }
    }

    pub(super) fn progress(&self) -> Progress {
        // A lane that still runs or has failed keeps the two-second refresh going.
        let current = self
            .on_end
            .as_ref()
            .map(|end| (&end.step, &self.phase))
            .or_else(|| {
                self.lanes
                    .iter()
                    .filter_map(|lane| Some((lane.steps.last()?, &lane.phase)))
                    .filter(|(step, _)| step.status != StepStatus::Completed)
                    .min_by_key(|(step, _)| step.status != StepStatus::Running)
            })
            .or_else(|| {
                let last = self.records().rev().find(|s| s.visible())?;
                Some((last, &self.phase))
            });
        Progress {
            done: self
                .records()
                .filter(|step| step.visible() && step.status == StepStatus::Completed)
                .count(),
            failed: self
                .journal()
                .filter(|step| step.status == StepStatus::Failed)
                .count(),
            total: self.visible_steps.unwrap_or(self.total).saturating_sub(
                self.records()
                    .filter(|step| step.skipped && step.kind != "body")
                    .count(),
            ),
            step: current.map(|(step, phase)| Current {
                name: step.name.clone(),
                // A resumed run waits for its places, not for this step.
                kind: match (&self.phase, phase) {
                    (Phase::Queue { .. }, _) => super::pools::KIND.into(),
                    (_, Phase::Retry { .. }) => "retry".into(),
                    _ => step.kind.clone(),
                },
                status: step.status,
                started_at: step.started_at.clone(),
                thread_id: step.thread_id.clone(),
                child_run_id: step.child_run_id.clone(),
            }),
        }
    }

    pub(super) fn question(&self) -> Option<Question> {
        let Phase::Ask { request, kind, .. } = &self.phase else {
            return None;
        };
        let step = self.steps.last()?;
        Some(Question {
            run_id: self.run_id.clone(),
            name: step.name.clone(),
            request: request.clone(),
            kind: kind.clone(),
            asked_at: step.started_at.clone(),
            thread: self
                .steps
                .iter()
                .rev()
                .find_map(|s| s.thread_id.clone())
                .map(|id| Thread {
                    thread_id: id,
                    environment_id: None,
                }),
        })
    }

    pub(super) fn detail(&self) -> Detail {
        Detail {
            run: self.summary(true),
            input: self.input.clone(),
            key: self.key.clone(),
            steps: self.journal().filter(|s| s.visible()).cloned().collect(),
            questions: self.question().into_iter().collect(),
        }
    }
}
