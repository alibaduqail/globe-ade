use super::{
    Fault, Shared, index,
    review::{self, Checkout},
};
use globe_core::git::Stop;
use globe_engine::engine::{Engine, Space};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeSet, VecDeque},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Write {
    Preview,
    Stage,
    Unstage,
    CommitStaged,
    Commit,
}

#[derive(Default, Clone)]
pub(crate) struct Session {
    seen: Arc<Mutex<VecDeque<Seen>>>,
    receipts: Arc<Mutex<VecDeque<Receipt>>>,
}

struct Seen {
    target: Target,
    revision: String,
    preview: bool,
    at: Instant,
}

struct Receipt {
    id: String,
    digest: [u8; 32],
    result: Result<Vec<Value>, Fault>,
}

impl Session {
    pub(crate) fn fork(&self) -> Self {
        Self {
            receipts: self.receipts.clone(),
            ..Default::default()
        }
    }

    pub(super) fn remember(&self, target: &Target, revision: &str, preview: bool) {
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        seen.retain(|item| !item.target.same_checkout(target));
        seen.push_front(Seen {
            target: target.clone(),
            revision: revision.to_owned(),
            preview,
            at: Instant::now(),
        });
        seen.truncate(8);
    }

    fn reviewed(&self, target: &Target, revision: &str, kind: Write) -> bool {
        let seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        seen.iter().any(|item| {
            item.target.same_checkout(target)
                && item.revision == revision
                && (kind != Write::CommitStaged || item.preview)
                && item.at.elapsed() < Duration::from_secs(300)
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Target {
    pub cwd: String,
    pub project_id: Option<String>,
    pub thread_id: Option<String>,
    pub repository_id: Option<String>,
}

impl Target {
    fn same_checkout(&self, other: &Self) -> bool {
        if self.repository_id.is_some() || other.repository_id.is_some() {
            self == other
        } else {
            self.cwd == other.cwd
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    cwd: String,
    project_id: Option<String>,
    thread_id: Option<String>,
    orbit_repository_id: Option<String>,
    action_id: Option<String>,
    expected_branch: Option<String>,
    revision: Option<String>,
    file_paths: Option<Vec<String>>,
    action: Option<String>,
    commit_message: Option<String>,
    feature_branch: Option<bool>,
}

struct Mutation {
    kind: Write,
    id: String,
    digest: [u8; 32],
    branch: String,
    revision: Option<String>,
    paths: Option<Vec<String>>,
    message: Option<String>,
}

fn valid(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 1024 && !value.chars().any(char::is_control)
}

fn parse(kind: Write, payload: Value) -> Result<(Target, Option<Mutation>), Fault> {
    if payload
        .as_object()
        .is_none_or(|fields| fields.values().any(Value::is_null))
    {
        return Err(Fault::Invalid);
    }
    let mut digest = Sha256::new();
    digest.update([kind as u8]);
    digest.update(serde_json::to_vec(&payload).map_err(|_| Fault::Invalid)?);
    let input: Request = serde_json::from_value(payload).map_err(|_| Fault::Invalid)?;
    if input.cwd.len() > 16384
        || !input.cwd.starts_with('/')
        || input.cwd.chars().any(char::is_control)
        || input
            .project_id
            .iter()
            .chain(&input.thread_id)
            .any(|id| !valid(id))
    {
        return Err(Fault::Invalid);
    }
    let target = Target {
        cwd: input.cwd,
        project_id: input.project_id,
        thread_id: input.thread_id,
        repository_id: input.orbit_repository_id,
    };
    if kind == Write::Preview {
        if input.action_id.is_some()
            || input.expected_branch.is_some()
            || input.revision.is_some()
            || input.file_paths.is_some()
            || input.action.is_some()
            || input.commit_message.is_some()
            || input.feature_branch.is_some()
        {
            return Err(Fault::Invalid);
        }
        return Ok((target, None));
    }
    let id = input
        .action_id
        .filter(|id| valid(id))
        .ok_or(Fault::Invalid)?;
    let branch = input
        .expected_branch
        .filter(|b| valid(b))
        .ok_or(Fault::Invalid)?;
    if input.revision.as_ref().is_some_and(|r| !valid(r)) {
        return Err(Fault::Invalid);
    }
    if kind == Write::Commit {
        if input.action.as_deref() != Some("commit") || input.feature_branch == Some(true) {
            return Err(Fault::Unsupported);
        }
    } else if input.action.is_some() || input.feature_branch.is_some() || input.revision.is_none() {
        return Err(Fault::Invalid);
    }
    if let Some(paths) = &input.file_paths {
        let mut unique = BTreeSet::new();
        if kind == Write::CommitStaged
            || !(1..=512).contains(&paths.len())
            || paths.iter().map(|p| p.len() + 1).sum::<usize>() > 96 << 10
            || paths
                .iter()
                .any(|p| !review::relative(p) || !unique.insert(p))
        {
            return Err(Fault::Invalid);
        }
    } else if matches!(kind, Write::Stage | Write::Unstage) {
        return Err(Fault::Invalid);
    }
    let message = if matches!(kind, Write::Commit | Write::CommitStaged) {
        let message = input.commit_message.ok_or(Fault::Unsupported)?;
        let message = message.trim();
        if message.is_empty()
            || message.encode_utf16().count() > 10_000
            || message
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
        {
            return Err(Fault::Invalid);
        }
        Some(message.to_owned())
    } else if input.commit_message.is_some() {
        return Err(Fault::Invalid);
    } else {
        None
    };
    Ok((
        target,
        Some(Mutation {
            kind,
            id,
            digest: digest.finalize().into(),
            branch,
            revision: input.revision,
            paths: input.file_paths,
            message,
        }),
    ))
}

pub(crate) async fn write(
    shared: &Shared,
    kind: Write,
    payload: Value,
) -> Result<Vec<Value>, Fault> {
    if !shared.access.git_write {
        return Err(Fault::Denied);
    }
    let space = shared.space().ok_or(Fault::Denied)?;
    let engine = shared.engine.clone();
    let session = shared.git.clone();
    let include_working = shared.access.read_files() && !shared.guest;
    let (target, mutation) = parse(kind, payload)?;
    shared
        .reads
        .perform(move |stop| {
            let checkout = Checkout::open(&engine, &space, &target, stop)?;
            let Some(mutation) = mutation else {
                let review = checkout.review(stop)?;
                let mut preview = review.preview(&checkout, stop, include_working)?;
                checkout.verify(&engine, &space, &target, stop)?;
                if let Some(id) = &target.repository_id {
                    preview["orbitRepositoryId"] = json!(id);
                }
                session.remember(&target, &review.revision, true);
                return Ok(vec![preview]);
            };
            let mut receipts = session.receipts.try_lock().map_err(|_| Fault::Busy)?;
            if let Some(previous) = receipts.iter().find(|r| r.id == mutation.id) {
                if previous.digest != mutation.digest {
                    return Err(Fault::Invalid);
                }
                return previous.result.clone();
            }
            let job = Job {
                checkout: &checkout,
                session: &session,
                target: &target,
                engine: &engine,
                space: &space,
                stop,
            };
            let result = job.apply(&mutation);
            if result.is_ok() || result == Err(Fault::Unknown) {
                receipts.push_front(Receipt {
                    id: mutation.id,
                    digest: mutation.digest,
                    result: result.clone(),
                });
                receipts.truncate(256);
            }
            result
        })
        .await
}

struct Job<'a> {
    checkout: &'a Checkout,
    session: &'a Session,
    target: &'a Target,
    engine: &'a Engine,
    space: &'a Space,
    stop: &'a Stop,
}

impl Job<'_> {
    fn apply(&self, request: &Mutation) -> Result<Vec<Value>, Fault> {
        let checkout = self.checkout;
        checkout.admin.try_lock().map_err(|_| Fault::Busy)?;
        let review = checkout.review(self.stop)?;
        if request.branch != review.branch
            || request
                .revision
                .as_ref()
                .is_some_and(|r| *r != review.revision)
            || !self
                .session
                .reviewed(self.target, &review.revision, request.kind)
        {
            return Err(Fault::Stale);
        }
        let verify = || {
            checkout.verify(self.engine, self.space, self.target, self.stop)?;
            if checkout.review(self.stop)?.revision != review.revision {
                return Err(Fault::Stale);
            }
            checkout.verify(self.engine, self.space, self.target, self.stop)
        };
        match request.kind {
            Write::Stage | Write::Unstage => {
                let paths = request.paths.as_ref().ok_or(Fault::Invalid)?;
                let stage = request.kind == Write::Stage;
                index::change(checkout, &review, paths, stage, self.stop, verify)?;
                Ok(vec![json!({"applied":true})])
            }
            Write::Commit | Write::CommitStaged => {
                let message = request.message.as_deref().ok_or(Fault::Invalid)?;
                let all;
                let paths = if request.kind == Write::CommitStaged {
                    None
                } else if let Some(paths) = &request.paths {
                    Some(paths.as_slice())
                } else {
                    all = review.entries.keys().cloned().collect::<Vec<_>>();
                    Some(all.as_slice())
                };
                let sha = index::commit(checkout, &review, paths, message, self.stop, verify)?;
                let subject = message.lines().next().ok_or(Fault::Invalid)?.trim();
                let commit = match sha {
                    Some(sha) => json!({"status":"created","commitSha":sha,"subject":subject}),
                    None => json!({"status":"skipped_no_changes"}),
                };
                if request.kind == Write::CommitStaged {
                    return Ok(vec![commit]);
                }
                let skipped = json!({"status":"skipped_not_requested"});
                let title = if commit["status"] == "created" {
                    "Committed changes"
                } else {
                    "No changes to commit"
                };
                let result = json!({"action":"commit","branch":skipped,"push":skipped,"pr":skipped,"commit":commit,
                    "toast":{"title":title,"description":subject,"cta":{"kind":"none"}}});
                Ok(vec![
                    json!({"actionId":request.id,"action":"commit","cwd":self.target.cwd,"kind":"action_started","phases":["commit"]}),
                    json!({"actionId":request.id,"action":"commit","cwd":self.target.cwd,"kind":"action_finished","result":result}),
                ])
            }
            Write::Preview => Err(Fault::Invalid),
        }
    }
}
