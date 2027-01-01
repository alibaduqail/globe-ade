//! Take an idle conversation and its checkout to another computer in one
//! private file. The user reviews it on both sides and carries it there. Nothing
//! here uses the network, and the original stays as it is.

use super::{BUSY, Engine, MISSING, ProjectRef, Space};
use crate::{
    engine::{Rejection, ThreadHandle},
    mcp_gateway::PeerId,
    thread::Thread,
};
use globe_core::{
    git::{
        Workspace,
        move_checkout::{self, Destination, Manifest, Payload},
    },
    portable::{ThreadCopy, shareable_text},
    runtime::repositories,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::ErrorKind,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[cfg(test)]
mod tests;

const FORMAT: u32 = 1;
/// The largest file that is written or read.
pub const LIMIT: usize = 6 << 20;
const INVALID: &str = "This is not a complete move file from a compatible build of Globe ADE.";
const CHANGED: &str = "The conversation or its checkout changed after your review. Review it again. Nothing was written.";
const IDLE: &str = "Choose an idle conversation that owns its checkout. Finish its work, queue, goal and questions first. Side chats, delegated threads and multi-repository threads cannot move.";
const STORE: &str = "Cannot use Globe's managed worktree folder.";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Action {
    Review {
        thread: String,
        /// Nothing takes every changed file. An empty list takes only the commits.
        files: Option<Vec<String>>,
    },
    Export(Box<Review>),
    Inspect {
        project: ProjectRef,
        package: Box<Package>,
    },
    Import {
        approved: Box<Arrival>,
        package: Box<Package>,
    },
}

/// What the sender agrees to. Exporting compares all of it again.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Review {
    pub source: String,
    pub thread: String,
    pub title: String,
    pub project: PathBuf,
    pub checkout: PathBuf,
    /// Whether an unsent message stays behind.
    pub draft: bool,
    pub copy: ThreadCopy,
    pub manifest: Manifest,
}

/// The whole file.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Package {
    format: u32,
    pub source: String,
    pub thread: String,
    pub title: String,
    pub copy: ThreadCopy,
    pub payload: Payload,
}

/// What the recipient agrees to.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Arrival {
    pub project: String,
    pub name: String,
    pub root: PathBuf,
    /// The reviewed file, and the repository it was checked against.
    pub fingerprint: String,
    destination: Destination,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Imported {
    pub thread_id: String,
    pub checkout: PathBuf,
    pub created: bool,
}

impl Package {
    /// Both computers show it, so that people can compare them.
    pub fn fingerprint(&self) -> Result<String, String> {
        let bytes = serde_json::to_vec(self).map_err(|_| INVALID)?;
        if bytes.len() > LIMIT {
            return Err(
                "This move exceeds 6 MiB. Choose fewer files or push commits first.".into(),
            );
        }
        Ok(Sha256::digest(&bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect())
    }

    /// A file can come from anywhere. Git checks the payload itself.
    pub fn validate(&self, project: &str) -> Result<(), String> {
        let canonical = Uuid::try_parse(&self.thread)
            .is_ok_and(|id| !id.is_nil() && id.to_string() == self.thread);
        if self.format != FORMAT
            || !canonical
            || PeerId::try_from(self.source.clone()).is_err()
            || !title(&self.title)
            || self.copy.copy_id(project).is_none()
        {
            return Err(INVALID.into());
        }
        Ok(())
    }

    /// The same file always becomes the same conversation.
    fn origin(&self, project: &str) -> Result<String, String> {
        let copy = self.copy.copy_id(project).ok_or(INVALID)?;
        let manifest = &self.payload.manifest.id;
        Ok(json!([self.source, self.thread, self.title, copy, manifest]).to_string())
    }
}

fn title(text: &str) -> bool {
    text.trim() == text
        && text.chars().count() <= 120
        && !text.chars().any(char::is_control)
        && shareable_text(text)
}

/// The folder for managed checkouts. Neither it nor the project may contain the other.
fn profile(engine: &Engine, project: &Path) -> Result<PathBuf, String> {
    // A window's replica cannot load the source or authorize a checkout.
    // Only its owning host can service a move command.
    if engine.0.linked.is_some() {
        return Err("Move conversations through the local host that owns the project.".into());
    }
    let archive = engine.archive().ok_or(STORE)?;
    let root = archive.writable_root().ok_or(STORE)?;
    let root = root.canonicalize().map_err(|_| STORE)?;
    if project.canonicalize().ok().as_deref() != Some(project) {
        return Err("The project folder is missing or has moved.".into());
    }
    if root.starts_with(project)
        || project.starts_with(&root)
        || !repositories::single_repository(&root, project)
    {
        return Err("Choose a project with one Git repository outside Globe's profile.".into());
    }
    Ok(root)
}

fn environment(root: &Path, project: &str) -> Result<String, String> {
    crate::identity::project(root, project)
        .map(|id| format!("orbit-{id}"))
        .map_err(|_| "Could not identify this project for a move.".into())
}

struct Source {
    handle: ThreadHandle,
    environment: String,
}

#[derive(PartialEq)]
struct Conversation {
    title: String,
    project: PathBuf,
    draft: bool,
    copy: ThreadCopy,
    workspace: Workspace,
}

impl Source {
    fn open(engine: &Engine, thread: &str) -> Result<(Self, Conversation), String> {
        let handle = engine.thread(thread).ok_or(MISSING)?;
        let space = engine
            .spaces()
            .into_iter()
            .find(|space| space.id() == handle.slot.space)
            .ok_or(MISSING)?;
        let root = profile(engine, &space.root)?;
        let environment = environment(&root, &space.id())?;
        let _ = handle.opened().recv_blocking();
        let source = Self {
            handle,
            environment,
        };
        let now = source.conversation(engine)?;
        Ok((source, now))
    }

    fn conversation(&self, engine: &Engine) -> Result<Conversation, String> {
        let now = self
            .handle
            .read_open(|thread| {
                let copy = thread.portable_copy()?;
                if !thread.can_move() {
                    return Err(IDLE.to_owned());
                }
                let record = thread.record();
                let name = record.title.trim();
                Ok(Conversation {
                    title: if title(name) {
                        name
                    } else {
                        "Copied conversation"
                    }
                    .to_owned(),
                    project: record.project.clone(),
                    draft: record.has_draft(),
                    copy,
                    workspace: thread.workspace().ok_or(IDLE)?,
                })
            })
            .ok_or(MISSING)??;
        // Another conversation can share the folder, such as a delegate or a side chat.
        let folder = now.workspace.path();
        let shares = |other: &Thread| {
            let there = other.working_directory();
            other.at_work() && (there.starts_with(&folder) || folder.starts_with(&there))
        };
        let busy = engine
            .slots()
            .into_iter()
            .filter(|slot| slot.id != self.handle.id())
            .any(|slot| engine.handle(slot).read(shares));
        if busy {
            return Err("Another conversation is working in this checkout. Wait for it or stop it, then review again.".into());
        }
        Ok(now)
    }

    fn review(&self, now: Conversation, manifest: Manifest) -> Review {
        Review {
            source: self.environment.clone(),
            thread: self.handle.id().to_owned(),
            title: now.title,
            project: now.project,
            checkout: now.workspace.path(),
            draft: now.draft,
            copy: now.copy,
            manifest,
        }
    }
}

fn review(engine: &Engine, thread: &str, files: Option<&[String]>) -> Result<Review, String> {
    let (source, before) = Source::open(engine, thread)?;
    let manifest = move_checkout::review(&before.workspace, files)?;
    let now = source.conversation(engine)?;
    if now != before {
        return Err(CHANGED.into());
    }
    Ok(source.review(now, manifest))
}

fn export(engine: &Engine, reviewed: Review) -> Result<Package, String> {
    let (source, before) = Source::open(engine, &reviewed.thread)?;
    let workspace = before.workspace.clone();
    if source.review(before, reviewed.manifest.clone()) != reviewed {
        return Err(CHANGED.into());
    }
    let payload = move_checkout::export(&workspace, &reviewed.manifest)?;
    // A turn can start while Git reads the files.
    let now = source.conversation(engine)?;
    if now.workspace != workspace
        || source.review(now, reviewed.manifest.clone()) != reviewed
        || payload.manifest != reviewed.manifest
    {
        return Err(CHANGED.into());
    }
    let package = Package {
        format: FORMAT,
        source: reviewed.source,
        thread: reviewed.thread,
        title: reviewed.title,
        copy: reviewed.copy,
        payload,
    };
    package.fingerprint()?;
    Ok(package)
}

fn inspect(engine: &Engine, space: &Space, package: &Package) -> Result<Arrival, String> {
    let project = space.id();
    package.validate(&project)?;
    let fingerprint = package.fingerprint()?;
    if !engine.accepts_copy(space) {
        return Err(
            "Globe's policy or this project's model does not allow importing a conversation here."
                .into(),
        );
    }
    let root = profile(engine, &space.root)?;
    if environment(&root, &project)? == package.source {
        return Err(
            "This file came from this project on this computer. Import it on the other one.".into(),
        );
    }
    Ok(Arrival {
        destination: move_checkout::destination(&space.root, &package.payload.manifest)?,
        project,
        name: space.name.clone(),
        root: space.root.clone(),
        fingerprint,
    })
}

fn checkouts(profile: &Path) -> Result<PathBuf, String> {
    let folder = profile.join("worktrees");
    match fs::DirBuilder::new().mode(0o700).create(&folder) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
        Err(_) => return Err(STORE.into()),
    }
    if folder.canonicalize().ok().as_ref() != Some(&folder) {
        return Err(STORE.into());
    }
    Ok(folder)
}

fn import(
    engine: &Engine,
    space: &Space,
    approved: &Arrival,
    package: Package,
) -> Result<Imported, String> {
    let project = space.id();
    package.validate(&project)?;
    let root = profile(engine, &space.root)?;
    if approved.root != space.root
        || approved.fingerprint != package.fingerprint()?
        || environment(&root, &project)? == package.source
    {
        return Err(
            "The file or the project changed after your review. Nothing was imported.".into(),
        );
    }
    let origin = package.origin(&project)?;
    let folder = checkouts(&root)?;
    let Package {
        title,
        copy,
        payload,
        ..
    } = package;
    let result = engine.import_move(space, copy, &title, &origin, |id| {
        let place = folder.join(id);
        let target = move_checkout::import(&space.root, &place, &approved.destination, &payload)?;
        if target.project != space.root || target.root != place {
            return Err(
                "Git prepared a different checkout. The conversation was not imported.".into(),
            );
        }
        Ok(target)
    });
    let (thread_id, created) = match result {
        Ok(done) => done,
        Err(Rejection::NotFound | Rejection::SettingsChanged) => {
            return Err("Globe did not import this conversation. It may have been imported and deleted here before, or the project or its policy changed.".into());
        }
        Err(Rejection::CouldNotSave) => {
            return Err("Globe could not save the conversation. Import the same file again to continue with its checkout.".into());
        }
        Err(Rejection::Failed(why)) => return Err(why),
        Err(Rejection::Invalid(why)) => return Err(why.into()),
        Err(_) => return Err(BUSY.into()),
    };
    Ok(Imported {
        checkout: folder.join(&thread_id),
        thread_id,
        created,
    })
}

impl Action {
    pub(super) fn run(self, engine: &Engine) -> Result<Value, String> {
        let spaces = engine.spaces();
        let answer = match self {
            Self::Review { thread, files } => json!(review(engine, &thread, files.as_deref())?),
            Self::Export(reviewed) => json!(export(engine, *reviewed)?),
            Self::Inspect { project, package } => {
                json!(inspect(engine, project.resolve(&spaces)?, &package)?)
            }
            Self::Import { approved, package } => {
                let project = ProjectRef::Id(approved.project.clone());
                let space = project.resolve(&spaces)?;
                json!(import(engine, space, &approved, *package)?)
            }
        };
        Ok(answer)
    }
}
