//! A pure step, a human answer and the next wait commit together. Only an
//! agent needs an external effect, after its attempt has been checkpointed.
use super::{
    Actor, Change, Definition, Entry, Failure, Prompt, SOURCE_LIMIT, Step, StepRecord, StepStatus,
    definition::{label, render},
    pools,
    run::{Interrupt, Phase},
    source::Text,
};
use crate::models::Model;
use jiff::Timestamp;
use serde_json::{Value, json};
use uuid::Uuid;

pub(super) const STALE: &str = "This run changed. Refresh it before trying again.";
const REASON_LIMIT: usize = 4096;

pub(super) fn valid_run_input(key: Option<&str>, value: &Value) -> bool {
    valid_input(value) || super::hooks::valid_large_input(key, value)
}

pub(super) fn valid_input(value: &Value) -> bool {
    fn bounded(value: &Value, depth: usize) -> bool {
        if depth > 16 {
            return false;
        }
        match value {
            Value::Array(items) => items.iter().all(|v| bounded(v, depth + 1)),
            Value::Object(fields) => fields.values().all(|v| bounded(v, depth + 1)),
            _ => true,
        }
    }
    bounded(value, 0) && value.to_string().len() <= SOURCE_LIMIT
}

pub(super) fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value
        .get(key)
        .or_else(|| key.parse::<usize>().ok().and_then(|index| value.get(index)))
}

fn input_value<'a>(input: &'a Value, path: &[&str]) -> Result<&'a Value, String> {
    let mut value = input;
    for key in path {
        value = field(value, key)
            .ok_or_else(|| format!("Missing workflow input {}.", path.join(".")))?;
    }
    Ok(value)
}

// The outcomes that step.try and agent.try give the workflow.
pub(super) fn done(value: Value) -> Value {
    json!({"outcome":"done","value":value})
}

fn failed(reason: &str) -> Value {
    json!({"outcome":"failed","reason":reason.chars().take(512).collect::<String>()})
}

impl StepRecord {
    pub(super) fn open(step: &Step, now: Timestamp) -> Self {
        Self {
            name: step.name().to_owned(),
            kind: step.kind().to_owned(),
            status: StepStatus::Running,
            attempts: 1,
            thread_id: None,
            child_run_id: None,
            detail: None,
            result: None,
            no_answer: false,
            skipped: false,
            place: None,
            failures: Vec::new(),
            started_at: now.to_string(),
            ended_at: None,
        }
    }
}

fn display(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        _ => value.to_string(),
    }
}

pub(super) fn reason(value: Option<String>) -> Result<Option<String>, String> {
    let value = value.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    if value
        .as_ref()
        .is_some_and(|s| s.len() > REASON_LIMIT || s.contains('\0'))
    {
        return Err("Use up to 4 KiB for the reason.".into());
    }
    Ok(value)
}

impl Prompt {
    pub(super) fn answer_reason(
        &self,
        choice: &str,
        explanation: Option<String>,
    ) -> Result<Option<String>, String> {
        let offered = self
            .choices
            .iter()
            .find(|c| c.value() == choice)
            .ok_or("Select an offered choice.")?;
        let why = reason(explanation)?;
        if offered.requires_reason() && why.is_none() {
            return Err("This answer needs an explanation.".into());
        }
        Ok(why)
    }
}

pub(super) enum StartScope<'a> {
    // Its concurrent groups run in order. Hooks, and timers saved before
    // groups could run side by side, never approved more.
    Project(Option<String>),
    // The owner, or a trigger saved with its groups in view, starts the run.
    Approved(Option<String>),
    Conversation(&'a Actor, &'a Model),
}

impl Entry {
    pub(super) fn new(
        book: &super::Book,
        definition: &Definition,
        scope: StartScope<'_>,
        key: Option<String>,
        subject: Option<String>,
        input: Value,
        now: Timestamp,
    ) -> Result<Self, String> {
        if key.as_ref().is_some_and(|s| !label(s, 256))
            || subject.as_ref().is_some_and(|s| !label(s, 1024))
        {
            return Err(
                "Use a single-line key of up to 256 bytes and subject of up to 1024 bytes.".into(),
            );
        }
        if !valid_run_input(key.as_deref(), &input) {
            return Err("Use up to 64 KiB of JSON input with at most 16 levels of nesting.".into());
        }
        let (project, actor, loop_model, approved) = match scope {
            StartScope::Conversation(actor, model) => (
                None,
                Some(actor),
                definition.requires_loop_review().then_some(model),
                true,
            ),
            StartScope::Project(project) => (project, None, None, false),
            StartScope::Approved(project) => (project, None, None, true),
        };
        let expanded = definition.expand_loops(book, &input, actor)?;
        let definition = expanded.as_deref().unwrap_or(definition);
        let project = project.or_else(|| {
            actor
                .filter(|_| book.agent_count(definition) > 0)
                .map(|a| a.project.clone())
        });
        let mut entry = Self {
            expanded: expanded.clone(),
            run_id: Uuid::new_v4().to_string(),
            actor: actor.cloned(),
            parent_run_id: None,
            workflow: definition.name.clone(),
            version: definition.version,
            project,
            title: definition.name.clone(),
            tags: definition.tags.clone(),
            subject,
            key,
            input,
            total: definition.steps.len(),
            visible_steps: definition.program.as_ref().map(|_| definition.step_count()),
            steps: Vec::new(),
            phase: Phase::Ready,
            lanes: Vec::new(),
            parallel: approved && book.has_lanes(definition),
            revision: 1,
            pauses: 0,
            started_at: now.to_string(),
            updated_at: now.to_string(),
            on_end: None,
        };
        entry.title = definition.check_input_fields(&entry.input, entry.project.as_deref())?;
        for step in &definition.steps {
            if let Some(default) = loop_model
                && let Step::Agent {
                    brief,
                    title,
                    provider,
                    model,
                    ..
                } = step
            {
                // A later item must be safe to launch before the first is approved.
                let text = entry.agent_prompt(brief, title.as_ref())?;
                let selected = provider.model(model.clone());
                super::Request::check_launch(selected.as_ref().unwrap_or(default), &text)?;
            }
            if let Step::Invoke {
                workflow,
                version,
                from: None,
                item: None,
                ..
            } = step
            {
                let child = book.definition(workflow, Some(*version))?;
                child
                    .check_input_fields(&entry.input, entry.project.as_deref())
                    .map_err(|error| format!("{workflow} v{version} · {error}"))?;
            }
        }
        entry.advance(definition, now);
        Ok(entry)
    }
}

impl Definition {
    pub(super) fn check_input_fields(
        &self,
        input: &Value,
        project: Option<&str>,
    ) -> Result<String, String> {
        if let Some(program) = &self.program {
            program.check_input(input, project)?;
            return Ok(self.name.clone());
        }
        let expand = |text: &str| {
            render(text, |path| match path {
                ["input", rest @ ..] => input_value(input, rest).map(display),
                _ => Ok(String::new()),
            })
        };
        let title = match &self.title {
            Some(title) => expand(title)?,
            None => self.name.clone(),
        };
        if !label(&title, 512) {
            return Err("Use a nonempty, single-line run title of up to 512 bytes.".into());
        }
        // A missing input in the final prompt must be discovered before the first
        // agent can touch the workspace.
        for step in &self.steps {
            let text = match step {
                Step::Value {
                    value: Text::Native(value),
                    ..
                } => value,
                Step::Agent {
                    brief: Text::Native(brief),
                    ..
                } => brief,
                Step::Ask {
                    title: Text::Native(title),
                    ..
                } => title,
                Step::Stop { reason, .. } => reason,
                Step::Wait {
                    channel: Some(Text::Native(channel)),
                    ..
                } => channel,
                _ => continue,
            };
            expand(text)?;
        }
        Ok(title)
    }
}

impl Entry {
    pub(super) fn touch(&mut self, now: Timestamp) -> Result<(), String> {
        self.revision = self.revision.checked_add(1).ok_or(STALE)?;
        self.updated_at = now.to_string();
        Ok(())
    }

    pub(super) fn previous(&self, name: &str) -> Result<&Value, String> {
        self.steps
            .iter()
            .find(|s| s.name == name && s.status == StepStatus::Completed)
            .and_then(StepRecord::output)
            .ok_or_else(|| format!("The earlier step {name} produced no result."))
    }

    pub(super) fn expand(&self, text: &str) -> Result<String, String> {
        render(text, |path| {
            let value = match path {
                ["input", rest @ ..] => input_value(&self.input, rest)?,
                ["steps", name] => self.plain_result(name)?,
                ["steps", name, fields @ ..] => input_value(self.previous(name)?, fields)
                    .map_err(|_| format!("{name} did not return {}.", fields.join(".")))?,
                _ => return Err("Unknown workflow reference.".into()),
            };
            Ok(display(value))
        })
    }

    pub(super) fn text(&self, text: &Text) -> Result<String, String> {
        match text {
            Text::Native(template) => self.expand(template),
            Text::Source(expr) => expr.string(self),
        }
    }

    fn agent_prompt(&self, brief: &Text, title: Option<&Text>) -> Result<String, String> {
        let text = self.text(brief)?;
        if text.trim().is_empty() {
            return Err("The agent prompt is empty.".into());
        }
        if let Some(title) = title
            && !label(&self.text(title)?, 512)
        {
            return Err("Use a short, single-line agent title.".into());
        }
        Ok(text)
    }

    fn plain_result(&self, name: &str) -> Result<&Value, String> {
        let value = self.previous(name)?;
        if self.steps.iter().any(|s| s.name == name && s.kind == "ask") {
            return value.get("choice").ok_or_else(|| STALE.to_owned());
        }
        Ok(value)
    }

    pub(super) fn complete(&mut self, value: Option<Value>, now: Timestamp) {
        let step = self.steps.last_mut().expect("open step");
        step.status = StepStatus::Completed;
        step.ended_at = Some(now.to_string());
        step.result = value;
        step.detail = None;
    }

    pub(super) fn unanswered(&mut self, def: &Definition, reason: String, now: Timestamp) {
        self.complete(None, now);
        let current = self.steps.last_mut().expect("open wait");
        current.no_answer = true;
        current.detail = Some(reason);
        self.advance(def, now);
    }

    pub(super) fn prompt(&self, step: &Step) -> Result<Prompt, String> {
        let Step::Ask {
            title,
            choices,
            kind_label,
            data,
            links,
            ..
        } = step
        else {
            return Err(STALE.into());
        };
        let title = self.text(title)?;
        if title.trim().is_empty() {
            return Err("The question has no title.".into());
        }
        let links: Vec<super::QuestionLink> = match links {
            Some(value) => serde_json::from_value(value.value(self)?)
                .map_err(|_| "Pass an array of question links with a label and URL.")?,
            None => Vec::new(),
        };
        if links.len() > 12
            || links
                .iter()
                .any(|link| !label(&link.label, 200) || link.web_url().is_none())
        {
            return Err("Use up to 12 question links with a short label and a web address.".into());
        }
        Ok(Prompt {
            title,
            links,
            choices: choices.clone(),
            kind_label: kind_label.clone(),
            data: data
                .as_ref()
                .map(|expr| expr.value(self))
                .transpose()?
                .filter(|v| !v.is_null()),
        })
    }

    pub(super) fn fail(&mut self, detail: &str, uncertain: bool, now: Timestamp) {
        // A run in its cleanup has finished its body, so it stops there.
        if self.on_end.is_some() {
            self.halt_ending(detail, now);
            return;
        }
        self.pauses = self.pauses.saturating_add(1);
        self.end_step(detail, now);
        self.phase = Phase::Paused { uncertain };
    }

    // The agent certainly ended or never started. An uncertain delivery must
    // pause instead, so agent.try can't start a second agent beside the first.
    pub(super) fn agent_failed(&mut self, def: &Definition, detail: &str, now: Timestamp) {
        if let Some(Step::Agent { catch: true, .. }) =
            def.steps.get(self.steps.len().saturating_sub(1))
        {
            self.complete(Some(failed(detail)), now);
            self.advance(def, now);
        } else {
            self.fail(detail, false, now);
        }
    }

    fn end_step(&mut self, detail: &str, now: Timestamp) {
        let step = self.steps.last_mut().expect("open step");
        step.status = StepStatus::Failed;
        step.detail = Some(detail.chars().take(512).collect());
        step.ended_at = Some(now.to_string());
    }

    pub(super) fn cancelled(&mut self, reason: String, now: Timestamp) {
        if self
            .steps
            .last()
            .is_some_and(|s| s.status == StepStatus::Running)
        {
            self.end_step(&reason, now);
        }
        self.phase = Phase::Cancelled(reason);
    }

    pub(super) fn recheck_delivery(&mut self, stop: Option<Interrupt>) -> Result<(), String> {
        let step = self.steps.last_mut().ok_or(STALE)?;
        step.status = StepStatus::Running;
        step.ended_at = None;
        step.detail = None;
        self.phase = Phase::Agent {
            waiting: false,
            stop,
        };
        Ok(())
    }

    pub(super) fn advance(&mut self, definition: &Definition, now: Timestamp) {
        while let Some(step) = definition.steps.get(self.steps.len()) {
            if self.parallel
                && let Some(group) = definition.group_at(self.steps.len())
            {
                self.open_group(definition, group.lanes, now);
                return;
            }
            self.steps.push(StepRecord::open(step, now));
            if let Err(error) = self.evaluate(definition, step, now) {
                self.pause_step(definition, &error, now);
                return;
            }
            if !matches!(self.phase, Phase::Ready)
                || matches!(
                    step,
                    Step::Agent { .. } | Step::Store { .. } | Step::Invoke { .. }
                )
            {
                return;
            }
        }
        self.phase = Phase::Completed;
    }

    // Evaluate the current step again after a pause.
    pub(super) fn repeat(&mut self, definition: &Definition, now: Timestamp) -> Result<(), String> {
        let index = self.steps.len().checked_sub(1).ok_or(STALE)?;
        let step = definition.steps.get(index).ok_or(STALE)?;
        if let Err(error) = self.evaluate(definition, step, now) {
            self.pause_step(definition, &error, now);
        } else if self.steps[index].status == StepStatus::Completed
            && matches!(self.phase, Phase::Ready)
        {
            self.advance(definition, now);
        }
        Ok(())
    }

    // The pool has room for every place this run waits for.
    pub(super) fn admitted(
        &mut self,
        definition: &Definition,
        now: Timestamp,
    ) -> Result<(), String> {
        if self.on_end.is_some() {
            return self.end_admitted(now);
        }
        if !self.lanes.is_empty() {
            return self.resume_lanes(definition, now);
        }
        let step = self.steps.last_mut().ok_or(STALE)?;
        if step.kind == pools::KIND {
            self.complete(None, now);
            self.advance(definition, now);
            return Ok(());
        }
        // Its time limit starts when the step does.
        step.started_at = now.to_string();
        step.detail = None;
        self.repeat(definition, now)
    }

    fn evaluate(&mut self, def: &Definition, step: &Step, now: Timestamp) -> Result<(), String> {
        self.phase = Phase::Ready;
        match step {
            Step::Store { .. } | Step::Invoke { .. } => {}
            Step::Enter { pool, .. } => {
                self.steps.last_mut().ok_or(STALE)?.detail = Some(pools::queued(pool));
                self.phase = Phase::Queue { returning: false };
            }
            Step::Control { action, .. } => {
                let applied = action.apply(self, def.program.as_ref().ok_or(STALE)?)?;
                self.complete(applied.value, now);
                self.steps.last_mut().ok_or(STALE)?.no_answer = applied.undefined;
                let next = self.steps.len();
                for step in def.steps.iter().skip(next).take(applied.pass) {
                    let mut record = StepRecord::open(step, now);
                    record.status = StepStatus::Completed;
                    record.ended_at = Some(now.to_string());
                    record.skipped = true;
                    self.steps.push(record);
                }
            }
            Step::Value { name, value, catch } => {
                let evaluate = || {
                    let value = match value {
                        Text::Native(template) => Value::String(self.expand(template)?),
                        Text::Source(expr) => expr.optional(self)?.unwrap_or(Value::Null),
                    };
                    let value = if *catch { done(value) } else { value };
                    if let Some(program) = &def.program {
                        program.check_output(name, &value)?;
                    }
                    Ok::<_, String>(value)
                };
                let value = match evaluate() {
                    Err(reason) if self.defer_retry(def, &reason, now) => return Ok(()),
                    Err(reason) if *catch => failed(&reason),
                    result => result?,
                };
                self.complete(Some(value), now);
            }
            Step::Agent { brief, title, .. } => {
                self.agent_prompt(brief, title.as_ref())?;
            }
            Step::Ask { question_kind, .. } => {
                self.phase = Phase::Ask {
                    request: self.prompt(step)?,
                    kind: question_kind.clone(),
                    until: step.wait_deadline(now),
                };
            }
            Step::Stop {
                unless,
                when,
                reason,
                ..
            } => {
                let stop = if let Some(condition) = unless.as_ref().or(when.as_ref()) {
                    let matched = display(self.plain_result(&condition.step)?) == condition.equals;
                    matched == when.is_some()
                } else {
                    true
                };
                if stop {
                    let reason = self.expand(reason)?;
                    self.phase = Phase::Stopped(reason.chars().take(1024).collect());
                }
                self.complete(None, now);
            }
            Step::Sleep { seconds, .. } => {
                let until = now.as_millisecond() + i64::from(*seconds) * 1000;
                let wake = Timestamp::from_millisecond(until).map_err(|e| e.to_string())?;
                self.steps.last_mut().expect("sleep step").detail = Some(wake.to_string());
                self.phase = Phase::Sleep { until };
            }
            Step::Wait { channel, .. } => {
                let channel = channel.as_ref().map(|s| self.text(s)).transpose()?;
                if channel.as_deref().is_some_and(|c| !label(c, 256)) {
                    return Err("Use a nonempty channel of up to 256 bytes.".into());
                }
                self.phase = Phase::Wait {
                    channel,
                    until: step.wait_deadline(now),
                };
            }
        }
        Ok(())
    }

    pub(super) fn wait_expired(&self, now: Timestamp) -> bool {
        matches!(self.phase,
            Phase::Ask { until: Some(due), .. } | Phase::Wait { until: Some(due), .. }
            if due <= now.as_millisecond())
    }

    pub(super) fn apply(
        &mut self,
        definition: &Definition,
        change: Change,
        now: Timestamp,
        actor: Option<&super::Actor>,
    ) -> Result<(), String> {
        if self.phase.status().ended() {
            return Err("This run has ended.".into());
        }
        // Only the cleanup is left, so only a cancel or a resume applies.
        if self.on_end.is_some() {
            self.touch(now)?;
            return match change {
                Change::Cancel { reason: why } => {
                    let detail = reason(why)?.unwrap_or_else(|| "Cancelled by the user.".into());
                    self.cancel_ending(detail, now)
                }
                Change::Resume | Change::Retry => self.resume_ending(definition, now),
                Change::Forget => Err("Cancel the active run before removing it.".into()),
                Change::Deliver { .. } | Change::Signal { .. } | Change::Withdraw { .. } => {
                    Err(STALE.into())
                }
            };
        }
        if self.wait_expired(now)
            && matches!(
                change,
                Change::Signal { .. } | Change::Deliver { .. } | Change::Withdraw { .. }
            )
        {
            return Err("This wait has timed out.".into());
        }
        self.touch(now)?;
        if !self.lanes.is_empty() {
            return self.apply_group(definition, change, now);
        }
        match change {
            Change::Deliver { name, value } => {
                if !matches!(self.phase, Phase::Wait { .. })
                    || self.steps.last().is_none_or(|step| step.name != name)
                {
                    return Err(STALE.into());
                }
                if !valid_input(&value) {
                    return Err(
                        "Use up to 64 KiB of JSON with at most 16 levels of nesting.".into(),
                    );
                }
                if let Some(program) = &definition.program {
                    program.check_output(&name, &value)?;
                }
                self.complete(Some(value), now);
                self.advance(definition, now);
            }
            Change::Signal {
                name,
                choice,
                reason: why,
            } => {
                let Phase::Ask { request, .. } = &self.phase else {
                    return Err(STALE.into());
                };
                if self.steps.last().is_none_or(|step| step.name != name) {
                    return Err(STALE.into());
                }
                let why = request.answer_reason(&choice, why)?;
                let by = actor.map_or_else(|| "local".into(), |a| format!("thread {}", a.thread));
                let mut result =
                    json!({"choice":choice,"answeredAt":now.to_string(),"answeredBy":by});
                if why.is_some() || definition.program.is_none() {
                    result["reason"] = json!(why);
                }
                self.complete(Some(result), now);
                self.advance(definition, now);
            }
            Change::Withdraw { name, reason: why } => {
                if !matches!(self.phase, Phase::Ask { .. } | Phase::Wait { .. })
                    || self.steps.last().is_none_or(|step| step.name != name)
                {
                    return Err(STALE.into());
                }
                let detail = reason(why)?.unwrap_or_else(|| {
                    if matches!(self.phase, Phase::Wait { .. }) {
                        "Wait withdrawn.".into()
                    } else {
                        "Question withdrawn.".into()
                    }
                });
                if definition.program.is_some() {
                    self.unanswered(definition, detail, now);
                } else {
                    self.complete(Some(Value::Null), now);
                    self.phase = Phase::Stopped(detail);
                }
            }
            Change::Cancel { reason: why } => {
                let detail = reason(why)?.unwrap_or_else(|| "Cancelled by the user.".into());
                match &mut self.phase {
                    Phase::Agent { stop, .. } => *stop = Some(Interrupt::Cancel(detail)),
                    Phase::Child { cancel } => *cancel = Some(detail),
                    Phase::Paused { uncertain: true } => {
                        self.recheck_delivery(Some(Interrupt::Cancel(detail)))?
                    }
                    _ => self.cancelled(detail, now),
                }
            }
            Change::Resume | Change::Retry => {
                let Phase::Paused { uncertain } = &self.phase else {
                    return Err("Only a paused run can resume.".into());
                };
                if *uncertain {
                    if matches!(change, Change::Retry) {
                        return Err(
                            "Delivery is unconfirmed. Use Resume to check the original receipt."
                                .into(),
                        );
                    }
                    return self.recheck_delivery(None);
                }
                let queue = self.return_detail(definition);
                self.reopen(now)?;
                if queue.is_some() {
                    self.steps.last_mut().ok_or(STALE)?.detail = queue;
                    self.phase = Phase::Queue { returning: true };
                } else {
                    self.repeat(definition, now)?;
                }
            }
            Change::Forget => return Err("Cancel the active run before removing it.".into()),
        }
        Ok(())
    }

    // A manual resume starts a new series of attempts at the failed step.
    pub(super) fn reopen(&mut self, now: Timestamp) -> Result<(), String> {
        let step = self.steps.last_mut().ok_or(STALE)?;
        step.attempts = step.attempts.checked_add(1).ok_or(STALE)?;
        step.failures.push(Failure {
            retrying: false,
            thread_id: step.thread_id.take(),
            detail: step.detail.take().unwrap_or_default(),
            ended_at: step.ended_at.take().unwrap_or_default(),
        });
        if step.failures.len() > 8 {
            step.failures.remove(0);
        }
        step.status = StepStatus::Running;
        step.started_at = now.to_string();
        step.result = None;
        Ok(())
    }
}
