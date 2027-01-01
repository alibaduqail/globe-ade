use super::{Definition, Parser, Result, Schedule, Schema, identifier, label};
use crate::engine::cli::workflows::WebhookRequest;
use serde_json::Value;
use std::collections::BTreeMap;

/// A hook the workflow answers. Globe's owner still creates it, under this name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Webhook {
    pub(super) name: String,
    /// The header whose value names a run, so a sender's retry starts none.
    pub(super) key: Option<String>,
}

/// What a tracker trigger reads: `issues.opened` or `pullRequests.opened`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine::cli::workflows) enum Opening {
    Issues,
    PullRequests,
}

impl Opening {
    /// The name a workflow file and the owner's hook list use.
    pub(in crate::engine::cli::workflows) fn label(self) -> &'static str {
        match self {
            Self::Issues => "issues",
            Self::PullRequests => "pullRequests",
        }
    }

    fn prefix(self) -> &'static str {
        match self {
            Self::Issues => "issues",
            Self::PullRequests => "pull-requests",
        }
    }
}

/// Issues or pull requests opened in one project's tracker. Declaring it reads
/// nothing: Globe's owner turns it on for that project under its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::engine::cli::workflows) struct Opened {
    /// `issues` or `pull-requests`, then `-2` and on for later ones of the kind.
    pub(in crate::engine::cli::workflows) name: String,
    pub(in crate::engine::cli::workflows) kind: Opening,
    pub(in crate::engine::cli::workflows) project: String,
    /// All of them, sorted once, so repeats and order name the same trigger.
    pub(in crate::engine::cli::workflows) labels: Vec<String>,
    pub(in crate::engine::cli::workflows) query: Option<String>,
}

impl Definition {
    /// Names accepted by the project trigger form. An empty list keeps the
    /// normal webhook editor, which can also name hooks of JSON workflows.
    pub fn tracker_triggers(&self) -> Vec<String> {
        self.openings()
            .iter()
            .map(|opening| opening.name.clone())
            .collect()
    }

    /// The tracker trigger the owner turns on under `name`.
    pub(in crate::engine::cli::workflows) fn opening(&self, name: &str) -> Option<&Opened> {
        self.openings().iter().find(|opened| opened.name == name)
    }

    pub(in crate::engine::cli::workflows) fn openings(&self) -> &[Opened] {
        self.program.as_ref().map_or(&[], |p| p.opened.as_slice())
    }
}

/// A workflow that lists tracker triggers takes what they give as its payload.
pub(super) fn check_opened_payload(opened: &[Opened], payload: Option<&Schema>) -> Result<()> {
    let Some(first) = opened.first() else {
        return Ok(());
    };
    let (expected, message) = match first.kind {
        Opening::Issues => (
            Schema::issue(),
            "Use T3.Issue as the payload for a workflow started by issues.opened.",
        ),
        Opening::PullRequests => (
            Schema::pull_request(),
            "Use T3.PullRequest as the payload for a workflow started by pullRequests.opened.",
        ),
    };
    if payload != Some(&expected) {
        return Err(message.into());
    }
    Ok(())
}

impl Schema {
    fn actor() -> Self {
        Self::Struct(BTreeMap::from([
            ("login".into(), Self::String),
            ("name".into(), Self::NullOr(Box::new(Self::String))),
            ("avatarUrl".into(), Self::NullOr(Box::new(Self::String))),
        ]))
    }

    fn literals(values: &[&str]) -> Self {
        Self::Literals(values.iter().map(|value| Value::from(*value)).collect())
    }

    /// T3's `Issue`: a tracker's list entry, with the fields every Globe tracker reports.
    pub(super) fn issue() -> Self {
        let label = Self::Struct(BTreeMap::from([
            ("name".into(), Self::String),
            ("color".into(), Self::NullOr(Box::new(Self::String))),
        ]));
        let state = Self::Struct(BTreeMap::from([
            ("category".into(), Self::literals(&["open", "closed"])),
            ("name".into(), Self::String),
        ]));
        Self::Struct(BTreeMap::from([
            ("projectId".into(), Self::String),
            ("projectTitle".into(), Self::String),
            ("tracker".into(), Self::String),
            ("host".into(), Self::String),
            ("scope".into(), Self::String),
            ("key".into(), Self::String),
            ("displayKey".into(), Self::String),
            ("title".into(), Self::String),
            ("url".into(), Self::String),
            ("author".into(), Self::NullOr(Box::new(Self::actor()))),
            ("state".into(), state),
            ("createdAt".into(), Self::String),
            ("updatedAt".into(), Self::String),
            ("closedAt".into(), Self::NullOr(Box::new(Self::String))),
            ("assignees".into(), Self::Array(Box::new(Self::actor()))),
            ("labels".into(), Self::Array(Box::new(label))),
            ("commentCount".into(), Self::Integer),
        ]))
    }

    /// T3's `PullRequest` as a GitHub listing gives it. The listing has no
    /// labels, so a workflow that reads them is refused when it is saved.
    pub(super) fn pull_request() -> Self {
        let optional = |schema| Self::Optional(Box::new(schema));
        Self::Struct(BTreeMap::from([
            ("provider".into(), Self::String),
            ("host".into(), Self::String),
            ("projectId".into(), Self::String),
            ("projectTitle".into(), Self::String),
            ("repository".into(), Self::String),
            ("number".into(), Self::Integer),
            ("title".into(), Self::String),
            ("url".into(), Self::String),
            ("author".into(), Self::NullOr(Box::new(Self::actor()))),
            ("headBranch".into(), Self::String),
            ("baseBranch".into(), Self::String),
            (
                "state".into(),
                Self::literals(&["open", "closed", "merged"]),
            ),
            ("isDraft".into(), Self::Boolean),
            (
                "mergeability".into(),
                Self::literals(&["mergeable", "conflicting", "unknown"]),
            ),
            ("additions".into(), Self::Integer),
            ("deletions".into(), Self::Integer),
            ("createdAt".into(), Self::String),
            ("updatedAt".into(), Self::String),
            ("viewer".into(), optional(Self::String)),
            ("viewerReviewRequested".into(), Self::Boolean),
            (
                "reviewDecision".into(),
                optional(Self::literals(&[
                    "approved",
                    "changes-requested",
                    "review-required",
                ])),
            ),
            (
                "checksState".into(),
                optional(Self::literals(&["passing", "failing", "pending"])),
            ),
        ]))
    }
}

impl Parser<'_> {
    pub(super) fn triggers(&mut self) -> Result<(Vec<Schedule>, Vec<Webhook>, Vec<Opened>)> {
        let mut schedules = Vec::new();
        let mut hooks = Vec::<Webhook>::new();
        let mut opened = Vec::<Opened>::new();
        self.list(|p| {
            let mut kind = p.t3()?;
            if matches!(kind.as_str(), "issues" | "pullRequests") {
                p.expect(".")?;
                if p.ident()? != "opened" {
                    return Err(format!("Use {kind}.opened in triggers."));
                }
                kind.push_str(".opened");
            }
            p.expect("(")?;
            match kind.as_str() {
                "every" => schedules.push(p.every()?),
                "daily" => schedules.push(p.daily()?),
                "webhook" => {
                    let hook = p.webhook()?;
                    if hooks.iter().any(|h| h.name == hook.name) {
                        return Err("Give each webhook its own name.".into());
                    }
                    hooks.push(hook);
                }
                "issues.opened" => opened.push(p.opened(Opening::Issues)?),
                "pullRequests.opened" => opened.push(p.opened(Opening::PullRequests)?),
                _ => return Err("Use only T3.every, T3.daily, T3.webhook, T3.issues.opened or T3.pullRequests.opened in triggers.".into()),
            }
            p.close()
        })?;
        if schedules.len() > 8 || hooks.len() > 8 {
            return Err("Use at most eight schedules or eight webhooks in one definition.".into());
        }
        if !schedules.is_empty() && !hooks.is_empty() {
            return Err("Start a workflow by schedules or by webhooks, not both.".into());
        }
        for (i, schedule) in schedules.iter().enumerate() {
            if schedules[..i].contains(schedule) {
                return Err("List each schedule only once.".into());
            }
        }
        if !opened.is_empty() && (!schedules.is_empty() || !hooks.is_empty()) {
            return Err(
                "Start a workflow by new issues or pull requests alone, without schedules or webhooks."
                    .into(),
            );
        }
        if opened.len() > 8 {
            return Err(
                "Use at most eight issue or pull request triggers in one definition.".into(),
            );
        }
        // The payload is one shape, an issue or a pull request.
        if opened.iter().any(|o| o.kind != opened[0].kind) {
            return Err("Start a workflow by new issues or by new pull requests, not both.".into());
        }
        for (i, item) in opened.iter().enumerate() {
            if opened[..i].contains(item) {
                return Err("List each issue or pull request trigger only once.".into());
            }
        }
        for (i, item) in opened.iter_mut().enumerate() {
            item.name = match i {
                0 => item.kind.prefix().into(),
                _ => format!("{}-{}", item.kind.prefix(), i + 1),
            };
        }
        Ok((schedules, hooks, opened))
    }

    // Each limit is the tracker's own, so a definition saved here never fails every look.
    fn opened(&mut self, kind: Opening) -> Result<Opened> {
        let call = kind.label();
        let mut project = None;
        let mut labels = Vec::new();
        let mut query = None;
        self.fields(|p, option| {
            match (option, kind) {
                ("project", _) => project = Some(p.string()?),
                ("labels", Opening::Issues) => labels = p.list(|p| p.string())?,
                ("query", _) => query = Some(p.string()?),
                _ => return Err(format!("Unsupported {call}.opened option {option}.")),
            }
            Ok(())
        })?;
        let project = project.filter(|p| label(p, 4096)).ok_or_else(|| {
            format!(
                "Name the project {call}.opened reads, such as {{ project: \"/home/me/app\" }}."
            )
        })?;
        if labels.len() > 20
            || labels.iter().any(|l| {
                l.trim().is_empty()
                    || l.chars().count() > 200
                    || l.contains(',')
                    || l.chars().any(char::is_control)
            })
        {
            return Err(
                "Use at most 20 labels of up to 200 characters, without commas or line breaks."
                    .into(),
            );
        }
        labels.sort();
        labels.dedup();
        if query.as_deref().is_some_and(|q| {
            q.trim().is_empty() || q.chars().count() > 200 || q.chars().any(char::is_control)
        }) {
            return Err("Use a nonempty, single-line query of up to 200 characters.".into());
        }
        Ok(Opened {
            name: String::new(),
            kind,
            project,
            labels,
            query,
        })
    }

    fn webhook(&mut self) -> Result<Webhook> {
        let name = self.string()?;
        if !identifier(&name) {
            return Err(
                "Use 1–64 letters, numbers, underscores or hyphens for the webhook name.".into(),
            );
        }
        let mut key = None;
        if self.eat(",") && !self.rest_closes() {
            self.fields(|p, option| {
                if option != "key" {
                    return Err(format!("Unsupported webhook option {option}."));
                }
                key = Some(p.key_header()?);
                Ok(())
            })?;
        }
        Ok(Webhook { name, key })
    }

    // Only a header read is accepted, so no sender's request ever runs code.
    fn key_header(&mut self) -> Result<String> {
        const SHAPE: &str =
            "Write the key as (request) => request.headers['x-delivery-id'], reading one header.";
        let parens = self.eat("(");
        let param = self.ident().map_err(|_| SHAPE)?;
        if parens {
            self.expect(")").map_err(|_| SHAPE)?;
        }
        self.expect("=>").map_err(|_| SHAPE)?;
        let reads = self.ident().ok() == Some(param)
            && self.eat(".")
            && self.ident().ok().as_deref() == Some("headers");
        if !reads {
            return Err(SHAPE.into());
        }
        let header = if self.eat("[") {
            let header = self.string()?;
            self.expect("]")?;
            header
        } else if self.eat(".") {
            self.ident()?
        } else {
            return Err(SHAPE.into());
        };
        self.trivia();
        if !self.rest().starts_with([',', '}']) {
            return Err(SHAPE.into());
        }
        if header.bytes().any(|b| b.is_ascii_uppercase()) {
            return Err("Header names arrive in lower case, such as x-delivery-id.".into());
        }
        if !WebhookRequest::key_header(&header) {
            return Err("Use a supported delivery header such as x-delivery-id.".into());
        }
        Ok(header)
    }

    fn every(&mut self) -> Result<Schedule> {
        const INVALID: &str =
            "Use a whole number of minutes such as every('5 minutes') or every(300000).";
        self.trivia();
        let millis = if self.rest().starts_with(['\'', '"']) {
            let value = self.string()?;
            if value.starts_with('+') || value.trim() != value {
                return Err(INVALID.into());
            }
            u64::from(Self::duration_seconds(&value)?) * 1_000
        } else {
            self.number()?.as_u64().ok_or(INVALID)?
        };
        if !millis.is_multiple_of(60_000) {
            return Err(INVALID.into());
        }
        let minutes = u32::try_from(millis / 60_000).map_err(|_| INVALID)?;
        Schedule::choose(None, Some(minutes), None, None)
    }

    fn daily(&mut self) -> Result<Schedule> {
        let time = self.string()?;
        if !time.trim().split_once(':').is_some_and(|(hour, minute)| {
            (1..=2).contains(&hour.len())
                && minute.len() == 2
                && hour
                    .bytes()
                    .chain(minute.bytes())
                    .all(|b| b.is_ascii_digit())
        }) {
            return Err("Use a 24-hour time such as 09:00 for daily.".into());
        }
        let mut days = Vec::new();
        if self.eat(",") {
            self.trivia();
            if !self.rest().starts_with(')') {
                self.fields(|p, key| {
                    if key != "weekdays" {
                        return Err(format!("Unsupported daily option {key}."));
                    }
                    days = p.list(|p| {
                        p.number()?
                            .as_u64()
                            .and_then(|n| u8::try_from(n).ok())
                            .ok_or_else(|| "Use weekday numbers from 0 to 6.".into())
                    })?;
                    Ok(())
                })?;
            }
        }
        Schedule::choose(
            None,
            None,
            Some(&time),
            (!days.is_empty()).then_some(days.as_slice()),
        )
    }
}
