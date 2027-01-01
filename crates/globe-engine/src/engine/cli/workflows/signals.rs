//! A queued signal, its receipt and the result of consuming it share the
//! workflow checkpoint. A restart can never give it to a second wait.
use super::{
    Actor, Book, Change, DISABLED, Entry, Phase, Step,
    definition::{identifier, label},
    machine::{STALE, valid_input},
};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

const RETENTION_MS: i64 = 7 * 24 * 60 * 60 * 1000;
const MAX_RECEIPTS: usize = 1024;
const MAX_BUFFERED: usize = 128;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub enum Address {
    Run { run_id: String, name: String },
    Channel { workflow: String, channel: String },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalResult {
    pub delivery: Delivery,
    pub already_delivered: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Delivery {
    Delivered,
    Buffered,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Receipt {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    actor: Option<Actor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    outside: Option<ProjectSignal>,
    id: Option<String>,
    expires_at: i64,
    pending: Option<Message>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProjectSignal {
    project: String,
    run_id: String,
    wait: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Message {
    workflow: String,
    channel: String,
    value: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    choice: String,
    reason: Option<String>,
}

impl Answer {
    fn parse(value: &Value) -> Result<Self, String> {
        Self::deserialize(value).map_err(|e| format!("Invalid answer. {e}"))
    }
}

impl super::Prompt {
    pub(super) fn check_signal(&self, value: &Value) -> Result<(), String> {
        let answer = Answer::parse(value)?;
        self.answer_reason(&answer.choice, answer.reason).map(drop)
    }
}

impl Entry {
    fn accepts(&self, workflow: &str, expected: &str, now: Timestamp) -> bool {
        self.workflow == workflow
            && !self.wait_expired(now)
            && matches!(&self.phase, Phase::Wait { channel:Some(channel), .. } if channel == expected)
    }
}

impl Book {
    pub(super) fn signals_valid(&self) -> bool {
        self.receipts.len() <= MAX_RECEIPTS
            && self.receipts.iter().all(|receipt| {
                receipt.actor.as_ref().is_none_or(Actor::valid)
                    && receipt.id.as_deref().is_none_or(|id| label(id, 256))
                    && receipt.outside.as_ref().is_none_or(|target| {
                        receipt.actor.is_none()
                            && receipt.pending.is_none()
                            && receipt.id.is_some()
                            && Uuid::try_parse(&target.project).is_ok()
                            && Uuid::try_parse(&target.run_id).is_ok()
                            && identifier(&target.wait)
                    })
                    && receipt.pending.as_ref().is_none_or(|message| {
                        label(&message.channel, 256)
                            && valid_input(&message.value)
                            && self
                                .definitions
                                .iter()
                                .any(|def| def.name == message.workflow)
                    })
            })
    }

    pub(super) fn received(
        &self,
        actor: Option<&Actor>,
        id: &str,
        now: Timestamp,
    ) -> Option<SignalResult> {
        self.receipts
            .iter()
            .find(|receipt| {
                receipt.expires_at > now.as_millisecond()
                    && receipt.outside.is_none()
                    && receipt.actor.as_ref() == actor
                    && receipt.id.as_deref() == Some(id)
            })
            .map(|prior| SignalResult {
                delivery: if prior.pending.is_some() {
                    Delivery::Buffered
                } else {
                    Delivery::Delivered
                },
                already_delivered: prior.pending.is_none(),
            })
    }

    // Outside receipts are project-scoped and never share the owner's IDs.
    // A replay must match the original completed step, even after a restart.
    pub(super) fn with_project_signal(
        &self,
        index: usize,
        wait: String,
        value: Value,
        signal_id: Option<String>,
        now: Timestamp,
    ) -> Result<Option<Self>, String> {
        let run = &self.runs[index];
        let project = run.project.as_ref().ok_or(STALE)?;
        let id = signal_id.unwrap_or_else(|| Uuid::new_v4().to_string());
        if !identifier(&wait) || !label(&id, 256) || !valid_input(&value) {
            return Err(STALE.into());
        }
        let clock = now.as_millisecond();
        if let Some(prior) = self.receipts.iter().find_map(|receipt| {
            receipt.outside.as_ref().filter(|target| {
                target.project == *project
                    && receipt.expires_at > clock
                    && receipt.id.as_ref() == Some(&id)
            })
        }) {
            if prior.run_id != run.run_id
                || prior.wait != wait
                || !run.steps.iter().any(|step| {
                    step.name == wait
                        && step.kind == "wait"
                        && !step.no_answer
                        && step.output() == Some(&value)
                })
            {
                return Err(STALE.into());
            }
            return Ok(None);
        }
        if !self.enabled {
            return Err(DISABLED.into());
        }
        if !matches!(run.phase, Phase::Wait { .. }) {
            return Err(STALE.into());
        }
        let plan = self.run_plan(run)?;
        // Check the entire remaining plan. A sleep or second wait must not
        // defer an agent launch, a child invocation or shared store access.
        if !plan.allows_project_cleanup()
            || !plan
                .steps
                .iter()
                .skip(run.steps.len())
                .all(Step::allows_project_control)
        {
            return Err(STALE.into());
        }
        let mut next = self.clone();
        next.receipts.retain(|receipt| receipt.expires_at > clock);
        if next.receipts.len() >= MAX_RECEIPTS {
            return Err(super::store::FULL.into());
        }
        next.runs[index].apply(
            &plan,
            Change::Deliver {
                name: wait.clone(),
                value,
            },
            now,
            None,
        )?;
        next.receipts.push(Receipt {
            actor: None,
            outside: Some(ProjectSignal {
                project: project.clone(),
                run_id: run.run_id.clone(),
                wait,
            }),
            id: Some(id),
            expires_at: clock + RETENTION_MS,
            pending: None,
        });
        Ok(Some(next))
    }

    pub(super) fn receiver(
        &self,
        actor: Option<&Actor>,
        address: &Address,
        now: Timestamp,
    ) -> Result<Option<usize>, String> {
        Ok(match address {
            Address::Run { run_id, name } => Some(
                self.runs
                    .iter()
                    .position(|run| {
                        run.run_id == *run_id
                            && (actor.is_none() || run.actor.as_ref() == actor)
                            && run.steps.last().is_some_and(|step| step.name == *name)
                    })
                    .ok_or(STALE)?,
            ),
            Address::Channel { workflow, channel } => {
                if !label(channel, 256)
                    || !self.definitions.iter().any(|def| {
                        def.name == *workflow
                            && def.steps.iter().any(|step| {
                                matches!(
                                    step,
                                    Step::Wait {
                                        channel: Some(_),
                                        ..
                                    }
                                )
                            })
                    })
                {
                    return Err(
                        "Choose a registered workflow and a channel of up to 256 bytes.".into(),
                    );
                }
                self.runs.iter().rposition(|run| {
                    run.actor.as_ref() == actor && run.accepts(workflow, channel, now)
                })
            }
        })
    }

    pub(super) fn send(
        &mut self,
        actor: Option<&Actor>,
        address: Address,
        id: Option<String>,
        value: Value,
        now: Timestamp,
    ) -> Result<SignalResult, String> {
        let clock = now.as_millisecond();
        self.receipts.retain(|receipt| receipt.expires_at > clock);
        if let Some(prior) = id.as_deref().and_then(|id| self.received(actor, id, now)) {
            return Ok(prior);
        }
        if !self.enabled {
            return Err(DISABLED.into());
        }
        if !valid_input(&value) || id.as_deref().is_some_and(|id| !label(id, 256)) {
            return Err(
                "Use up to 64 KiB of JSON and a single-line signal ID up to 256 bytes.".into(),
            );
        }
        let destination = self.receiver(actor, &address, now)?;
        let pending = if let Some(index) = destination {
            let run = &self.runs[index];
            let name = run.steps.last().ok_or(STALE)?.name.clone();
            let change = match run.phase {
                Phase::Ask { .. } => {
                    let answer = Answer::parse(&value)?;
                    Change::Signal {
                        name,
                        choice: answer.choice,
                        reason: answer.reason,
                    }
                }
                Phase::Wait { .. } => Change::Deliver { name, value },
                _ => return Err(STALE.into()),
            };
            let def = self.run_plan(run)?;
            self.runs[index].apply(&def, change, now, actor)?;
            None
        } else if let Address::Channel { workflow, channel } = address {
            if self
                .receipts
                .iter()
                .filter(|receipt| receipt.pending.is_some())
                .count()
                >= MAX_BUFFERED
            {
                return Err("The workflow signal buffer is full.".into());
            }
            Some(Message {
                workflow,
                channel,
                value,
            })
        } else {
            return Err(STALE.into());
        };
        let delivery = if pending.is_some() {
            Delivery::Buffered
        } else {
            Delivery::Delivered
        };
        if id.is_some() || pending.is_some() {
            if self.receipts.len() >= MAX_RECEIPTS {
                return Err(
                    "The workflow signal history is full. Wait for old records to expire.".into(),
                );
            }
            self.receipts.push(Receipt {
                actor: actor.cloned(),
                outside: None,
                id,
                expires_at: clock + RETENTION_MS,
                pending,
            });
        }
        Ok(SignalResult {
            delivery,
            already_delivered: false,
        })
    }

    // Store reads, writes and the removal of a queued message must commit
    // alongside any step they complete. Only an agent leaves this transaction.
    pub(super) fn settle_local(
        &mut self,
        now: Timestamp,
        project: Option<&str>,
    ) -> Result<(), String> {
        self.receipts
            .retain(|receipt| receipt.expires_at > now.as_millisecond());
        if !self.enabled {
            return Ok(());
        }
        let buffered = self
            .receipts
            .iter()
            .any(|receipt| receipt.pending.is_some());
        for index in (0..self.runs.len()).rev() {
            let run = &self.runs[index];
            if !self.in_scope(run, project) {
                continue;
            }
            let store = matches!(run.phase, Phase::Ready)
                && run.steps.last().is_some_and(|step| step.kind == "store");
            if !store
                && !(buffered
                    && matches!(
                        run.phase,
                        Phase::Wait {
                            channel: Some(_),
                            ..
                        }
                    ))
            {
                continue;
            }
            let def = self.run_plan(run)?;
            let run = &mut self.runs[index];
            // Each iteration completes one of the definition's bounded steps.
            while let Some(step) = def.steps.get(run.steps.len().saturating_sub(1)) {
                let value = match (&run.phase, step) {
                    (
                        Phase::Ready,
                        Step::Store {
                            name,
                            key,
                            from,
                            access,
                        },
                    ) => {
                        let value = match (access, &def.program) {
                            (Some(access), Some(program)) => {
                                self.shared.access(run, key, access, |value| {
                                    program.check_output(name, value)
                                })
                            }
                            _ => self.shared.step(run, key, from.as_deref()),
                        };
                        match value {
                            Ok(value) => value,
                            Err(error) => {
                                if !run.defer_retry(&def, &error, now) {
                                    run.pause_step(&def, &error, now);
                                }
                                run.touch(now)?;
                                break;
                            }
                        }
                    }
                    (
                        Phase::Wait {
                            channel: Some(_), ..
                        },
                        Step::Wait { .. },
                    ) => {
                        let Some(receipt) = self.receipts.iter_mut().find(|receipt| {
                            receipt.pending.as_ref().is_some_and(|message| {
                                receipt.actor == run.actor
                                    && run.accepts(&message.workflow, &message.channel, now)
                                    && def.program.as_ref().is_none_or(|program| {
                                        program.check_output(step.name(), &message.value).is_ok()
                                    })
                            })
                        }) else {
                            break;
                        };
                        receipt.pending.take().ok_or(STALE)?.value
                    }
                    _ => break,
                };
                run.complete(Some(value), now);
                run.advance(&def, now);
                run.touch(now)?;
            }
        }
        self.receipts
            .retain(|receipt| receipt.id.is_some() || receipt.pending.is_some());
        Ok(())
    }

    pub(super) fn has_pending_signals(&self, workflow: &str, now: Timestamp) -> bool {
        self.receipts.iter().any(|receipt| {
            receipt.expires_at > now.as_millisecond()
                && receipt
                    .pending
                    .as_ref()
                    .is_some_and(|m| m.workflow == workflow)
        })
    }
}
