//! Project deletion is requested by a different, live project. The desktop
//! commits the exact review through the host's ordered profile saves.
use super::{
    DesktopAction, Reply, ThreadHandle, desktop, devices::Owner, independent, lock, project_create,
    projects,
};
use crate::engine::{Engine, Space, serve, space_id};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    io,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const INACTIVE: &str =
    "Project deletion requires a live, full-access local chat outside plan mode.";
const CHANGED: &str = "The project changed during review. Review it again in Globe.";
const UNAVAILABLE: &str = "Choose another open local project by its project ID.";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectDelete {
    #[serde(
        default,
        deserialize_with = "project_create::local",
        skip_serializing_if = "Option::is_none"
    )]
    environment_id: Option<projects::Environment>,
    project_id: String,
    #[serde(default)]
    force: bool,
}

const REVIEW_TIME: Duration = Duration::from_secs(300);

pub(in crate::engine) struct Pending {
    review: Deletion,
    peer: UnixStream,
    session: Session,
    started: Instant,
}

enum Session {
    Agent(String),
    #[cfg(any(test, feature = "test-support"))]
    Fixture,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deletion {
    id: uuid::Uuid,
    owner: Owner,
    source: PathBuf,
    target: project_create::Folder,
    caller: project_create::Folder,
    pub caller_name: String,
    pub root: PathBuf,
    pub title: String,
    pub count: usize,
    pub(in crate::engine) revision: [u8; 32],
}

impl Deletion {
    pub fn caller_root(&self) -> &Path {
        &self.source
    }

    pub fn current(&self, handle: &ThreadHandle) -> bool {
        project_create::caller(handle).as_ref() == Ok(&self.owner)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_peer(&self, host: &Engine) -> io::Result<UnixStream> {
        let (client, peer) = UnixStream::pair()?;
        *lock(&host.0.profile_saves.deletion) = Some(Pending {
            review: self.clone(),
            peer,
            session: Session::Fixture,
            started: Instant::now(),
        });
        Ok(client)
    }

    pub(in crate::engine) fn commit_if_current<T>(
        &self,
        engine: &Engine,
        commit: impl FnOnce() -> io::Result<T>,
    ) -> io::Result<T> {
        let inactive = || io::Error::other(INACTIVE);
        let guard = lock(&engine.0.profile_saves.deletion);
        let pending = guard
            .as_ref()
            .filter(|p| p.review == *self)
            .ok_or_else(inactive)?;
        let caller = engine.thread(&self.owner.thread).ok_or_else(inactive)?;
        caller
            .read_open(|thread| {
                let current = match &pending.session {
                    Session::Agent(key) => thread.permits_tools(key),
                    #[cfg(any(test, feature = "test-support"))]
                    Session::Fixture => true,
                };
                if !current
                    || pending.started.elapsed() >= REVIEW_TIME
                    || !serve::there(&pending.peer)
                    || project_create::owner(&caller, thread).as_ref() != Ok(&self.owner)
                    || !engine.service_ready(&self.owner.project)
                    || self.source == self.root
                {
                    return Err(inactive());
                }
                self.target.recheck(&self.root).map_err(io::Error::other)?;
                self.caller
                    .recheck(&self.source)
                    .map_err(io::Error::other)?;
                commit()
            })
            .ok_or_else(inactive)?
    }

    pub(in crate::engine) fn candidate(
        &self,
        current: &[Space],
        after: &[Space],
        bytes: &[u8],
    ) -> io::Result<()> {
        #[derive(Deserialize)]
        struct Profile {
            projects: Vec<Root>,
            #[serde(default)]
            removed: Vec<Root>,
        }
        #[derive(Deserialize)]
        struct Root {
            root: PathBuf,
        }
        let saved: Profile = serde_json::from_slice(bytes)?;
        let roots = |p: &Space| p.root.clone();
        if !current
            .iter()
            .any(|s| s.root == self.root && s.name == self.title)
            || !current.iter().any(|s| {
                s.root == self.source && s.id() == self.owner.project && s.name == self.caller_name
            })
            || !current
                .iter()
                .filter(|s| s.root != self.root)
                .map(roots)
                .eq(after.iter().map(roots))
            || !saved
                .projects
                .iter()
                .take(after.len())
                .map(|p| &p.root)
                .eq(after.iter().map(|p| &p.root))
            || saved
                .projects
                .iter()
                .chain(&saved.removed)
                .any(|p| p.root == self.root)
        {
            return Err(io::Error::other(CHANGED));
        }
        Ok(())
    }

    fn confirmed(&self, reply: Reply, engine: &Engine) -> Result<Reply, String> {
        let receipt = serde_json::to_value(self).map_err(|e| e.to_string())?;
        if !matches!(reply, Reply::Tool(value) if value == receipt)
            || engine.spaces().iter().any(|s| s.root == self.root)
        {
            return Err("Globe could not confirm deletion. Check the project list.".into());
        }
        Ok(Reply::Tool(
            json!({"projectId":space_id(&self.root),"deleted":true,"threadsRemoved":self.count,"filesPreserved":true}),
        ))
    }
}

impl ProjectDelete {
    pub fn prepare(self, parent: &ThreadHandle) -> Result<Deletion, String> {
        let owner = project_create::caller(parent).map_err(|_| INACTIVE)?;
        let engine = &parent.engine;
        let spaces = engine.spaces();
        let source = spaces
            .iter()
            .find(|s| s.id() == owner.project)
            .ok_or(INACTIVE)?;
        let target = spaces
            .iter()
            .find(|s| s.id() == self.project_id && s.id() != owner.project)
            .ok_or(UNAVAILABLE)?;
        let (count, revision) = engine.review_deletion(target)?;
        if count > 0 && !self.force {
            return Err("A nonempty project requires force: true and desktop confirmation. Archived threads count too.".into());
        }
        Ok(Deletion {
            id: uuid::Uuid::new_v4(),
            owner,
            source: source.root.clone(),
            target: project_create::Folder::resolve(&target.root)?,
            caller: project_create::Folder::resolve(&source.root)?,
            caller_name: source.name.clone(),
            root: target.root.clone(),
            title: target.name.clone(),
            count,
            revision,
        })
    }

    pub(super) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        peer: Option<&UnixStream>,
    ) -> Result<Reply, String> {
        independent::actor(parent, key)?;
        let peer = peer.filter(|p| serve::there(p)).ok_or(INACTIVE)?;
        if !parent.engine.service_ready(&parent.slot.space) {
            return Err(INACTIVE.into());
        }
        let review = self.prepare(parent)?;
        let slot = &parent.engine.0.profile_saves.deletion;
        {
            let mut pending = lock(slot);
            if pending.is_some() {
                return Err("Finish the pending project deletion review first.".into());
            }
            *pending = Some(Pending {
                review: review.clone(),
                peer: peer.try_clone().map_err(|_| INACTIVE)?,
                session: Session::Agent(key.into()),
                started: Instant::now(),
            });
        }
        let reply = desktop::private(
            parent,
            key,
            Some(peer),
            DesktopAction::ProjectDelete(Box::new(review.clone())),
            REVIEW_TIME,
        );
        lock(slot).take();
        review.confirmed(reply?, &parent.engine)
    }
}

#[cfg(test)]
mod tests;
