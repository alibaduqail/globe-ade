//! A local script reads saved history or asks the host that owns the threads.
//! Commands never register a window, change its spaces or answer approvals.

pub mod browser;
#[cfg(test)]
#[path = "../../tests/common/mod.rs"]
mod common;
pub mod forge;
pub mod issues;
mod links;
pub mod moves;
mod output;
pub mod renders;
pub mod schedules;
pub mod secrets;
#[cfg(test)]
mod start_tests;
mod tools;
pub mod widgets;
pub mod workflows;
pub(in crate::engine) use tools::Tools;
pub use tools::environment::balance;
pub use tools::worktree_handoff::{BackgroundSetup, SetupReview};
pub use tools::{
    DelegationRequest, DesktopAction, Isolation, Mode, Target, Tool, devices, environment,
    mcp_servers, project_create, project_delete, project_update, theme,
};
mod transport;
mod wait;

use super::{
    Accepted, Engine, Pending, Rejection, Settings, Space, SupervisedId, ThreadHandle, lock,
};
use crate::{
    accounts::Provider,
    archive::Worker,
    history::{Delivered, Visibility, WorkspaceChoice},
    models::Model,
    thread::Thread,
};
use async_io::{Timer, block_on};
use futures_lite::future::FutureExt;
use globe_core::{
    policy::{self, Capability},
    runtime::{InteractionMode, Permissions},
};
pub use output::{Change, Detail, Message, Project, Reply, ThreadInfo};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
pub use wait::{RunResult, RunStatus};

// Protocol 2 rejects caller-supplied IDs in the orbit.launch namespace.
const LOCAL_START: &str = "orbit.launch.cli.";
const UNKNOWN: &str = "Globe lost the result. Check the thread before trying again.";
const MISSING: &str = "No such thread in an active native project.";
const BUSY: &str = "The thread or host is busy. Check its state in Globe ADE.";

#[derive(Serialize, Deserialize)]
pub enum ProjectRef {
    Id(String),
    Path(PathBuf),
}

impl ProjectRef {
    fn resolve<'a>(&self, spaces: &'a [Space]) -> Result<&'a Space, String> {
        let found = match self {
            Self::Id(id) => spaces.iter().find(|s| s.id() == *id),
            Self::Path(path) => spaces
                .iter()
                .filter(|s| path.starts_with(&s.root))
                .max_by_key(|s| s.root.components().count()),
        };
        found.ok_or_else(|| "Open this project in Globe ADE first. See globe project list.".into())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum LaunchWorkspace {
    Local,
    Worktree { base: String },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Command {
    Projects,
    Links {
        thread: String,
        edit: Option<Box<crate::links::Edit>>,
    },
    Renders {
        thread: String,
        action: renders::Action,
    },
    Schedules(Box<schedules::Action>),
    Workflows(Box<workflows::Action>),
    Move(Box<moves::Action>),
    Agent {
        thread: String,
        key: String,
        tool: Box<Tool>,
    },
    Delegate {
        parent: String,
        request: Box<DelegationRequest>,
    },
    Threads {
        project: Option<ProjectRef>,
        all: bool,
    },
    Show {
        thread: String,
        messages: usize,
    },
    Start {
        project: ProjectRef,
        workspace: LaunchWorkspace,
        interaction: InteractionMode,
        model: Model,
        title: Option<String>,
        prompt: String,
        #[serde(default)]
        share_history: bool,
        wait: bool,
    },
    Send {
        thread: String,
        prompt: String,
        wait: bool,
    },
    Interrupt {
        thread: String,
    },
    Settle {
        thread: String,
        settled: bool,
    },
}

impl Command {
    /// Only the owner of the host lock may make changes. A read-only archive
    /// supplies worktree locations without opening every conversation.
    pub fn saved(self, data: &Path, spaces: &[Space], groups: bool) -> Result<Reply, String> {
        if matches!(self, Self::Projects) {
            return Ok(output::projects(spaces));
        }
        if let Self::Workflows(action) = self {
            return workflows::saved(data, *action).map(Reply::Workflows);
        }
        if let Self::Schedules(action) = &self
            && matches!(action.as_ref(), schedules::Action::List)
        {
            return schedules::saved(data).map(Reply::Schedules);
        }
        if let Self::Renders { thread, action } = self {
            return renders::saved(data, spaces, &thread, action).map(Reply::Renders);
        }
        let show_links = matches!(self, Self::Links { edit: None, .. });
        let (project, all, show) = match self {
            Self::Links { thread, edit: None } => (None, true, Some((thread, 0))),
            Self::Threads { project, all } => (project, all, None),
            Self::Show { thread, messages } => (None, true, Some((thread, messages))),
            _ => return Err("The local host is offline. Open the project in Globe ADE, then retry this command.".into()),
        };
        let project = project.map(|p| p.resolve(spaces)).transpose()?;
        let worker = Worker::read_only(data.to_owned());
        let mut rows = Vec::new();
        for space in spaces
            .iter()
            .filter(|s| project.is_none_or(|p| p.root == s.root))
        {
            let listing = worker
                .archive
                .load(space.root.clone(), None)
                .recv_blocking()
                .map_err(|_| "Globe storage stopped.")??;
            if listing.unreadable > 0 {
                return Err(format!(
                    "Some saved threads could not be read in {}.",
                    listing.folder.display()
                ));
            }
            for record in listing.records {
                if show.as_ref().is_some_and(|(id, _)| *id != record.id) {
                    continue;
                }
                if show_links {
                    return Ok(links::show(record.links(), &space.id()));
                }
                let thread = Thread::new(record, Some(worker.archive.clone()), space.model.clone());
                if let Some((_, count)) = show {
                    return output::detail(&thread, count, groups);
                }
                if let Some(row) = ThreadInfo::listed(&thread, all, groups) {
                    rows.push(row);
                }
            }
        }
        if show.is_some() {
            return Err(MISSING.into());
        }
        Ok(output::threads(rows))
    }

    fn waits(&self) -> bool {
        matches!(
            self,
            Self::Start { wait: true, .. } | Self::Send { wait: true, .. }
        ) || matches!(self, Self::Delegate {request,..} if request.mode == Mode::Wait)
    }

    #[cfg(test)]
    fn execute(self, engine: &Engine, change: &str) -> Result<Reply, String> {
        self.execute_connected(engine, change, None)
    }

    fn execute_connected(
        self,
        engine: &Engine,
        change: &str,
        peer: Option<&std::os::unix::net::UnixStream>,
    ) -> Result<Reply, String> {
        let spaces = engine.spaces();
        if (!matches!(
            self,
            Self::Projects | Self::Schedules(_) | Self::Workflows(_)
        ) && engine.loading_threads())
            || lock(&engine.0.lists).closed
        {
            return Err(BUSY.into());
        }
        let handle = |id: &str| {
            engine
                .thread(id)
                .filter(|h| spaces.iter().any(|s| s.id() == h.slot.space))
                .ok_or_else(|| MISSING.to_owned())
        };
        match self {
            Self::Projects => Ok(output::projects(&spaces)),
            Self::Links { thread, edit } => links::manage(&handle(&thread)?, edit.map(|e| *e)),
            Self::Renders { thread, action } => {
                renders::manage(&handle(&thread)?, action).map(Reply::Renders)
            }
            Self::Schedules(action) => engine.schedule(*action).map(Reply::Schedules),
            Self::Workflows(action) => engine.workflow(*action).map(Reply::Workflows),
            Self::Move(action) => action.run(engine).map(Reply::Tool),
            Self::Agent { thread, key, tool } => tool.run(&handle(&thread)?, &key, change, peer),
            Self::Delegate { parent, request } => request.start(&handle(&parent)?, change, None),
            Self::Threads { project, all } => {
                let scope = project.map(|p| p.resolve(&spaces)).transpose()?;
                let projects: std::collections::HashSet<_> = spaces
                    .iter()
                    .filter(|s| scope.is_none_or(|p| p.root == s.root))
                    .map(Space::id)
                    .collect();
                let rows = engine
                    .slots()
                    .into_iter()
                    .filter(|slot| projects.contains(&slot.space))
                    .filter_map(|slot| {
                        engine
                            .handle(slot)
                            .read(|t| ThreadInfo::listed(t, all, engine.thread_groups_enabled()))
                    })
                    .collect();
                Ok(output::threads(rows))
            }
            Self::Show { thread, messages } => {
                let handle = handle(&thread)?;
                if messages > 0 {
                    let _ = handle.opened().recv_blocking();
                }
                handle.read(|t| {
                    if messages > 0 && !t.record().opened() {
                        return Err(t
                            .error()
                            .unwrap_or("The transcript is unavailable.")
                            .to_owned());
                    }
                    output::detail(t, messages, engine.thread_groups_enabled())
                })
            }
            Self::Start {
                project,
                workspace,
                interaction,
                model,
                title,
                prompt,
                share_history,
                ..
            } => {
                let space = project.resolve(&spaces)?;
                if !space.root.is_dir()
                    || space.root.canonicalize().as_ref().ok() != Some(&space.root)
                {
                    return Err("The project folder is missing or has moved.".into());
                }
                if model.provider == Provider::Acp || model.backend.is_some() {
                    return Err("Select the claude or codex provider.".into());
                }
                if let LaunchWorkspace::Worktree { base } = &workspace
                    && (base.is_empty()
                        || base.starts_with('-')
                        || base.chars().any(|c| c.is_whitespace() || c.is_control()))
                {
                    return Err("Use a local Git branch or HEAD for --worktree.".into());
                }
                if let Some(name) = &title
                    && (name.trim().is_empty()
                        || name.chars().count() > 120
                        || name.chars().any(char::is_control))
                {
                    return Err(
                        "Use a nonempty, single-line title of at most 120 characters.".into(),
                    );
                }
                if share_history {
                    let policy = policy::current();
                    policy.require(Capability::Desktop)?;
                    policy.require(Capability::McpGateway)?;
                }
                // A local start has a command ID but no outside owner. Marking it
                // as a supervised launch would turn this user's chat into a child.
                let project = space.id();
                let body = (
                    &workspace,
                    interaction,
                    &model,
                    &title,
                    &prompt,
                    share_history,
                );
                let receipt = SupervisedId {
                    project: project.clone(),
                    command: format!("{LOCAL_START}{change}"),
                    message: None,
                    fingerprint: Sha256::digest(serde_json::to_vec(&body).map_err(|_| UNKNOWN)?)
                        .into(),
                    launch: false,
                    launched_by: None,
                    images: Vec::new(),
                }
                .encode()
                .map_err(|_| UNKNOWN)?;
                let settings = Settings {
                    model,
                    effort: None,
                    permissions: Permissions::Manual,
                };
                let mut created = None;
                let pending =
                    engine.start_with(&receipt, &project, &prompt, &[], settings, |record| {
                        created = Some(record.id.clone());
                        record.interaction = interaction;
                        record.history_off = !share_history;
                        match workspace {
                            LaunchWorkspace::Local => {
                                record.workspace_choice = WorkspaceChoice::Project
                            }
                            LaunchWorkspace::Worktree { base } => {
                                record.workspace_choice = WorkspaceChoice::NewWorktree;
                                record.worktree_base = Some(base);
                            }
                        }
                        if let Some(title) = title {
                            record.title = title;
                        }
                        // A script needs the agent's acknowledgement, not just a saved draft.
                        Delivered::Prompt
                    });
                accepted(pending).map_err(|why| {
                    if let Some(id) = &created
                        && engine.thread(id).is_some()
                    {
                        format!("Thread {id}. {why}")
                    } else {
                        why
                    }
                })?;
                // An exact retry skips creation. Return the original thread only
                // while the user's current history choice still matches the grant.
                let id = match created {
                    Some(id) => id,
                    None => engine
                        .slots()
                        .into_iter()
                        .filter(|slot| slot.space == project)
                        .map(|slot| engine.handle(slot))
                        .find(|handle| {
                            handle.read_open(|t| {
                                t.shares_history() == share_history
                                    && t.record().deliveries.first().is_some_and(|d| {
                                        d.id == receipt && d.turn.is_some() && !d.cancelled
                                    })
                            }) == Some(true)
                        })
                        .map(|handle| handle.id().to_owned())
                        .ok_or("The original thread or its history sharing choice changed.")?,
                };
                Ok(Reply::changed(id, "started"))
            }
            Self::Send { thread, prompt, .. } => {
                handle(&thread)?;
                if prompt.trim().is_empty() {
                    return Err("Write a message first.".into());
                }
                let sent = accepted(engine.send_supervised(change, &thread, &prompt))?;
                let delivery = if sent == Accepted::Queued {
                    "queued"
                } else {
                    "sent"
                };
                Ok(Reply::changed(thread, delivery))
            }
            Self::Interrupt { thread } => {
                let turn =
                    handle(&thread)?.read(|t| t.record().session.turns().len().checked_sub(1));
                let turn = turn.ok_or("No running turn to interrupt.")?;
                accepted(engine.stop(change, &thread, turn))?;
                Ok(Reply::changed(thread, "interruptRequested"))
            }
            Self::Settle { thread, settled } => {
                settle(&handle(&thread)?, settled)?;
                Ok(Reply::changed(
                    thread,
                    if settled { "settled" } else { "unsettled" },
                ))
            }
        }
    }
}

fn accepted(pending: Pending) -> Result<Accepted, String> {
    block_on(
        async {
            pending
                .recv()
                .await
                .map_err(|_| UNKNOWN.to_owned())?
                .map_err(|why| match why {
                    Rejection::NotFound => MISSING.into(),
                    Rejection::SettingsChanged => {
                        "The thread settings changed. Check them before sending.".into()
                    }
                    Rejection::RequestClosed => "The request is no longer open.".into(),
                    Rejection::TurnEnded => "No running turn to interrupt.".into(),
                    Rejection::ProviderMissing => {
                        "The selected provider is not installed or available.".into()
                    }
                    Rejection::CouldNotSave => "Globe could not save the thread.".into(),
                    Rejection::Busy => BUSY.into(),
                    Rejection::OutcomeUnknown => UNKNOWN.into(),
                    Rejection::Invalid(why) => why.into(),
                    Rejection::Failed(why) => why,
                })
        }
        .or(async {
            Timer::after(Duration::from_secs(60)).await;
            Err(UNKNOWN.into())
        }),
    )
}

fn settle(handle: &ThreadHandle, settled: bool) -> Result<(), String> {
    let project = handle.client(|inner, _| {
        let thread = &mut inner.thread;
        if inner.closed || thread.held() || thread.record().visibility != Visibility::Visible {
            return Err("Only a visible, available thread can be settled or reopened.");
        }
        if thread.settled() != settled {
            thread
                .toggle_settled()
                .map_err(|_| "Finish the thread before settling it.")?;
        } else if settled {
            // Automatic settlement is normally kept in memory only.
            thread.save();
        }
        Ok(thread.record().project.clone())
    })?;
    // This load is ordered behind the save. Do not report success on a failed write.
    let archive = handle
        .engine
        .archive()
        .ok_or("Globe storage is unavailable.")?;
    let saved = archive
        .load(project, None)
        .recv_blocking()
        .map_err(|_| UNKNOWN)??;
    if saved
        .records
        .iter()
        .any(|r| r.id == handle.id() && r.settled == settled)
    {
        Ok(())
    } else {
        Err("Could not confirm the change on disk. Check the thread in Globe ADE.".into())
    }
}
