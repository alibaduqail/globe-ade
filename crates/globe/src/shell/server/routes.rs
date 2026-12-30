//! A replacement proves its identity, grants and shell before the old socket
//! is retired. Only the verified addresses and their order reach Settings.
mod saved;
#[cfg(test)]
mod tests;
mod view;

use super::{Login, Server, environments::Navigate};
use globe_core::policy::{self, Capability};
use gpui::{Context, Focusable, Task, Window};
pub(crate) use saved::SavedRoutes;
use std::collections::HashMap;
use t3_client::{Config, Connection, Error, Event, Recovery, Shell, direct_origin};

#[derive(Default)]
pub(super) struct Routes {
    pub(super) saved: SavedRoutes,
    pub(super) current: Option<String>,
    pub(super) signing_in: Option<String>,
    parked: HashMap<String, Recovery>,
    change: Change,
    error: Option<String>,
}

#[derive(Default)]
enum Change {
    #[default]
    Idle,
    SignIn,
    Checking {
        origin: String,
        _task: Task<()>,
    },
}

impl Routes {
    pub(super) fn connected(&mut self) {
        if let Some(origin) = self.signing_in.take() {
            self.parked.remove(&origin);
            self.current = Some(origin);
        }
    }

    pub(super) fn editing(&self) -> bool {
        matches!(self.change, Change::SignIn)
    }

    pub(super) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

async fn ready(client: &Connection) -> Result<(Config, Shell), Error> {
    let mut config = None;
    while let Ok(event) = client.events().recv().await {
        match event {
            Event::Config(next) => config = Some(next),
            Event::Shell(shell) => return Ok((config.ok_or(Error::Protocol)?, shell)),
            Event::Disconnected(error) | Event::Error(error) => return Err(error),
            _ => return Err(Error::Protocol),
        }
    }
    Err(Error::Closed)
}

impl Server {
    pub(super) fn preferred_route(&self) -> Option<String> {
        self.routes.current.as_ref()?;
        self.routes
            .saved
            .preferred(&self.config.as_ref()?.environment_id)
    }

    pub(super) fn choose_address(
        &mut self,
        origin: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.credential = Self::password(window, cx);
        self.endpoint.update(cx, |input, cx| {
            input.set_value(origin.to_owned(), window, cx)
        });
        if origin.is_empty() {
            self.endpoint.focus_handle(cx).focus(window, cx);
        } else {
            self.credential.focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn cancel_route(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.routes.error = None;
        if !matches!(self.routes.change, Change::Idle) {
            self.routes.change = Change::Idle;
            if let Some(origin) = self.routes.current.clone() {
                self.choose_address(&origin, window, cx);
            }
        }
    }

    fn save_routes(&self, cx: &mut Context<Self>) {
        cx.emit(Navigate::Routes(self.routes.saved.clone()));
        cx.notify();
    }

    fn route_busy(&self) -> bool {
        self.pending.is_some()
            || self.git_pending()
            || self.editor.is_some()
            || self.copy_reply.is_some()
            || self.copy_review.is_some()
            || self.preparing.is_some()
            || self.reconnecting && self.link.is_some()
    }

    fn edit_route(&mut self, origin: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.choosing_server || self.routes.current.is_none() || self.ssh.is_some() {
            return;
        }
        self.routes.error = None;
        self.routes.change = Change::SignIn;
        self.choose_address(origin, window, cx);
    }

    pub(super) fn sign_in_route(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.routes.editing() {
            return;
        }
        let secret = self.credential.read(cx).value();
        self.credential = Self::password(window, cx);
        match direct_origin(self.endpoint.read(cx).value().trim()) {
            Ok(origin) => self.check_route(origin, Some(secret.trim()), window, cx),
            Err(error) => {
                self.routes.error = Some(error.to_string());
                cx.notify();
            }
        }
    }

    fn check_route(
        &mut self,
        origin: String,
        secret: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(config), Some(current)) = (&self.config, &self.routes.current) else {
            return;
        };
        if self.background
            || !self.choosing_server
            || self.ssh.is_some()
            || matches!(self.routes.change, Change::Checking { .. })
        {
            return;
        }
        let mut saved = self.routes.saved.clone();
        let environment = config.environment_id.clone();
        self.routes.error = policy::current()
            .require(Capability::LinkedEnvironments)
            .err();
        if self.routes.error.is_none() {
            self.routes.error = if self.route_busy() {
                Some("Finish the pending request before changing routes.".into())
            } else if current == &origin && self.link.is_some() {
                Some("You’re already using this address.".into())
            } else if saved.owner(&origin).is_none() && !saved.add(&environment, current)
                || !saved.add(&environment, &origin)
            {
                Some("Can’t save this address. Check the server or forget an old route.".into())
            } else {
                None
            };
        }
        cx.notify();
        if self.routes.error.is_some() {
            return;
        }
        let client = if let Some(secret) = secret {
            Connection::reconnect(&origin, secret, self.login == Login::Pairing, &environment)
        } else if let Some(session) = self.routes.parked.remove(&origin) {
            session.reconnect()
        } else {
            self.edit_route(&origin, window, cx);
            return;
        };
        let client = match client {
            Ok(client) => client,
            Err(error) => {
                self.routes.error = Some(error.to_string());
                return;
            }
        };
        let address = origin.clone();
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = ready(&client).await;
            let _ = this.update_in(cx, |server, window, cx| {
                if !matches!(&server.routes.change, Change::Checking { origin, .. } if origin == &address)
                    || !server.choosing_server || server.background {
                    return;
                }
                server.routes.change = Change::Idle;
                match result {
                    Ok((config, shell)) if config.environment_id == environment && !server.route_busy() => {
                        server.routes.saved = saved;
                        server.switch_route(client, address, config, shell, window, cx);
                        return;
                    }
                    Ok(_) => server.routes.error = Some("The server changed. Try again.".into()),
                    Err(error) => {
                        if let Some(session) = client.take_recovery()
                            && server.routes.saved.owner(&address) == Some(&environment) {
                            server.routes.parked.insert(address, session);
                        }
                        server.routes.error = Some(error.to_string());
                    }
                }
                if let Some(current) = server.routes.current.clone() {
                    server.choose_address(&current, window, cx);
                }
                cx.notify();
            });
        });
        self.routes.change = Change::Checking {
            origin,
            _task: task,
        };
    }

    fn switch_route(
        &mut self,
        client: Connection,
        origin: String,
        config: Config,
        shell: Shell,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous = self
            .link
            .take()
            .and_then(|link| link.client.park())
            .or_else(|| self.retry.park());
        self.retry = Default::default();
        let previous_origin = self
            .routes
            .signing_in
            .take()
            .or_else(|| self.routes.current.take());
        if let (Some(old), Some(previous)) = (previous_origin, previous)
            && old != origin
            && self.routes.saved.owner(&old) == Some(config.environment_id.as_str())
        {
            self.routes.parked.insert(old, previous);
        }
        self.routes.parked.remove(&origin);
        self.routes.current = Some(origin.clone());
        self.choose_address(&origin, window, cx);
        self.terminal_current();
        self.repository = None;
        self.management = Default::default();
        self.catalog.refreshing = false;
        self.picking_model = false;
        self.choosing_server = false;
        self.problem = None;
        self.reconnecting = true;
        self.link = Some(Self::reader(client, window, cx));
        self.receive(Event::Config(config), window, cx);
        self.receive(Event::Shell(shell), window, cx);
        self.save_routes(cx);
        self.focus(window, cx);
    }
}
