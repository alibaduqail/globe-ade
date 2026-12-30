//! The window owns its SSH connections. A server view holds a second way to
//! revoke its own connection, including while another environment is visible.
use super::{Panel, Shell};
use crate::{
    cli::ssh::protocol::{Permission, Request},
    press::{Serial, Subject},
};
use gpui::{App, AppContext, Context, Entity, Task, Window};
use gpui_component::input::{InputEvent, InputState};
use std::path::PathBuf;
use transport::{Destination, Event, Tunnel};

mod projects;
#[cfg(test)]
mod tests;
mod transport;
mod view;

pub(super) use transport::Lease;

#[derive(Clone, Hash, PartialEq, Eq)]
struct Grant {
    destination: Destination,
    request: Request,
}

impl Subject for Grant {}

enum Phase {
    Starting,
    Forwarded(u16),
    Stopping,
}

struct Session {
    id: Serial,
    grant: Grant,
    phase: Phase,
    tunnel: Tunnel,
    _events: Task<()>,
}

impl Session {
    fn revoke(&mut self) {
        self.phase = Phase::Stopping;
        self.tunnel.revoke();
    }
}

pub(super) struct Ssh {
    host: Entity<InputState>,
    port: Entity<InputState>,
    project: Entity<InputState>,
    projects: projects::Discovery,
    review: Option<Grant>,
    problem: Option<String>,
    sessions: Vec<Session>,
    next_id: usize,
    #[cfg(test)]
    program: Option<PathBuf>,
}

impl Ssh {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Shell>) -> Self {
        let host = cx.new(|cx| InputState::new(window, cx).placeholder("dev@work"));
        let port = cx.new(|cx| InputState::new(window, cx).placeholder("Optional"));
        let project =
            cx.new(|cx| InputState::new(window, cx).placeholder("/srv/project or project ID"));
        for (field, last) in [(&host, false), (&port, false), (&project, true)] {
            cx.subscribe_in(
                field,
                window,
                move |shell, _, event: &InputEvent, window, cx| {
                    if shell.panel != Some(Panel::Ssh) {
                        return;
                    }
                    match event {
                        InputEvent::Change => {
                            if !last {
                                shell.ssh.projects = Default::default();
                            }
                            shell.ssh.review = None;
                            shell.ssh.problem = None;
                            cx.notify();
                        }
                        InputEvent::PressEnter { .. } if last => shell.review_ssh(window, cx),
                        InputEvent::PressEnter { .. } => window.focus_next(cx),
                        _ => {}
                    }
                },
            )
            .detach();
        }
        Self {
            host,
            port,
            project,
            projects: Default::default(),
            review: None,
            problem: None,
            sessions: Vec::new(),
            next_id: 0,
            #[cfg(test)]
            program: None,
        }
    }

    pub(super) fn reset_draft(&mut self) {
        self.review = None;
        self.projects = Default::default();
        self.problem = None;
        for session in &mut self.sessions {
            if matches!(session.phase, Phase::Starting) {
                session.revoke();
            }
        }
    }

    pub(super) fn shutdown(&mut self) {
        self.projects = Default::default();
        for session in &mut self.sessions {
            session.revoke();
        }
        self.sessions.clear();
    }

    fn starting(&self) -> bool {
        self.sessions
            .iter()
            .any(|s| matches!(s.phase, Phase::Starting))
    }

    fn program(&self) -> PathBuf {
        #[cfg(not(test))]
        return PathBuf::from("/usr/bin/ssh");
        #[cfg(test)]
        self.program
            .clone()
            .expect("use a stub SSH program in tests")
    }

    fn destination(&self, cx: &App) -> Result<Destination, &'static str> {
        Destination::parse(&self.host.read(cx).value(), &self.port.read(cx).value())
    }

    fn draft(&self, cx: &App) -> Result<Grant, &'static str> {
        let destination = self.destination(cx)?;
        let project = self.project.read(cx).value().to_string();
        if !Request::valid_project(&project) {
            return Err(
                "Enter the project’s absolute path or its ID from globe project list on the host.",
            );
        }
        if self
            .sessions
            .iter()
            .any(|s| s.grant.destination == destination && s.grant.request.project == project)
        {
            return Err(
                "This SSH project is already open. Revoke its connection to change access.",
            );
        }
        Ok(Grant {
            destination,
            request: Request {
                project,
                permissions: Default::default(),
            },
        })
    }
}

impl Shell {
    fn review_ssh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.panel != Some(Panel::Ssh) || self.ssh.review.is_some() || self.ssh.starting() {
            return;
        }
        match self.ssh.draft(cx) {
            Ok(grant) => {
                self.ssh.projects = Default::default();
                self.ssh.review = Some(grant);
                self.ssh.problem = None;
                window.focus(&self.focus, cx);
            }
            Err(problem) => self.ssh.problem = Some(problem.into()),
        }
        cx.notify();
    }

    fn change_ssh_access(&mut self, shown: &Grant, permission: Permission, cx: &mut Context<Self>) {
        if self.panel != Some(Panel::Ssh) || self.ssh.review.as_ref() != Some(shown) {
            return;
        }
        let mut grant = shown.clone();
        let permissions = &mut grant.request.permissions;
        if !permissions.remove(&permission) {
            permissions.insert(permission);
            if permission == Permission::EditFiles {
                permissions.insert(Permission::Files);
            } else if permission == Permission::EditIssues {
                permissions.insert(Permission::Issues);
            }
        } else if permission == Permission::Files {
            permissions.remove(&Permission::EditFiles);
        } else if permission == Permission::Issues {
            permissions.remove(&Permission::EditIssues);
        }
        self.ssh.review = Some(grant);
        cx.notify();
    }

    fn start_ssh(&mut self, shown: &Grant, window: &mut Window, cx: &mut Context<Self>) {
        if self.panel != Some(Panel::Ssh)
            || self.ssh.review.as_ref() != Some(shown)
            || self.ssh.starting()
            || !self.ssh.draft(cx).is_ok_and(|d| {
                d.destination == shown.destination && d.request.project == shown.request.project
            })
        {
            return;
        }
        let Ok((tunnel, events)) = Tunnel::start(
            self.ssh.program(),
            shown.destination.clone(),
            shown.request.clone(),
        ) else {
            self.ssh.problem = Some("Couldn’t start an SSH connection on this computer.".into());
            cx.notify();
            return;
        };
        self.ssh.next_id += 1;
        let id = Serial(self.ssh.next_id);
        let task = cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = events.recv().await {
                if this
                    .update_in(cx, |s, w, cx| s.ssh_event(id, event, w, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        self.ssh.sessions.push(Session {
            id,
            tunnel,
            grant: shown.clone(),
            phase: Phase::Starting,
            _events: task,
        });
        self.ssh.review = None;
        self.ssh.problem = None;
        self.page_scroll.set_offset(Default::default());
        cx.notify();
    }

    fn ssh_event(&mut self, id: Serial, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.ssh.sessions.iter().position(|s| s.id == id) else {
            return;
        };
        let session = &mut self.ssh.sessions[index];
        match event {
            Event::Forwarded {
                forward,
                code,
                lease,
            } => {
                if !matches!(session.phase, Phase::Starting)
                    || session.tunnel.stopped()
                    || self.panel != Some(Panel::Ssh)
                {
                    return;
                }
                session.phase = Phase::Forwarded(forward.local_port);
                if !self.open_ssh_server(forward, &code, lease, window, cx) {
                    self.ssh.sessions[index].revoke();
                    self.ssh.problem = Some(
                        "Couldn’t open the SSH project. Finish switching servers and try again."
                            .into(),
                    );
                }
            }
            Event::Ended(error) => {
                if let Some(error) = error
                    && !matches!(session.phase, Phase::Stopping)
                {
                    self.ssh.problem =
                        Some(format!("{} · {error}", session.grant.destination.label()));
                }
                self.ssh.sessions.remove(index);
            }
        }
        cx.notify();
    }
}
