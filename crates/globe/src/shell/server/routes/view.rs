use super::{Change, Navigate, Server};
use crate::{
    press::Fixed,
    ui::{self, button},
};
use gpui::{prelude::*, *};

fn note(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(13.))
        .text_color(ui::MUTED)
        .whitespace_normal()
        .child(text.into())
}

impl Server {
    pub(in crate::shell::server) fn route_dialog(&self, cx: &mut Context<Self>) -> Option<Div> {
        let content = match &self.routes.change {
            Change::Idle => return None,
            Change::SignIn => self.sign_in(cx),
            Change::Checking { origin, .. } => div()
                .child("Checking the new route…")
                .child(note(origin.clone())),
        };
        Some(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .justify_center()
                .p(px(24.))
                .child(
                    div()
                        .id("route-dialog")
                        .max_w(px(456.))
                        .w_full()
                        .overflow_y_scroll()
                        .child(content)
                        .child(
                            button("server-route-cancel", "Cancel")
                                .quiet()
                                .acts_on(Fixed)
                                .on_click(cx.listener(|server, _, window, cx| {
                                    server.cancel_route(window, cx);
                                    cx.notify();
                                })),
                        ),
                ),
        )
    }

    fn route_row(
        &self,
        environment: &str,
        origin: &str,
        index: usize,
        active_server: bool,
        preferred: bool,
        cx: &Context<Self>,
    ) -> Div {
        let current = active_server && self.routes.current.as_deref() == Some(origin);
        let connected = current && self.link.is_some() && !self.reconnecting;
        let mut labels = Vec::new();
        if current {
            labels.push(if connected { "Current" } else { "Offline" });
        }
        if preferred {
            labels.push("Preferred");
        }
        if origin.starts_with("https://") && origin.contains(".ts.net:") {
            labels.push("Tailscale");
        }
        let target = (environment.to_owned(), origin.to_owned());
        let mut row = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .py(px(6.))
            .border_b_1()
            .border_color(ui::BORDER)
            .child(
                div()
                    .text_size(px(14.))
                    .whitespace_normal()
                    .child(origin.to_owned()),
            );
        if !labels.is_empty() {
            row = row.child(note(labels.join(" · ")));
        }
        let mut actions = div().flex().flex_wrap().gap(px(6.));
        if !connected {
            let label = if active_server && self.routes.parked.contains_key(origin) {
                "Switch"
            } else {
                "Sign in"
            };
            actions = actions.child(
                button(("server-route-use", index), label)
                    .small()
                    .acts_on(target.clone())
                    .on_click(cx.listener(
                        move |server, (_, address): &(String, String), window, cx| {
                            if active_server {
                                server.check_route(address.clone(), None, window, cx);
                            } else if server.config.is_some() {
                                cx.emit(Navigate::OpenSaved(address.clone()));
                            } else if server.link.is_none() && !server.retry.active() {
                                server.choosing_server = false;
                                server.problem = None;
                                server.choose_address(address, window, cx);
                            }
                        },
                    )),
            );
        }
        if !preferred {
            actions = actions.child(
                button(("server-route-prefer", index), "Make preferred")
                    .small()
                    .quiet()
                    .acts_on(target.clone())
                    .on_click(
                        cx.listener(|server, (id, address): &(String, String), _, cx| {
                            server.routes.saved.prefer(id, address);
                            server.save_routes(cx);
                        }),
                    ),
            );
        }
        actions = actions.child(
            button(("server-route-forget", index), "Forget")
                .small()
                .quiet()
                .acts_on(target)
                .on_click(
                    cx.listener(|server, (id, address): &(String, String), _, cx| {
                        server.routes.saved.forget(id, address);
                        server.routes.parked.remove(address);
                        server.save_routes(cx);
                    }),
                ),
        );
        row.child(actions)
    }

    pub(in crate::shell::server) fn route_list(&self, mut view: Div, cx: &Context<Self>) -> Div {
        let current_id = self
            .config
            .as_ref()
            .map(|config| config.environment_id.as_str());
        let mut index = 0;
        if let (Some(id), Some(current)) = (current_id, &self.routes.current) {
            view = view.child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Routes for this server"),
            );
            let saved = self.routes.saved.get(id);
            if !saved.contains(current) {
                view = view.child(
                    div().flex().items_center().gap(px(8.))
                        .child(div().flex_1().min_w_0().child(note(format!("Current · {current}"))))
                        .child(button("server-route-save", "Save address").small().acts_on((id.to_owned(), current.clone()))
                            .on_click(cx.listener(|server, (id, address): &(String, String), _, cx| {
                                if server.routes.saved.add(id, address) {
                                    server.save_routes(cx);
                                } else {
                                    server.routes.error = Some("Can’t save this address. Check the server or forget an old route.".into());
                                    cx.notify();
                                }
                            }))),
                );
            }
            for (n, address) in saved.iter().enumerate() {
                view = view.child(self.route_row(id, address, index, true, n == 0, cx));
                index += 1;
            }
            if let Some(error) = &self.routes.error {
                view = view.child(
                    note(error.clone())
                        .text_color(ui::DANGER)
                        .debug_selector(|| "server-route-error".into()),
                );
            }
            view = view.child(
                button("server-route-add", "Add route").acts_on(Fixed)
                    .on_click(cx.listener(|server, _, window, cx| server.edit_route("", window, cx))),
            ).child(note("Save addresses on this computer. Sign in separately on each route. Disconnect clears all sign-ins for this server."));
        }
        for (id, addresses) in &self.routes.saved.0 {
            if Some(id.as_str()) == current_id || self.already_connected(id, cx) {
                continue;
            }
            view = view.child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate()
                    .child(format!("Saved server · {id}")),
            );
            for (n, address) in addresses.iter().enumerate() {
                view = view.child(self.route_row(id, address, index, false, n == 0, cx));
                index += 1;
            }
        }
        view
    }
}
