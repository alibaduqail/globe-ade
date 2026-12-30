//! Each open environment owns a separate connection, selection and draft map.
//! Only the foreground environment subscribes to a thread.
use super::super::navigation::Moved;
use super::{SavedRoutes, Server, Shell, Target};
use crate::{
    press::Fixed,
    ui::{self, button},
};
use gpui::{prelude::*, *};
use t3_client::Command;

#[derive(Default)]
pub(crate) struct Servers {
    pub(in crate::shell) saved: SavedRoutes,
    pub(super) view: Option<Entity<Server>>,
    pub(super) others: Vec<Entity<Server>>,
    pub(super) copy: Option<super::copy::Review>,
    pub(super) copy_revision: usize,
    visible: bool,
}

impl Servers {
    pub(in crate::shell) fn new(saved: SavedRoutes) -> Self {
        Self {
            saved,
            ..Self::default()
        }
    }
}

#[derive(Clone, PartialEq)]
pub(in crate::shell) struct ServerPlace {
    owner: EntityId,
    environment: String,
    target: Target,
}

impl ServerPlace {
    pub(in crate::shell) fn capture(server: &Entity<Server>, cx: &App) -> Option<Self> {
        let view = server.read(cx);
        Some(Self {
            owner: server.entity_id(),
            environment: view.config.as_ref()?.environment_id.clone(),
            target: view.selected.clone()?,
        })
    }

    fn available(&self, view: &Server) -> bool {
        view.config
            .as_ref()
            .is_some_and(|c| c.environment_id == self.environment)
            && match &self.target {
                Target::New(id) => view.project(id).is_some(),
                Target::Thread(id) => view
                    .shell
                    .as_ref()
                    .is_some_and(|s| s.threads.iter().any(|t| t.id == *id)),
            }
    }
}

pub(super) enum Navigate {
    Visit,
    Local,
    ReviewCopy(std::sync::Arc<t3_client::ThreadSummary>),
    Add,
    OpenSaved(String),
    Routes(SavedRoutes),
    Switch(EntityId),
    Forget,
}

impl EventEmitter<Navigate> for Server {}

impl Shell {
    fn new_server(window: &mut Window, cx: &mut Context<Self>) -> Entity<Server> {
        let view = cx.new(|cx| {
            cx.on_release(Server::finish_drafts).detach();
            cx.on_app_quit(|server, cx| {
                server.finish_drafts(cx);
                async {}
            })
            .detach();
            Server::new(window, cx)
        });
        cx.subscribe_in(
            &view,
            window,
            |shell, source, event: &Navigate, window, cx| {
                if shell.server_view().as_ref() == Some(source) {
                    shell.navigate(source.clone(), event, window, cx);
                }
            },
        )
        .detach();
        view
    }

    pub(in crate::shell) fn open_ssh_server(
        &mut self,
        forward: t3_client::SshForward,
        code: &str,
        lease: crate::shell::ssh::Lease,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.panel != Some(crate::shell::Panel::Ssh) || self.servers.visible || self.overlaid() {
            return false;
        }
        if let Some(held) = &self.servers.view {
            let current = held.read(cx);
            if current.config.is_none()
                && (current.link.is_some()
                    || current.retry.active()
                    || !current.credential.read(cx).value().is_empty()
                    || !current.endpoint.read(cx).value().is_empty())
            {
                return false;
            }
        }
        let Ok(client) = t3_client::Connection::pair_ssh(forward, code) else {
            return false;
        };
        if let Some(current) = self.servers.view.take()
            && current.read(cx).config.is_some()
        {
            self.servers.others.push(current);
        }
        let target = Self::new_server(window, cx);
        target.update(cx, |server, cx| {
            server.ssh = Some(lease);
            server.link = Some(Server::reader(client, window, cx));
        });
        self.close_settings(window, cx);
        self.show_server(target, window, cx);
        cx.notify();
        true
    }

    pub(in crate::shell) fn switch_environment(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(server) = self.server_view() {
            if !server.update(cx, |s, cx| s.suspend(window, cx)) {
                return;
            }
            self.servers.visible = false;
            self.focus_page(window, cx);
        } else {
            let server = self
                .servers
                .view
                .clone()
                .unwrap_or_else(|| Self::new_server(window, cx));
            self.show_server(server, window, cx);
        }
        cx.notify();
    }

    pub(super) fn navigate(
        &mut self,
        source: Entity<Server>,
        event: &Navigate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(event, Navigate::Visit) {
            self.record_visit(cx);
            return;
        }
        if let Navigate::Routes(saved) = event {
            self.servers.saved = saved.clone();
            self.save();
            return;
        }
        if let Navigate::ReviewCopy(row) = event {
            self.review_server_copy(source, row.clone(), window, cx);
            return;
        }
        if matches!(event, Navigate::Local) {
            self.switch_environment(window, cx);
            return;
        }
        let next = match event {
            Navigate::Switch(id) => self
                .servers
                .others
                .iter()
                .position(|peer| peer.entity_id() == *id),
            Navigate::Forget => self.servers.others.len().checked_sub(1),
            _ => None,
        };
        let add = matches!(event, Navigate::Add | Navigate::OpenSaved(_))
            && source.read(cx).config.is_some();
        if !add && next.is_none() {
            return;
        }
        if !matches!(event, Navigate::Forget) && !source.update(cx, |s, cx| s.suspend(window, cx)) {
            return;
        }
        let target = match next {
            Some(index) => self.servers.others.remove(index),
            None => Self::new_server(window, cx),
        };
        if !matches!(event, Navigate::Forget) && source.read(cx).config.is_some() {
            self.servers.others.push(source);
        }
        if let Navigate::OpenSaved(origin) = event {
            target.update(cx, |s, cx| s.choose_address(origin, window, cx));
        }
        self.show_server(target, window, cx);
        cx.notify();
    }

    pub(in crate::shell) fn server_visit_label(
        &self,
        place: &ServerPlace,
        cx: &App,
    ) -> Option<String> {
        let Target::Thread(id) = &place.target else {
            return None;
        };
        let server = self
            .servers
            .view
            .iter()
            .chain(&self.servers.others)
            .find(|v| v.entity_id() == place.owner)?
            .read(cx);
        if server.config.as_ref()?.environment_id != place.environment || server.reconnecting {
            return None;
        }
        let thread = server
            .shell
            .as_ref()?
            .threads
            .iter()
            .find(|t| t.id == *id)?;
        Some(format!(
            "{} · {}",
            server.project(&thread.project_id)?.title,
            thread.title
        ))
    }

    pub(in crate::shell) fn return_to_server(
        &mut self,
        place: &ServerPlace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Moved {
        let Some(target) = self
            .servers
            .view
            .iter()
            .chain(&self.servers.others)
            .find(|v| v.entity_id() == place.owner)
            .cloned()
        else {
            return Moved::Gone;
        };
        if target.read(cx).reconnecting {
            return Moved::Blocked;
        }
        if !place.available(target.read(cx)) {
            return Moved::Gone;
        }
        if let Some(source) = self.server_view()
            && source != target
            && !source.update(cx, |s, cx| s.suspend(window, cx))
        {
            return Moved::Blocked;
        }
        let selected = target.update(cx, |s, cx| {
            if s.selected.as_ref() != Some(&place.target) {
                s.select(place.target.clone(), window, cx);
            }
            s.selected.as_ref() == Some(&place.target)
        });
        if !selected {
            return Moved::Blocked;
        }
        if self.servers.view.as_ref() != Some(&target) {
            self.servers.others.retain(|peer| *peer != target);
            if let Some(previous) = self.servers.view.take()
                && previous.read(cx).config.is_some()
            {
                self.servers.others.push(previous);
            }
        }
        self.show_server(target, window, cx);
        Moved::Opened
    }

    fn show_server(&mut self, target: Entity<Server>, window: &mut Window, cx: &mut Context<Self>) {
        self.servers.visible = true;
        target.update(cx, |s, cx| {
            s.preferences.clone_from(&self.preferences);
            s.routes.saved = self.servers.saved.clone();
            s.peers = self
                .servers
                .others
                .iter()
                .rev()
                .map(Entity::downgrade)
                .collect();
            if std::mem::take(&mut s.background)
                && !s.reconnecting
                && let Some(Target::Thread(id)) = &s.selected
            {
                s.send(Command::Open(id.clone()));
            }
            s.focus(window, cx);
            cx.notify();
        });
        self.servers.view = Some(target);
    }

    pub(in crate::shell) fn server_view(&self) -> Option<Entity<Server>> {
        self.servers.view.clone().filter(|_| self.servers.visible)
    }
}

impl Server {
    fn suspend(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.cancel_route(window, cx);
        if !self.finish_edit(window, cx) {
            return false;
        }
        self.detach_terminal();
        self.clear_diff_find();
        if self.link.is_some()
            && !self.reconnecting
            && matches!(self.selected, Some(Target::Thread(_)))
        {
            if !self.send(Command::Close) {
                cx.notify();
                return false;
            }
            self.invalidate_git();
            self.detail = None;
            self.detail_error = None;
        }
        self.choosing_server = false;
        self.background = true;
        cx.notify();
        true
    }

    pub(super) fn already_connected(&self, id: &str, cx: &App) -> bool {
        self.peers
            .iter()
            .filter_map(WeakEntity::upgrade)
            .any(|peer| {
                peer.read(cx)
                    .config
                    .as_ref()
                    .is_some_and(|config| config.environment_id == id)
            })
    }

    pub(super) fn server_picker(&self, cx: &mut Context<Self>) -> Div {
        if let Some(dialog) = self.route_dialog(cx) {
            return dialog;
        }
        let mut options = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .max_w(px(500.))
            .w_full()
            .child(
                div()
                    .text_size(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Servers"),
            )
            .child(div().text_color(ui::MUTED).text_size(px(13.)).child(
                "Switch servers to resume a draft. Disconnect to end a session on this computer.",
            ));
        for (index, peer) in self
            .peers
            .iter()
            .filter_map(WeakEntity::upgrade)
            .enumerate()
        {
            let server = peer.read(cx);
            let Some(config) = &server.config else {
                continue;
            };
            let status = if server.retry.active() {
                "Reconnecting"
            } else if server.link.is_none() || server.reconnecting {
                "Offline"
            } else if config.can_operate
                || config.can_use_terminal
                || config.can_write_files
                || config.can_write_git
            {
                "Connected"
            } else {
                "Read only"
            };
            let title = format!("{} · {}", config.label, status);
            options = options.child(
                div()
                    .flex()
                    .gap(px(10.))
                    .items_center()
                    .border_b_1()
                    .border_color(ui::BORDER)
                    .pb(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().child(title))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .truncate()
                                    .text_color(ui::MUTED)
                                    .child(config.environment_id.clone()),
                            ),
                    )
                    .child(
                        button(("server-switch", index), "Switch")
                            .acts_on(peer.entity_id())
                            .on_click(cx.listener(|_, id, _, cx| cx.emit(Navigate::Switch(*id)))),
                    ),
            );
        }
        if self.config.is_some() {
            options = options.child(
                button("server-add", "Connect another server")
                    .main()
                    .acts_on(Fixed)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Navigate::Add))),
            );
        }
        options = self.route_list(options, cx);
        options = options.child(
            button("server-picker-close", "Cancel")
                .quiet()
                .acts_on(Fixed)
                .on_click(cx.listener(|s, _, w, cx| {
                    s.cancel_route(w, cx);
                    s.choosing_server = false;
                    s.focus(w, cx);
                    cx.notify();
                })),
        );
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .justify_center()
            .p(px(28.))
            .child(
                div()
                    .id("server-options")
                    .w_full()
                    .max_w(px(500.))
                    .overflow_y_scroll()
                    .child(options),
            )
    }
}
