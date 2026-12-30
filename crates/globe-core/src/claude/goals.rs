//! Claude reports goals in root synthetic replies and blocking Stop-hook feedback.
use super::{AssistantMessage, ContentBlock, Event, Session, System, UserBlock, Wire};
use crate::goals::{Goal, Status, valid_objective};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Default)]
pub(super) struct Goals {
    session: Option<String>,
    current: Option<Goal>,
    checked: bool,
    interrupted: bool,
    deferring: bool,
}

pub(super) enum Change {
    Only(Event),
    Also(Event),
}

impl Goals {
    pub fn continuing(session: &Session) -> Self {
        Self {
            session: session.info().map(|info| info.id.as_str().to_owned()),
            current: session.goal().cloned(),
            ..Self::default()
        }
    }

    pub fn interrupt(&mut self) {
        self.interrupted = true;
    }

    fn change(&mut self, goal: Option<Goal>) -> Event {
        self.current.clone_from(&goal);
        Event::GoalChanged(goal)
    }

    pub fn observe(&mut self, wire: &Wire) -> Option<Change> {
        match wire {
            Wire::System(System::Init { session_id, .. }) => {
                if self.session.as_ref() != Some(session_id) {
                    self.session = Some(session_id.clone());
                    self.current = None;
                    self.deferring = false;
                }
                self.checked = false;
            }
            Wire::System(System::BackgroundTasksChanged { tasks }) => {
                self.deferring = tasks
                    .iter()
                    .any(|task| task.task_type.as_deref() != Some("mcp_task"));
            }
            Wire::System(System::Notification { key }) if key == "stop-hook-block-cap" => {
                self.checked = false;
            }
            Wire::System(System::Informational {
                content: Some(text),
                ..
            }) if text.starts_with("Goal cleared after an unrecoverable error (") => {
                return Some(Change::Also(self.change(None)));
            }
            Wire::Assistant {
                parent_tool_use_id: None,
                message,
                aborted: false,
                is_api_error_message: false,
                ..
            } => {
                if message.model.as_deref() == Some("<synthetic>") {
                    return self.synthetic(message);
                }
                if self.current.as_ref().is_some_and(Goal::active) {
                    self.checked = true;
                }
            }
            Wire::User {
                is_synthetic: true,
                parent_tool_use_id: None,
                message,
                ..
            } => {
                let goal = self.current.as_mut()?;
                let text: String = message
                    .content
                    .iter()
                    .filter_map(|part| match part {
                        UserBlock::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect();
                let feedback = text
                    .strip_prefix("Stop hook feedback:\n[")?
                    .strip_prefix(&goal.objective)?
                    .strip_prefix("]: ")?;
                goal.checks = Some(goal.checks.unwrap_or(0).saturating_add(1));
                goal.status = Status::Active;
                goal.last_check = Some(feedback.trim().chars().take(4096).collect());
                return Some(Change::Only(Event::GoalChanged(Some(goal.clone()))));
            }
            Wire::Result(result) => {
                let checked = std::mem::take(&mut self.checked);
                let stopped = std::mem::take(&mut self.interrupted);
                if checked
                    && !stopped
                    && !self.deferring
                    && !result.is_error
                    && matches!(result.terminal_reason.as_deref(), None | Some("completed"))
                    && let Some(goal) = self.current.as_mut().filter(|g| g.active())
                {
                    goal.status = Status::Complete;
                    goal.last_check = None;
                    goal.created_at = None;
                    return Some(Change::Also(Event::GoalChanged(Some(goal.clone()))));
                }
            }
            _ => {}
        }
        None
    }

    fn synthetic(&mut self, message: &AssistantMessage) -> Option<Change> {
        let text: String = message
            .content
            .iter()
            .filter_map(|part| match part {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        let text = text.trim();
        if text.starts_with("Goal cleared: ") {
            return Some(Change::Only(self.change(None)));
        }
        if text.starts_with("No goal set") {
            return Some(Change::Also(self.change(None)));
        }
        let (objective, checks, set) = if let Some(objective) = text.strip_prefix("Goal set: ") {
            (objective.trim(), 0, true)
        } else {
            let active = text.strip_prefix("Goal active: ")?;
            let (objective, checks) = active.match_indices(" (").find_map(|(index, _)| {
                let (count, _) = active[index + 2..].split_once(')')?;
                let checks = match count {
                    "not yet evaluated" => 0,
                    count => count
                        .strip_suffix(" turn")
                        .or_else(|| count.strip_suffix(" turns"))?
                        .parse()
                        .ok()?,
                };
                Some((&active[..index], checks))
            })?;
            (objective, checks, false)
        };
        if !valid_objective(objective) {
            return None;
        }
        let previous = self
            .current
            .as_ref()
            .filter(|g| !set && g.objective == objective);
        let goal = Goal {
            objective: objective.to_owned(),
            status: Status::Active,
            checks: Some(checks),
            last_check: previous.and_then(|g| g.last_check.clone()),
            created_at: if set {
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .ok()
                    .map(|d| d.as_secs())
            } else {
                previous.and_then(|g| g.created_at)
            },
            tokens_used: None,
            token_budget: None,
            time_used_seconds: None,
        };
        let event = self.change(Some(goal));
        Some(if set {
            Change::Only(event)
        } else {
            Change::Also(event)
        })
    }
}
