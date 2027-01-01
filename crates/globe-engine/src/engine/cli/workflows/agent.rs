//! Provider calls share the native checkpoint, but can address only the runs
//! and data of the thread that requested them in this project.
mod output;

use super::*;
use definition::label;
use machine::STALE;
use serde_json::json;

const MISSING: &str = "No such workflow run in this conversation.";

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Actor {
    pub project: String,
    pub thread: String,
}

impl Actor {
    pub(super) fn valid(&self) -> bool {
        Uuid::try_parse(&self.project).is_ok() && Uuid::try_parse(&self.thread).is_ok()
    }

    fn owns(&self, run: &Entry) -> bool {
        run.actor.as_ref() == Some(self)
    }

    fn find(&self, book: &Book, id: &str) -> Result<usize, String> {
        book.runs
            .iter()
            .position(|run| self.owns(run) && run.run_id == id)
            .ok_or_else(|| MISSING.into())
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Confirmation {
    pub project: PathBuf,
    pub action: String,
    pub details: String,
}

impl Confirmation {
    pub fn accepts(&self, value: &Value) -> bool {
        serde_json::to_value(self).is_ok_and(|request| &request == value)
    }
}

// IDs are trimmed at the MCP boundary. Keys, kinds, wait names and channels
// are exact matches and can contain meaningful leading or trailing spaces.
pub(super) fn id<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let value = String::deserialize(d)?;
    let trimmed = value.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if trimmed.is_empty() {
        return Err(serde::de::Error::custom(
            "Provide a nonblank workflow identifier.",
        ));
    }
    Ok(trimmed.to_owned())
}

fn optional_id<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    id(d).map(Some)
}

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "action",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Request {
    List {
        status: Option<Status>,
        tag: Option<String>,
        subject: Option<String>,
        limit: Option<usize>,
        #[serde(
            default,
            deserialize_with = "optional_id",
            skip_serializing_if = "Option::is_none"
        )]
        before: Option<String>,
    },
    Read {
        #[serde(deserialize_with = "id")]
        run_id: String,
    },
    Questions {
        kind: Option<String>,
    },
    Store {
        key: Option<String>,
    },
    Hooks {},
    StoreSet {
        key: String,
        value: Value,
    },
    StoreDelete {
        key: String,
    },
    Resume {
        #[serde(deserialize_with = "id")]
        run_id: String,
    },
    Cancel {
        #[serde(deserialize_with = "id")]
        run_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    Withdraw {
        #[serde(deserialize_with = "id")]
        run_id: String,
        wait: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    Signal {
        #[serde(
            default,
            deserialize_with = "optional_id",
            skip_serializing_if = "Option::is_none"
        )]
        run_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        wait: Option<String>,
        #[serde(
            default,
            deserialize_with = "optional_id",
            skip_serializing_if = "Option::is_none"
        )]
        workflow: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        channel: Option<String>,
        value: Value,
        #[serde(
            default,
            deserialize_with = "optional_id",
            skip_serializing_if = "Option::is_none"
        )]
        signal_id: Option<String>,
    },
    Start {
        #[serde(deserialize_with = "id")]
        workflow: String,
        #[serde(default = "empty_input")]
        input: Value,
        #[serde(deserialize_with = "id")]
        idempotency_key: String,
    },
}

pub(super) fn empty_input() -> Value {
    json!({})
}

pub(super) fn valid_start_key(key: &str) -> bool {
    label(key, 256) && !key.starts_with("trigger:") && !key.starts_with("invoke:")
}

#[derive(PartialEq, Eq)]
enum Target {
    Start(Vec<Definition>),
    Store(u64),
    Run(String, u64),
    Signal(Address, Option<(String, u64)>),
    Hooks(Vec<(String, u64)>),
}

enum Decision {
    Return(Value),
    Review(Confirmation, Target),
}

fn call_summary(def: &Definition, steps: &[Step], agents: usize) -> String {
    let name = format!("{} v{}", def.name, def.version);
    let mut message = match agents {
        0 => format!("{name} has no agent steps to start."),
        1 => format!("{name} can start one supervised agent step."),
        n => format!("{name} can start {n} supervised agent steps."),
    };
    for step in steps {
        if let Step::Agent {
            name,
            thread: Some(earlier),
            ..
        } = step
        {
            message.push_str(&format!(" {name} continues the thread from {earlier}."));
        }
    }
    if def.has_input_loops() && def.calls().next().is_some() {
        let calls: Vec<_> = steps
            .iter()
            .filter_map(|step| match step {
                Step::Invoke {
                    name,
                    workflow,
                    version,
                    ..
                } => Some(format!("\n{name} → {workflow} v{version}")),
                _ => None,
            })
            .collect();
        let count = calls.len();
        let suffix = if count == 1 { "" } else { "s" };
        message.push_str(&format!(" It can make {count} child call{suffix}."));
        message.extend(calls);
    }
    message
}

impl Request {
    pub(in crate::engine::cli) fn readonly(&self) -> bool {
        matches!(
            self,
            Self::List { .. } | Self::Read { .. } | Self::Questions { .. } | Self::Store { .. }
        )
    }

    fn decide(
        &self,
        book: &Book,
        actor: &Actor,
        space: &crate::engine::Space,
        now: Timestamp,
    ) -> Result<Decision, String> {
        let project = &space.root;
        match self {
            Self::Hooks {} => {
                globe_core::policy::current()
                    .require(globe_core::policy::Capability::WebhookTasks)?;
                let mut hooks = Vec::new();
                let mut message = String::from(
                    "Anyone with these secret paths can start the following workflows in this project without asking again. Share them with this agent only if you trust it.",
                );
                for hook in book
                    .hooks
                    .iter()
                    .map(|r| &r.hook)
                    .filter(|hook| hook.project == actor.project)
                {
                    message.push_str(&format!(
                        "\n{} v{} / {}",
                        hook.workflow, hook.version, hook.name
                    ));
                    hooks.push((hook.id.clone(), hook.revision));
                }
                if hooks.is_empty() {
                    return Ok(Decision::Return(json!({"hooks":[]})));
                }
                self.review(
                    project,
                    "Share secret hook paths",
                    message,
                    Target::Hooks(hooks),
                )
            }
            Self::Signal {
                run_id,
                wait,
                workflow,
                channel,
                value,
                signal_id,
            } => {
                let address =
                    match (run_id, wait, workflow, channel) {
                        (Some(id), Some(wait), None, None) if label(wait, 256) => {
                            actor.find(book, id)?;
                            Address::Run {
                                run_id: id.clone(),
                                name: wait.clone(),
                            }
                        }
                        (None, None, Some(workflow), Some(channel)) if label(channel, 256) => {
                            Address::Channel {
                                workflow: workflow.clone(),
                                channel: channel.clone(),
                            }
                        }
                        _ => return Err(
                            "Address a signal with runId and wait or with workflow and channel."
                                .into(),
                        ),
                    };
                if !machine::valid_input(value)
                    || signal_id.as_deref().is_some_and(|id| !label(id, 256))
                {
                    return Err(
                        "Use a valid JSON signal and a nonblank signal ID of up to 256 bytes."
                            .into(),
                    );
                }
                if let Some(prior) = signal_id
                    .as_deref()
                    .and_then(|id| book.received(Some(actor), id, now))
                {
                    return Ok(Decision::Return(output::delivery(prior)));
                }
                if !book.enabled {
                    return Err(DISABLED.into());
                }
                let receiver = book
                    .receiver(Some(actor), &address, now)?
                    .map(|index| &book.runs[index]);
                let message = if let Some(run) = receiver {
                    if run.wait_expired(now)
                        || !matches!(run.phase, Phase::Ask { .. } | Phase::Wait { .. })
                    {
                        return Err(STALE.into());
                    }
                    let mut message = format!(
                        "{} v{} (run {}) may continue supervised agent steps.",
                        run.workflow, run.version, run.run_id
                    );
                    if let Phase::Ask { request, .. } = &run.phase {
                        request.check_signal(value)?;
                        message.push_str(&format!("\nQuestion   {}", json!(request.title)));
                    }
                    message
                } else {
                    "This will queue a signal for the next matching run in this conversation. It may continue supervised agent steps.".into()
                };
                let target = Target::Signal(
                    address,
                    receiver.map(|run| (run.run_id.clone(), run.revision)),
                );
                self.review(project, "Send workflow signal", message, target)
            }
            Self::Store { key } => {
                if key.as_deref().is_some_and(|key| !label(key, 256)) {
                    return Err("Use a nonblank store key of up to 256 bytes.".into());
                }
                Ok(Decision::Return(
                    json!({"entries":book.shared.entries(Some(actor),key.as_deref().unwrap_or(""))}),
                ))
            }
            Self::StoreSet { key, .. } | Self::StoreDelete { key } => {
                if !label(key, 256) {
                    return Err("Use a nonblank store key of up to 256 bytes.".into());
                }
                let action = if let Self::StoreSet { value, .. } = self {
                    if !machine::valid_input(value) {
                        return Err(
                            "Use up to 64 KiB of JSON with at most 16 levels of nesting.".into(),
                        );
                    }
                    "Set workflow value"
                } else {
                    let entries = book.shared.entries(Some(actor), key);
                    if !entries.iter().any(|entry| entry.key == *key) {
                        return Ok(Decision::Return(json!({"entries":entries})));
                    }
                    "Delete workflow value"
                };
                self.review(
                    project,
                    action,
                    "This changes the workflow store for this conversation.".into(),
                    Target::Store(book.shared.revision),
                )
            }
            Self::Resume { run_id } => {
                let run = &book.runs[actor.find(book, run_id)?];
                if !book.enabled {
                    return Err(DISABLED.into());
                }
                let Phase::Paused { uncertain } = run.phase else {
                    return Err("Only a paused run can resume.".into());
                };
                let def = book.definition(&run.workflow, Some(run.version))?;
                let mut message = if run.on_end.is_some() {
                    format!(
                        "{} v{} tries its onEnd cleanup again. It starts no agent step.",
                        def.name, def.version
                    )
                } else if def.requires_loop_review() {
                    let plan = run.expanded.as_ref().ok_or(STALE)?;
                    // A group counts from its first member, including lanes that finished.
                    let start = if uncertain || !run.lanes.is_empty() {
                        run.steps.len()
                    } else {
                        run.steps.len().checked_sub(1).ok_or(STALE)?
                    };
                    let remaining = plan.steps.get(start..).ok_or(STALE)?;
                    let agents = remaining
                        .iter()
                        .filter(|s| matches!(s, Step::Agent { .. }))
                        .count();
                    let mut message = call_summary(def, remaining, agents);
                    if uncertain {
                        message.push_str(" Resume checks the original receipt first. It cannot resend that step.");
                    }
                    message
                } else {
                    format!(
                        "{} v{} may continue supervised agent steps.",
                        def.name, def.version
                    )
                };
                if run.parallel && run.on_end.is_none() {
                    message.push_str(&book.side_by_side(&book.run_plan(run)?));
                }
                self.review(
                    project,
                    "Resume workflow",
                    message,
                    Target::Run(run_id.clone(), run.revision),
                )
            }
            Self::Cancel { run_id, .. } => {
                let run = &book.runs[actor.find(book, run_id)?];
                if run.phase.status().ended() {
                    return Err("This run has ended.".into());
                }
                self.review(
                    project,
                    "Stop workflow",
                    format!(
                        "Stop {} v{} and its active child or agent step.",
                        run.workflow, run.version
                    ),
                    Target::Run(run_id.clone(), run.revision),
                )
            }
            Self::Withdraw { run_id, wait, .. } => {
                let run = &book.runs[actor.find(book, run_id)?];
                if !label(wait, 256) {
                    return Err("Provide the question name in wait.".into());
                }
                let Some(question) = run
                    .question()
                    .filter(|q| q.name == *wait && !run.wait_expired(now))
                else {
                    let mut result = output::detail(book, run);
                    result["withdrawal"] = json!("not_open");
                    return Ok(Decision::Return(result));
                };
                if !book.enabled {
                    return Err(DISABLED.into());
                }
                self.review(
                    project,
                    "Withdraw question",
                    format!(
                        "Leave {} unanswered. {} v{} may continue supervised agent steps.",
                        json!(question.request.title),
                        run.workflow,
                        run.version
                    ),
                    Target::Run(run_id.clone(), run.revision),
                )
            }
            Self::List {
                status,
                tag,
                subject,
                limit,
                before,
            } => {
                let paged = limit.is_some() || before.is_some();
                let limit = limit.unwrap_or(500);
                if !(1..=500).contains(&limit)
                    || tag.as_deref().is_some_and(|s| !label(s, 64))
                    || subject.as_deref().is_some_and(|s| !label(s, 2048))
                {
                    return Err("Use nonblank filters and a limit from 1 to 500.".into());
                }
                let start = match before {
                    Some(id) => actor.find(book, id)? + 1,
                    None => 0,
                };
                let mut rows = book.runs[start..].iter().filter(|run| {
                    actor.owns(run)
                        && status.is_none_or(|s| run.status() == s)
                        && !(paged
                            && status.is_none()
                            && run.parent_run_id.is_none()
                            && matches!(run.phase, Phase::Skipped(_)))
                        && tag.as_ref().is_none_or(|tag| run.tags.contains(tag))
                        && subject
                            .as_ref()
                            .is_none_or(|s| run.subject.as_ref() == Some(s))
                });
                let runs: Vec<_> = rows
                    .by_ref()
                    .take(limit)
                    .map(|row| output::run(book, row, false))
                    .collect();
                let mut result = json!({"runs":runs});
                if paged {
                    result["more"] = json!(rows.next().is_some());
                }
                Ok(Decision::Return(result))
            }
            Self::Read { run_id } => {
                let run = &book.runs[actor.find(book, run_id)?];
                Ok(Decision::Return(output::detail(book, run)))
            }
            Self::Questions { kind } => {
                if kind.as_deref().is_some_and(|s| !label(s, 256)) {
                    return Err("Use a nonblank question kind.".into());
                }
                let mut questions: Vec<_> = book
                    .runs
                    .iter()
                    .filter(|run| actor.owns(run))
                    .filter_map(Entry::question)
                    .filter(|q| kind.is_none() || q.kind == *kind)
                    .collect();
                questions.sort_by(|a, b| {
                    a.asked_at
                        .cmp(&b.asked_at)
                        .then_with(|| a.run_id.cmp(&b.run_id))
                });
                Ok(Decision::Return(
                    json!({"questions":questions.into_iter().map(output::question).collect::<Vec<_>>()}),
                ))
            }
            Self::Start {
                workflow,
                input,
                idempotency_key,
            } => {
                if !valid_start_key(idempotency_key) {
                    return Err("Use a nonblank idempotency key of up to 256 bytes without the reserved trigger: or invoke: prefixes.".into());
                }
                if let Some(run) = book.runs.iter().find(|run| {
                    actor.owns(run)
                        && run.workflow == *workflow
                        && run.key.as_ref() == Some(idempotency_key)
                }) {
                    return Ok(Decision::Return(output::detail(book, run)));
                }
                book.can_start()?;
                let def = book.definition(workflow, None)?;
                let mut versions = vec![def.clone()];
                versions.extend(book.children(def)?.into_iter().cloned());
                let run = Entry::new(
                    book,
                    def,
                    StartScope::Conversation(actor, &space.model),
                    Some(idempotency_key.clone()),
                    None,
                    input.clone(),
                    now,
                )?;
                let plan = run.expanded.as_deref().unwrap_or(def);
                let mut summary = call_summary(def, &plan.steps, book.agent_count(plan));
                summary.push_str(&book.side_by_side(plan));
                self.review(project, "Start workflow", summary, Target::Start(versions))
            }
        }
    }

    fn review(
        &self,
        project: &Path,
        action: &str,
        message: String,
        target: Target,
    ) -> Result<Decision, String> {
        let request = serde_json::to_string(self).map_err(|e| e.to_string())?;
        let details = format!("{message}\n\n{request}");
        if details.len() > 4096
            || details
                .chars()
                .any(|c| matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        {
            return Err("Use plain text and a smaller request so the full change fits in the approval prompt.".into());
        }
        Ok(Decision::Review(
            Confirmation {
                project: project.into(),
                action: action.into(),
                details,
            },
            target,
        ))
    }
}

impl Engine {
    pub(in crate::engine::cli) fn agent_workflow(
        &self,
        thread: &str,
        project: &str,
        request: Request,
        approve: impl FnOnce(Confirmation) -> Result<(), String>,
        active: impl Fn() -> Result<(), String>,
    ) -> Result<Value, String> {
        let actor = Actor {
            project: project.into(),
            thread: thread.into(),
        };
        if !actor.valid() {
            return Err(PROJECT.into());
        }
        let space = self
            .spaces()
            .into_iter()
            .find(|s| s.id() == project)
            .ok_or(PROJECT)?;
        let store = self.workflow_store()?;
        let decide = |registry: &Registry, now: Timestamp| {
            if registry.closed || registry.hook_project.is_some() || lock(&self.0.lists).closed {
                return Err(OFFLINE.into());
            }
            active()?;
            request.decide(&registry.book, &actor, &space, now)
        };
        let (confirmation, target) = match decide(&lock(store), Timestamp::now())? {
            Decision::Return(result) => return Ok(result),
            Decision::Review(confirmation, target) => (confirmation, target),
        };
        // No registry lock is held while the desktop waits for a person.
        approve(confirmation.clone())?;
        let mut registry = lock(store);
        let now = Timestamp::now();
        let Decision::Review(current, selected) = decide(&registry, now)? else {
            return Err(STALE.into());
        };
        if confirmation != current || target != selected {
            return Err(STALE.into());
        }
        self.ready_workflow_project(actor.project.clone())?;
        active()?;
        if matches!(target, Target::Hooks(_)) {
            let snapshot = registry.book.expose_hooks(None, Some(project))?;
            let hooks: Vec<_> = snapshot
                .hooks
                .into_iter()
                .map(|hook| {
                    json!({
                        "workflow":hook.workflow,"name":hook.name,"path":hook.path
                    })
                })
                .collect();
            return Ok(json!({"hooks":hooks}));
        }
        let mut next = registry.book.clone();
        let cleanup = matches!(
            request,
            Request::StoreDelete { .. } | Request::Cancel { .. } | Request::Withdraw { .. }
        );
        let withdraw = matches!(request, Request::Withdraw { .. });
        let id = match request {
            Request::Signal {
                signal_id, value, ..
            } => {
                let Target::Signal(address, _) = target else {
                    return Err(STALE.into());
                };
                let signal = next.send(Some(&actor), address, signal_id, value, now)?;
                registry.commit(next, now, false)?;
                return Ok(output::delivery(signal));
            }
            Request::StoreSet { ref key, .. } | Request::StoreDelete { ref key } => {
                let value = match request {
                    Request::StoreSet { value, .. } => Some(value),
                    _ => None,
                };
                next.shared.update(Some(&actor), key.clone(), value, None)?;
                registry.commit(next, now, cleanup)?;
                return Ok(json!({"entries":registry.book.shared.entries(Some(&actor),key)}));
            }
            Request::Resume { run_id } => {
                next.apply_change(actor.find(&next, &run_id)?, Change::Resume, now)?;
                run_id
            }
            Request::Cancel { run_id, reason } => {
                next.apply_change(actor.find(&next, &run_id)?, Change::Cancel { reason }, now)?;
                run_id
            }
            Request::Withdraw {
                run_id,
                wait,
                reason,
            } => {
                next.apply_change(
                    actor.find(&next, &run_id)?,
                    Change::Withdraw { name: wait, reason },
                    now,
                )?;
                run_id
            }
            Request::Start {
                workflow,
                input,
                idempotency_key,
            } => {
                let def = next.definition(&workflow, None)?;
                let run = Entry::new(
                    &next,
                    def,
                    StartScope::Conversation(&actor, &space.model),
                    Some(idempotency_key),
                    None,
                    input,
                    now,
                )?;
                let id = run.run_id.clone();
                next.runs.insert(0, run);
                id
            }
            _ => return Err(STALE.into()),
        };
        registry.commit(next, now, cleanup)?;
        let book = &registry.book;
        let mut result = output::detail(book, &book.runs[actor.find(book, &id)?]);
        if withdraw {
            result["withdrawal"] = json!("withdrawn");
        }
        Ok(result)
    }
}
