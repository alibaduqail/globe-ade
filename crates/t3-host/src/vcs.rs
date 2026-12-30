//! Local Git queries and explicit, reviewed writes to a published checkout.
mod index;
mod local;
mod review;
mod writes;
pub(crate) use writes::{Session, Write, write};
#[cfg(test)]
mod tests;

use crate::{Fault, Shared, files};
use globe_core::{
    git::{self, Stop, Workspace},
    workspace_files::open_physical_root,
};
use globe_engine::engine::{Engine, Space};
use serde::Deserialize;
use serde_json::Value;
use std::os::unix::fs::MetadataExt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Method {
    ListRefs,
    Status,
    Branch,
    SubscribeStatus,
    SubscribeBranch,
}

#[derive(Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Kind {
    #[default]
    All,
    Local,
    Remote,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
struct Options {
    cwd: String,
    orbit_repository_id: Option<String>,
    project_id: Option<String>,
    thread_id: Option<String>,
    query: Option<String>,
    cursor: usize,
    limit: Option<usize>,
    ref_kind: Kind,
    include_matching_remote_refs: bool,
    refresh: bool,
    local_only: bool,
    omit_result: bool,
    include_remote: Option<bool>,
    omit_working_tree_files: bool,
}

impl Options {
    fn parse(method: Method, payload: Value) -> Result<Self, Fault> {
        let fields = payload.as_object().ok_or(Fault::Invalid)?;
        for (name, value) in fields {
            if value.is_null()
                || !(name == "cwd"
                    || matches!(
                        name.as_str(),
                        "orbitRepositoryId" | "projectId" | "threadId"
                    )
                    || match method {
                        Method::ListRefs => matches!(
                            name.as_str(),
                            "query"
                                | "cursor"
                                | "limit"
                                | "refKind"
                                | "includeMatchingRemoteRefs"
                                | "refresh"
                        ),
                        Method::Status => matches!(name.as_str(), "localOnly" | "omitResult"),
                        Method::SubscribeStatus => {
                            matches!(name.as_str(), "includeRemote" | "omitWorkingTreeFiles")
                        }
                        Method::Branch | Method::SubscribeBranch => false,
                    })
            {
                return Err(Fault::Invalid);
            }
        }
        let options: Self = serde_json::from_value(payload).map_err(|_| Fault::Invalid)?;
        if options.cwd.trim().is_empty()
            || options.cwd.len() > 16 * 1024
            || (options.orbit_repository_id.is_none()
                && (options.project_id.is_some() || options.thread_id.is_some()))
            || options.limit.is_some_and(|n| !(1..=200).contains(&n))
            || options.query.as_ref().is_some_and(|s| {
                s.is_empty() || s.encode_utf16().count() > 4096 || s.chars().any(char::is_control)
            })
        {
            return Err(Fault::Invalid);
        }
        Ok(options)
    }
}

pub(crate) async fn query(shared: &Shared, method: Method, payload: Value) -> Result<Value, Fault> {
    if !(shared.access.git_write || shared.access.read_files()) {
        return Err(Fault::Denied);
    }
    let space = shared.space().ok_or(Fault::Denied)?;
    let options = Options::parse(method, payload)?;
    let engine = shared.engine.clone();
    let session = (shared.access.git_write && method == Method::Status && !options.omit_result)
        .then(|| shared.git.clone());
    shared
        .reads
        .perform(move |stop| read(&engine, &space, method, options, session, stop))
        .await
}

fn read(
    engine: &Engine,
    space: &Space,
    method: Method,
    options: Options,
    session: Option<Session>,
    stop: &Stop,
) -> Result<Value, Fault> {
    let target = writes::Target {
        cwd: options.cwd.clone(),
        project_id: options.project_id.clone(),
        thread_id: options.thread_id.clone(),
        repository_id: options.orbit_repository_id.clone(),
    };
    let selected = || review::select(engine, space, &target, stop);
    let (workspace, writable) = selected()?;
    let folder = workspace.check().map_err(|_| Fault::Stale)?.into_path();
    if !folder.is_absolute() || folder.iter().any(|s| s.eq_ignore_ascii_case(".git")) {
        return Err(Fault::Denied);
    }
    if let Workspace::Worktree(target) = &workspace
        && target
            .root
            .canonicalize()
            .map_err(|_| Fault::Stale)?
            .join(&target.tree.subdir)
            != folder
    {
        return Err(Fault::Stale);
    }
    let open = || open_physical_root(&folder).map_err(|_| Fault::Stale);
    let directory = open()?;
    let before = directory.metadata().map_err(|_| Fault::Stale)?;
    let identify = || git::checkout_identity(&folder).map_err(|_| Fault::Unavailable);
    let checkout = identify()?;
    let mut result = local::snapshot(&folder, checkout.is_some(), method, &options, stop)?;
    let mut reviewed = None;
    if target.repository_id.is_some()
        && matches!(method, Method::Status | Method::ListRefs)
        && !options.omit_result
    {
        result["orbitRepositoryId"] = serde_json::json!(target.repository_id);
        result["orbitReadOnly"] = Value::Bool(!writable || session.is_none());
    }
    if writable && session.is_some() && checkout.is_some() {
        let review = review::Checkout::open(engine, space, &target, stop).and_then(|repo| {
            let review = repo.review(stop)?;
            repo.verify(engine, space, &target, stop)?;
            Ok(review)
        });
        match review {
            Ok(review) => {
                review.include_index(&mut result)?;
                reviewed = Some(review.revision);
            }
            Err(Fault::Unsupported | Fault::Busy | Fault::Denied) => {
                result["orbitReadOnly"] = Value::Bool(true);
            }
            Err(error) => return Err(error),
        }
    }
    let after = open()?.metadata().map_err(|_| Fault::Stale)?;
    if (before.dev(), before.ino()) != (after.dev(), after.ino())
        || selected()? != (workspace, writable)
        || identify()? != checkout
    {
        return Err(Fault::Stale);
    }
    if let (Some(session), Some(revision)) = (session, reviewed) {
        session.remember(&target, &revision, false);
    }
    Ok(result)
}
