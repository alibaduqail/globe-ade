//! A single local server belongs to the window. Settings can close while it runs.
use super::{Origin, Panel, Shell};
use crate::press::{Serial, Subject};
use globe_engine::engine::space_id;
use globe_host::service::{Access, Endpoint, Pairing, Publication, WindowShare};
use gpui::{AppContext, ClipboardItem, Context, EntityId, Task};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

mod view;

#[derive(Clone, Copy, Hash, PartialEq, Eq, PartialOrd, Ord)]
enum Permission {
    Operate,
    Changes,
    Issues,
    EditIssues,
    Files,
    EditFiles,
    Terminal,
    GitWrite,
    Tailnet,
}

/// The complete subject of a Start click. Never put credentials in a button.
#[derive(Clone, Hash, PartialEq)]
struct Grant {
    space: EntityId,
    root: PathBuf,
    name: String,
    host: Option<(PathBuf, String)>,
    extras: BTreeSet<Permission>,
}

impl Subject for Grant {}

impl Grant {
    fn access(&self) -> Access {
        Access {
            operate: self.extras.contains(&Permission::Operate),
            changes: self.extras.contains(&Permission::Changes),
            issues: self.extras.contains(&Permission::Issues),
            edit_issues: self.extras.contains(&Permission::EditIssues),
            files: self.extras.contains(&Permission::Files),
            edit_files: self.extras.contains(&Permission::EditFiles),
            terminal: self.extras.contains(&Permission::Terminal),
            git_write: self.extras.contains(&Permission::GitWrite),
        }
    }
}

#[derive(Clone, Copy)]
enum CopyItem {
    Address,
    AgentUrl,
    Token,
    Pair(Pairing),
}

#[derive(Default)]
enum State {
    #[default]
    Off,
    Draft(Grant),
    Starting(Grant),
    Serving {
        grant: Grant,
        share: WindowShare,
        copied: Option<CopyItem>,
    },
    Stopping(Grant),
    Failed(PathBuf, String),
}

#[derive(Default)]
pub(super) struct Sharing {
    generation: usize,
    state: State,
    task: Option<Task<()>>,
    issuing: Option<Task<()>>,
    link_failed: bool,
}

impl Sharing {
    fn pinned(&self) -> Option<&Grant> {
        match &self.state {
            State::Starting(grant) | State::Serving { grant, .. } | State::Stopping(grant) => {
                Some(grant)
            }
            _ => None,
        }
    }

    pub(super) fn reset_draft(&mut self) {
        self.issuing = None;
        self.link_failed = false;
        if self.pinned().is_none() {
            self.state = State::Off;
        }
    }

    pub(super) fn project_removed(&mut self, root: &Path) {
        if self.pinned().is_some_and(|grant| grant.root == root) {
            self.shutdown();
        }
    }

    pub(super) fn shutdown(&mut self) {
        self.generation += 1;
        self.state = State::Off;
        self.task = None;
        self.issuing = None;
        self.link_failed = false;
    }

    fn stop(&mut self, id: Serial) {
        if self.generation == id.0
            && let Some(grant) = self.pinned()
        {
            // Drop the socket now. Wait for the host to release it before offering Start.
            self.state = State::Stopping(grant.clone());
            self.issuing = None;
        }
    }

    fn started(&mut self, result: Result<WindowShare, String>, current: bool) {
        let State::Starting(grant) = &self.state else {
            // Stop was pressed while the host was answering. Dropping a late
            // handle releases it, and the same end notification completes Stop.
            return;
        };
        self.state = match result {
            Ok(share) if current && share.token().is_some() => State::Serving {
                grant: grant.clone(),
                share,
                copied: None,
            },
            Ok(_) => State::Stopping(grant.clone()),
            Err(message) if current => State::Failed(grant.root.clone(), message),
            Err(_) => State::Off,
        };
    }
}

impl Shell {
    fn share_draft(&self) -> Option<Grant> {
        let space = &self.spaces[self.active];
        if self.placeholder || space.origin != Origin::Project || self.sharing.pinned().is_some() {
            return None;
        }
        let host = self.host.share_address();
        let project = &space.project;
        let extras = match &self.sharing.state {
            State::Draft(draft)
                if draft.space == space.id()
                    && draft.root == project.root
                    && draft.host == host =>
            {
                draft.extras.clone()
            }
            _ => BTreeSet::new(),
        };
        Some(Grant {
            space: space.id(),
            root: project.root.clone(),
            name: project.name(),
            host,
            extras,
        })
    }

    // Switching projects keeps this session. Reopening the same folder
    // creates a different space and cannot inherit the old session.
    fn share_target_open(&self, grant: &Grant) -> bool {
        self.find(grant.space).is_some_and(|index| {
            let space = &self.spaces[index];
            space.origin == Origin::Project && space.project.root == grant.root
        }) && self.host.share_address() == grant.host
            && self.engine.caught_up()
    }

    fn edit_grant(&mut self, shown: &Grant, permission: Permission, cx: &mut Context<Self>) {
        if self.panel != Some(Panel::LocalServer) || self.share_draft().as_ref() != Some(shown) {
            return;
        }
        let mut draft = shown.clone();
        if !draft.extras.remove(&permission) {
            draft.extras.insert(permission);
            if permission == Permission::EditFiles {
                draft.extras.insert(Permission::Files);
            } else if permission == Permission::EditIssues {
                draft.extras.insert(Permission::Issues);
            }
        } else if permission == Permission::Files {
            draft.extras.remove(&Permission::EditFiles);
        } else if permission == Permission::Issues {
            draft.extras.remove(&Permission::EditIssues);
        }
        self.sharing.state = State::Draft(draft);
        cx.notify();
    }

    fn start_local_server(&mut self, shown: &Grant, cx: &mut Context<Self>) {
        if self.panel != Some(Panel::LocalServer) || self.share_draft().as_ref() != Some(shown) {
            return;
        }
        let Some((data, build)) = shown.host.clone() else {
            return;
        };
        if !self.engine.caught_up() {
            self.sharing.state = State::Failed(
                shown.root.clone(),
                "Globe is still connecting to the project. Try again in a moment.".into(),
            );
            cx.notify();
            return;
        }
        let project_id = space_id(&shown.root);
        let access = shown.access();
        let route = if shown.extras.contains(&Permission::Tailnet) {
            Publication::PrivateNetwork { https: 8443 }
        } else {
            Publication::Direct(Endpoint::Local)
        };
        self.sharing.generation += 1;
        let id = self.sharing.generation;
        self.sharing.state = State::Starting(shown.clone());
        self.sharing.task = Some(cx.spawn(async move |this, cx| {
            let (end, ended) = async_channel::bounded(1);
            let result = cx
                .background_spawn(async move {
                    WindowShare::start_on(&data, &build, &project_id, access, &route, move || {
                        let _ = end.try_send(());
                    })
                })
                .await;
            let _ = this.update(cx, |shell, cx| {
                if shell.sharing.generation != id {
                    return;
                }
                let current = shell
                    .sharing
                    .pinned()
                    .is_some_and(|grant| shell.share_target_open(grant));
                shell.sharing.started(result, current);
                cx.notify();
            });
            // A failed start drops its sender without sending anything.
            let _ = ended.recv().await;
            let _ = this.update(cx, |shell, cx| {
                if shell.sharing.generation == id && shell.sharing.pinned().is_some() {
                    shell.sharing.shutdown();
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    fn copy_local_server(&mut self, id: Serial, item: CopyItem, cx: &mut Context<Self>) {
        if self.sharing.issuing.is_some()
            || self.sharing.generation != id.0
            || self.panel != Some(Panel::LocalServer)
            || !self
                .sharing
                .pinned()
                .is_some_and(|grant| self.share_target_open(grant))
        {
            return;
        }
        let State::Serving { share, copied, .. } = &mut self.sharing.state else {
            return;
        };
        let Some(token) = share.token() else {
            return;
        };
        self.sharing.link_failed = false;
        let text = match item {
            CopyItem::Address => share.origin().to_owned(),
            CopyItem::AgentUrl => format!("{}/mcp", share.origin()),
            CopyItem::Token => token.to_owned(),
            CopyItem::Pair(kind) => {
                let issue = share.pairing(kind);
                *copied = None;
                self.sharing.issuing = Some(cx.spawn(async move |this, cx| {
                    let result = cx.background_spawn(async move { issue() }).await;
                    let _ = this.update(cx, |shell, cx| {
                        if shell.sharing.generation != id.0 {
                            return;
                        }
                        shell.sharing.issuing = None;
                        cx.notify();
                        if shell.panel != Some(Panel::LocalServer)
                            || !shell
                                .sharing
                                .pinned()
                                .is_some_and(|g| shell.share_target_open(g))
                        {
                            return;
                        }
                        if let State::Serving { copied, share, .. } = &mut shell.sharing.state
                            && share.token().is_some()
                        {
                            if let Ok(link) = result {
                                if kind != Pairing::RevokeAgents {
                                    cx.write_to_clipboard(ClipboardItem::new_string(link));
                                }
                                *copied = Some(item);
                            } else {
                                shell.sharing.link_failed = true;
                            }
                        }
                    });
                }));
                cx.notify();
                return;
            }
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        *copied = Some(item);
        cx.notify();
    }
}

#[cfg(test)]
mod tests;
