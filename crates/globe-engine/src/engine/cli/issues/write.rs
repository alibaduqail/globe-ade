use super::{
    Client, Reply, STALE, ThreadHandle, Workspace,
    request::{self, Environment},
    tools,
};
use crate::{
    engine::{
        Rejection, SupervisedId,
        cli::{accepted, forge::Confirmation},
        lock, serve, space_id,
    },
    history::Visibility,
};
use globe_core::{
    git::{
        Stop,
        issues::{Change, Fields, Issue, State, Target},
    },
    policy::{self, Capability},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{os::unix::net::UnixStream, path::PathBuf};
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Create {
    environment_id: Option<Environment>,
    project_id: Option<String>,
    client_request_id: Option<String>,
    scope: Option<String>,
    title: String,
    body: Option<String>,
    labels: Option<Vec<String>>,
    assignees: Option<Vec<String>>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Audience {
    Public,
    Internal,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Comment {
    environment_id: Option<Environment>,
    project_id: Option<String>,
    client_request_id: Option<String>,
    url: Option<String>,
    key: Option<String>,
    body: String,
    audience: Option<Audience>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetState {
    environment_id: Option<Environment>,
    project_id: Option<String>,
    client_request_id: Option<String>,
    url: Option<String>,
    key: Option<String>,
    state: State,
}

#[derive(Serialize)]
pub(in crate::engine::cli) enum Write {
    Create(Create),
    Comment(Comment),
    SetState(SetState),
}

#[derive(PartialEq, Eq)]
pub(super) struct Caller {
    project: PathBuf,
    workspace: Workspace,
    agent: u64,
    turn: usize,
}

pub(super) fn caller(parent: &ThreadHandle, key: &str) -> Result<Caller, String> {
    let caller = parent
        .read_open(|thread| -> Result<Caller, String> {
            let record = thread.record();
            let policy = policy::current();
            if !thread.permits_tools(key)
                || tools::is_plan(thread)
                || thread.agent_modes() != Some((record.permissions, record.interaction))
                || !thread.open()
                || thread.session_lost()
                || !record.session.turn_open()
                || record.board_agent().is_some()
                || space_id(&record.project) != parent.slot.space
            {
                return Err(STALE.into());
            }
            policy.require(Capability::Desktop)?;
            policy.check_mode(record.permissions)?;
            parent
                .engine
                .catalog()
                .check_policy(thread.active_choice())?;
            let lists = lock(&parent.engine.0.lists);
            if !lists
                .spaces
                .iter()
                .any(|space| space.root == record.project && parent.in_project(&lists, space))
            {
                return Err(STALE.into());
            }
            Ok(Caller {
                project: record.project.clone(),
                workspace: thread.workspace().ok_or(STALE)?,
                agent: thread.agent().ok_or(STALE)?,
                turn: record.turn_count(),
            })
        })
        .ok_or(STALE)??;
    if caller.project.canonicalize().as_ref().ok() != Some(&caller.project) {
        return Err(STALE.into());
    }
    Ok(caller)
}

impl Write {
    fn receipt(
        &self,
        parent: &ThreadHandle,
        target: &Target,
        turn: usize,
    ) -> Result<SupervisedId, String> {
        let (project, request) = match self {
            Self::Create(i) => (&i.project_id, &i.client_request_id),
            Self::Comment(i) => (&i.project_id, &i.client_request_id),
            Self::SetState(i) => (&i.project_id, &i.client_request_id),
        };
        request::authorize(project.as_deref(), &parent.slot.space)?;
        let bytes = serde_json::to_vec(&(target.host.domain(), &target.repository, self))
            .map_err(|_| STALE)?;
        let fingerprint: [u8; 32] = Sha256::digest(bytes).into();
        let key = match request {
            Some(id)
                if id.trim().is_empty() || id.len() > 256 || id.chars().any(char::is_control) =>
            {
                return Err("Use a client request ID between 1 and 256 bytes.".into());
            }
            Some(id) => json!([parent.id(), id]),
            None => json!([parent.id(), turn, fingerprint]),
        };
        Ok(SupervisedId {
            project: parent.slot.space.clone(),
            command: format!(
                "orbit.issue.{}",
                Uuid::new_v5(&Uuid::NAMESPACE_OID, key.to_string().as_bytes())
            ),
            fingerprint,
            launch: false,
            message: None,
            launched_by: None,
            images: Vec::new(),
        })
    }

    fn prepare(self, client: &Client, stop: &Stop) -> Result<(Option<Issue>, Change), String> {
        let target = client.target();
        let issue = |key: Option<String>, url: Option<String>| {
            let n = request::resolve(target, key.as_deref(), url.as_deref())?;
            client.issue(n, stop)
        };
        Ok(match self {
            Self::Create(input) => {
                if input
                    .scope
                    .is_some_and(|s| !s.eq_ignore_ascii_case(&target.repository))
                {
                    return Err("Choose this project's repository as the issue scope.".into());
                }
                (
                    None,
                    Change::Create(Fields {
                        title: input.title,
                        body: input.body.unwrap_or_default(),
                        labels: input.labels.unwrap_or_default(),
                        assignees: input.assignees.unwrap_or_default(),
                    }),
                )
            }
            Self::Comment(input) => {
                if matches!(input.audience, Some(Audience::Internal)) {
                    return Err(
                        "This repository cannot post internal notes. Never resend one as public."
                            .into(),
                    );
                }
                (
                    Some(issue(input.key, input.url)?),
                    Change::Comment(input.body),
                )
            }
            Self::SetState(input) => (
                Some(issue(input.key, input.url)?),
                Change::SetState(input.state),
            ),
        })
    }

    pub(in crate::engine::cli) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        peer: Option<&UnixStream>,
    ) -> Result<Reply, String> {
        let peer = peer.filter(|p| serve::there(p)).ok_or(STALE)?;
        let original = caller(parent, key)?;
        let check = || {
            if serve::there(peer) && caller(parent, key)? == original {
                Ok(())
            } else {
                Err(STALE.to_owned())
            }
        };
        #[cfg(not(test))]
        let client = Client::open(&original.workspace)?;
        #[cfg(test)]
        let client =
            Client::with_program(&original.workspace, original.project.join("fixture-gh"))?;
        let target = client.target();
        let receipt = self.receipt(parent, target, original.turn)?;
        let encoded = receipt.encode().map_err(|_| STALE)?;
        let perform = || -> Result<Value, String> {
            check()?;
            let creating = matches!(self, Self::Create(_));
            let identity = |number: u64| {
                let mut value = json!({
                    "projectId":parent.slot.space, "host":target.host.domain(), "tracker":target.host.tracker(),
                    "scope":target.repository, "key":number.to_string(), "url":target.url(number)
                });
                if creating {
                    value["displayKey"] = json!(format!("#{number}"));
                }
                value
            };
            if let Some(number) = parent.read(|thread| thread.issue_result(&receipt))? {
                return Ok(identity(number));
            }
            let stop = Stop::default();
            let (issue, change) = self.prepare(&client, &stop)?;
            if let (Some(issue), Change::SetState(state)) = (&issue, &change)
                && issue.state == *state
            {
                check()?;
                save(parent, &receipt, Some(issue.number))?;
                return Ok(identity(issue.number));
            }
            let review = client.review(issue.as_ref(), change, &stop)?;
            let request = confirmation(&original, target, issue.as_ref(), &review)?;
            check()?;
            let result = tools::confirm(parent, key, peer, request.clone())?;
            if !matches!(result, Reply::Tool(ref value) if request.accepts(value)) {
                return Err("The issue change was not approved.".into());
            }
            check()?;
            save(parent, &receipt, None)?;
            let number = review.publish_if(check)?;
            save(parent, &receipt, Some(number))?;
            Ok(identity(number))
        };
        let result = parent
            .engine
            .control_once(&encoded, false, || perform().map_err(Rejection::Failed));
        accepted(result)?;
        check()?;
        client.verify()?;
        parent
            .engine
            .control_result(&encoded)
            .map(Reply::Tool)
            .ok_or_else(|| STALE.into())
    }
}

fn save(parent: &ThreadHandle, id: &SupervisedId, number: Option<u64>) -> Result<(), String> {
    let (send, saved) = async_channel::bounded(1);
    {
        let mut inner = parent.lock();
        if inner.closed || inner.thread.record().visibility == Visibility::Archived {
            return Err(STALE.into());
        }
        let save = inner.thread.save_issue_write(id, number)?;
        parent.wait_for(crate::engine::Reply::Save(save, Some(send)));
    }
    saved
        .recv_blocking()
        .ok()
        .and_then(Result::ok)
        .ok_or_else(|| {
            "Globe could not save the issue receipt. Check the tracker before trying again.".into()
        })
}

fn confirmation(
    caller: &Caller,
    target: &Target,
    issue: Option<&Issue>,
    review: &globe_core::git::issues::Review,
) -> Result<Confirmation, String> {
    let mut destination = format!("{}/{}", target.host.domain(), target.repository);
    let mut details = String::new();
    if let Some(issue) = issue {
        destination.push_str(&format!(" #{}", issue.number));
        if issue.title.chars().any(char::is_control) {
            return Err("Open this issue on the tracker to review it.".into());
        }
        details = format!(
            "Issue  {}\nCurrent state  {}",
            issue.title,
            issue.state.name()
        );
    }
    let action = match review.change() {
        Change::Create(fields) => {
            details = format!(
                "Title  {}\nLabels  {}\nAssignees  {}\n\nDescription\n{}",
                fields.title,
                json!(fields.labels),
                json!(fields.assignees),
                fields.body
            );
            "Create issue"
        }
        Change::Comment(body) => {
            details.push_str(&format!("\n\nComment visible to issue readers\n{body}"));
            "Post comment"
        }
        Change::SetState(State::Closed) => "Close issue",
        Change::SetState(State::Open) => "Reopen issue",
        Change::Edit(_) | Change::Move(_) => {
            return Err("Issue editing is unavailable to agents.".into());
        }
    };
    if details.chars().any(|ch| {
        (ch.is_control() && !matches!(ch, '\n' | '\t'))
            || matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    }) {
        return Err("Use plain text so the entire change can be reviewed.".into());
    }
    Ok(Confirmation {
        project: caller.project.clone(),
        action: action.into(),
        destination,
        viewer: review.viewer().into(),
        head: None,
        details,
    })
}
