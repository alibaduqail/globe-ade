//! Only the live desktop can approve a particular write. The tool caller gets
//! neither an approval token nor control over the destination or GitHub command.
use super::super::tools;
use super::{
    Environment, Reader, Reply, STALE, ThreadHandle, Workspace, active, github, identity, report,
};
use crate::{
    links::{Edit, Item, Kind},
    thread::Action,
};
use github::{Inspection, Mutation, Pull};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{os::unix::net::UnixStream, path::PathBuf};

mod input;
pub use input::{Create, Merge, Rerun, Respond, Review, Update};

#[derive(Clone, Serialize, Deserialize)]
pub struct Confirmation {
    pub project: PathBuf,
    pub action: String,
    pub destination: String,
    pub viewer: String,
    pub head: Option<String>,
    pub details: String,
}

impl Confirmation {
    pub fn accepts(&self, value: &Value) -> bool {
        serde_json::to_value(self).is_ok_and(|approved| &approved == value)
    }
}

struct Session<'a> {
    parent: &'a ThreadHandle,
    key: &'a str,
    peer: &'a UnixStream,
    project: PathBuf,
    workspace: Workspace,
    turn: usize,
}

impl<'a> Session<'a> {
    fn start(
        parent: &'a ThreadHandle,
        key: &'a str,
        peer: Option<&'a UnixStream>,
    ) -> Result<Self, String> {
        let peer = peer.ok_or("A live provider connection is required.")?;
        let (project, turn) =
            parent.read(|t| (t.record().project.clone(), t.record().session.turns().len()));
        let session = Self {
            parent,
            key,
            peer,
            project,
            workspace: active(parent, key)?,
            turn,
        };
        session.check()?;
        Ok(session)
    }

    fn check(&self) -> Result<(), String> {
        if crate::engine::serve::there(self.peer)
            && active(self.parent, self.key)? == self.workspace
            && self.parent.read(|t| {
                !tools::is_plan(t)
                    && t.record().project == self.project
                    && t.record().session.turns().len() == self.turn
            })
        {
            Ok(())
        } else {
            Err(STALE.into())
        }
    }

    fn ask(
        &self,
        action: &str,
        destination: String,
        viewer: &str,
        head: &str,
        details: String,
    ) -> Result<(), String> {
        self.check()?;
        let request = Confirmation {
            project: self.project.clone(),
            action: action.into(),
            destination,
            viewer: viewer.into(),
            head: Some(head.into()),
            details,
        };
        if request.details.len() > 4096
            || request.details.chars().any(|c| {
                (c.is_control() && !matches!(c, '\n' | '\t'))
                    || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
            })
        {
            return Err(
                "Use plain text of at most 4,096 bytes so the entire change can be reviewed."
                    .into(),
            );
        }
        let result = tools::confirm(self.parent, self.key, self.peer, request.clone())?;
        if !matches!(result,Reply::Tool(ref value) if request.accepts(value)) {
            return Err("The GitHub action was not approved.".into());
        }
        self.check()
    }

    fn linked(&self, mut result: Value) -> Result<Reply, String> {
        let url = result["url"].as_str().ok_or(super::INVALID)?;
        let link = Edit::Link {
            kind: Kind::Pull,
            urls: vec![url.to_owned()],
        };
        if self.check().is_err() || self.parent.desk(Action::Links(Box::new(link))).is_err() {
            result["note"] =
                json!("GitHub confirmed this result, but the thread link could not be saved.");
        }
        Ok(Reply::Tool(result))
    }
}

struct Proposal {
    action: &'static str,
    details: String,
    change: Mutation,
}

impl Proposal {
    fn new(action: &'static str, details: impl Into<String>, change: Mutation) -> Self {
        Self {
            action,
            details: details.into(),
            change,
        }
    }
    fn change(action: &'static str, change: github::Action) -> Self {
        Self::new(action, "", Mutation::Change(change))
    }
}

trait EditPull {
    fn propose(
        self,
        inspection: &Inspection<'_>,
        pull: &Pull,
        result: &mut Value,
    ) -> Result<Proposal, String>;
}

fn alter(
    edit: impl EditPull,
    repo: Option<&str>,
    number: Option<u64>,
    parent: &ThreadHandle,
    key: &str,
    peer: Option<&UnixStream>,
) -> Result<Reply, String> {
    let session = Session::start(parent, key, peer)?;
    let reader = Reader::open(&session.workspace, repo)?;
    let inspection = reader.pull(number, true)?;
    let pull = inspection.detail()?;
    let mut result = identity(reader.repository(), inspection.data())?;
    let proposal = edit.propose(&inspection, &pull, &mut result)?;
    let approval = inspection.approval(proposal.change)?;
    let details = format!(
        "{}\nBase branch  {}\n\n{}",
        pull.title, pull.base, proposal.details
    );
    session.ask(
        proposal.action,
        format!("{} #{}", reader.repository(), pull.number),
        &pull.access.viewer,
        &pull.head,
        details,
    )?;
    let fresh = Reader::open(&session.workspace, Some(reader.repository()))?;
    fresh
        .pull(Some(pull.number), true)?
        .send(approval, || session.check().is_ok())?;
    session.linked(result)
}

impl Create {
    pub(in crate::engine::cli) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        peer: Option<&UnixStream>,
    ) -> Result<Reply, String> {
        let session = Session::start(parent, key, peer)?;
        if self.private == Some(true) || self.labels.is_some() {
            return Err("Open a standard GitHub pull request. Add labels separately with pull_request_update.".into());
        }
        let reader = Reader::open(&session.workspace, None)?;
        let opening = reader.opening()?;
        let initial = &opening.snapshot;
        if self
            .head
            .as_ref()
            .is_some_and(|head| *head != initial.branch)
        {
            return Err("The requested branch is not checked out in this thread.".into());
        }
        let existing = initial.pr.as_ref().filter(|p| p.open());
        let base = existing
            .map(|pr| pr.base.as_str())
            .or(self.base.as_deref())
            .unwrap_or(&opening.default_branch);
        let current_stack = existing.and_then(|pr| pr.access.merge.stack.as_ref());
        let join = if self.stack == Some(true) && current_stack.is_none() {
            if !opening.pushed
                || self
                    .base
                    .as_ref()
                    .is_some_and(|requested| requested != base)
            {
                return Err("Review the pushed branch and the existing pull request's base before stacking.".into());
            }
            Some(reader.stack_join(initial, base)?)
        } else {
            None
        };
        let (created, number) = if let Some(existing) = existing {
            if let Some(plan) = &join {
                session.ask(
                    "Join GitHub stack",
                    format!("{} #{}", initial.repo, existing.number),
                    &opening.viewer,
                    &initial.head,
                    format!("{}\n{}", existing.title, plan.description()),
                )?;
            }
            (false, existing.number)
        } else {
            if !opening.pushed {
                return Err("Push this thread's branch to origin first.".into());
            }
            let draft = self.draft.unwrap_or(false);
            if base.is_empty() || base == initial.branch || self.title.trim().is_empty() {
                return Err("Enter a title and a different base branch.".into());
            }
            let mut details = format!(
                "{} → {base}\n\n{}\n\n{}",
                initial.branch, self.title, self.body
            );
            if let Some(plan) = &join {
                details.push_str("\n\n");
                details.push_str(&plan.description());
            }
            session.ask(
                match (draft, join.is_some()) {
                    (true, true) => "Create draft and join stack",
                    (false, true) => "Create PR and join stack",
                    (true, false) => "Create draft",
                    (false, false) => "Create pull request",
                },
                initial.repo.clone(),
                &opening.viewer,
                &initial.head,
                details,
            )?;
            let fresh = Reader::open(&session.workspace, Some(&initial.repo))?;
            if let Some(plan) = &join
                && &fresh.stack_join(initial, base)? != plan
            {
                return Err(STALE.into());
            }
            let url = fresh.publish(&opening, base, &self.title, &self.body, draft, || {
                session.check().is_ok()
            })?;
            (true, Item::parse(Kind::Pull, &url)?.number)
        };
        let mut result = identity(&initial.repo, &json!({"number":number}))?;
        result["created"] = json!(created);
        result["headBranch"] = json!(initial.branch);
        if let Some(plan) = join {
            let joined = Reader::open(&session.workspace, Some(&initial.repo))
                .and_then(|fresh| fresh.join_stack(&plan, number, || session.check().is_ok()));
            match joined {
                Ok(stack) => {
                    result["stack"] =
                        json!({"number":stack.number,"url":stack.url,"numbers":stack.numbers})
                }
                Err(_) if created => {
                    result["note"] = json!(
                        "The pull request is open. GitHub did not confirm stack membership. Refresh before retrying."
                    )
                }
                Err(error) => return Err(error),
            }
        } else if let Some(stack) = current_stack {
            result["stack"] = json!({"number":stack.number,"url":format!("https://github.com/{}/stack/{}",initial.repo,stack.number),
                "numbers":stack.layers.iter().map(|layer|layer.number).collect::<Vec<_>>()});
        }
        session.linked(result)
    }
}
