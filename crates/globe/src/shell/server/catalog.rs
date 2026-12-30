//! The server can accept connections before its providers have finished
//! starting. Refresh that catalog without reconnecting or dropping a draft.
use super::Server;
use crate::{
    press::{Fixed, Press},
    ui::{self, button},
};
use gpui::{prelude::*, *};
use gpui_component::input::{Enter, Escape, Input, InputEvent, InputState, MoveDown, MoveUp};
use t3_client::{Command, Error, ModelSelection, Provider};

pub(super) struct Catalog {
    search: Entity<InputState>,
    rows: Vec<(String, ModelSelection)>,
    scroll: UniformListScrollHandle,
    cursor: usize,
    pub(super) refreshing: bool,
}

impl Catalog {
    pub fn new(window: &mut Window, cx: &mut Context<Server>) -> Self {
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search providers and models"));
        cx.subscribe(&search, |server, _, event: &InputEvent, cx| {
            if server.picking_model && matches!(event, InputEvent::Change) {
                server.filter_models(cx);
                cx.notify();
            }
        })
        .detach();
        Self {
            search,
            rows: vec![],
            scroll: UniformListScrollHandle::new(),
            cursor: 0,
            refreshing: false,
        }
    }
}

impl Server {
    pub(super) fn selected_model(&self) -> Option<&ModelSelection> {
        self.model
            .as_ref()
            .or_else(|| self.summary().map(|t| &t.model_selection))
    }

    pub(super) fn host_agent(&self) -> bool {
        self.selected_model()
            .is_some_and(ModelSelection::host_agent)
    }

    pub(super) fn can_plan(&self) -> bool {
        self.selected_model().is_none_or(|model| {
            self.config
                .as_ref()
                .is_some_and(|config| model.can_plan(&config.providers))
        })
    }

    /// A saved draft can outlive a model listing. Keep its explicit choice so
    /// refreshing cannot silently retarget a follow-up to the thread default.
    pub(super) fn unavailable_model(&self) -> bool {
        self.selected_model().is_some_and(|choice| {
            if choice.instance_id == "orbitExternal" {
                return true;
            }
            if self.model.is_none() && !choice.host_agent() {
                return false;
            }
            !self.config.as_ref().is_some_and(|config| {
                config.providers.iter().any(|provider| {
                    provider.available()
                        && provider.instance_id == choice.instance_id
                        && provider
                            .models
                            .iter()
                            .any(|model| model.slug == choice.model)
                })
            })
        })
    }

    pub(super) fn toggle_model_picker(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.picking_model = !self.picking_model;
        if self.picking_model {
            self.catalog
                .search
                .update(cx, |field, cx| field.set_value("", w, cx));
            self.filter_models(cx);
            self.catalog.search.focus_handle(cx).focus(w, cx);
        } else {
            self.draft.focus_handle(cx).focus(w, cx);
        }
        cx.notify();
    }

    pub(super) fn updated_models(
        &mut self,
        result: Result<Vec<Provider>, Error>,
        cx: &mut Context<Self>,
    ) {
        self.catalog.refreshing = false;
        match result {
            Ok(providers) => {
                if let Some(config) = self.config.as_mut() {
                    config.providers = providers;
                }
                if self.picking_model {
                    self.filter_models(cx);
                }
            }
            Err(error) => self.problem = Some(error.to_string()),
        }
    }

    fn filter_models(&mut self, cx: &App) {
        let query = self.catalog.search.read(cx).value().to_lowercase();
        let query = query.trim();
        self.catalog.rows = self
            .models()
            .filter(|(_, model)| {
                self.summary().is_none_or(|thread| {
                    let original = &thread.model_selection;
                    if model.host_agent() || original.host_agent() {
                        model == original
                    } else {
                        original.instance_id != "orbitExternal"
                    }
                })
            })
            .filter(|(label, model)| {
                query.is_empty()
                    || label.to_lowercase().contains(query)
                    || model.model.to_lowercase().contains(query)
                    || model.instance_id.to_lowercase().contains(query)
            })
            .collect();
        self.catalog.cursor = 0;
        self.catalog.scroll.scroll_to_item(0, ScrollStrategy::Top);
    }
    fn move_model(&mut self, down: bool, cx: &mut Context<Self>) {
        let count = self.catalog.rows.len();
        if count == 0 {
            return;
        }
        let delta = if down { 1 } else { count - 1 };
        self.catalog.cursor = (self.catalog.cursor + delta) % count;
        self.catalog
            .scroll
            .scroll_to_item(self.catalog.cursor, ScrollStrategy::Nearest);
        cx.notify();
    }
    fn choose_model(&mut self, key: &(String, String), w: &mut Window, cx: &mut Context<Self>) {
        if !self.picking_model {
            return;
        }
        if let Some((_, model)) = self
            .catalog
            .rows
            .iter()
            .find(|(_, m)| m.instance_id == key.0 && m.model == key.1)
        {
            self.model = Some(model.clone());
            self.toggle_model_picker(w, cx);
        }
    }

    pub(super) fn picker(&self, cx: &mut Context<Self>) -> Div {
        let owner = cx.entity();
        let count = self.catalog.rows.len();
        let list = uniform_list("server-model-list", count, move |range, _, cx| {
            let current = owner.read(cx);
            range
                .filter_map(|i| {
                    let (label, model) = current.catalog.rows.get(i)?;
                    let key = (model.instance_id.clone(), model.model.clone());
                    let selected = current
                        .model
                        .as_ref()
                        .or_else(|| current.summary().map(|t| &t.model_selection))
                        .is_some_and(|m| m.instance_id == key.0 && m.model == key.1);
                    let weak = owner.downgrade();
                    let title = label.clone();
                    Some(
                        div()
                            .id(("remote-model", i))
                            .debug_selector(move || format!("server-model-{i}"))
                            .role(Role::ListBoxOption)
                            .aria_label(title.clone())
                            .aria_selected(selected)
                            .w_full()
                            .h(px(32.))
                            .cursor_pointer()
                            .rounded(px(6.))
                            .px(px(10.))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .text_size(px(13.))
                            .when(i == current.catalog.cursor, |r| r.bg(ui::SELECTED))
                            .hover(|r| r.bg(ui::HOVER))
                            .child(div().truncate().flex_1().child(title))
                            .when(selected, |r| {
                                r.child(div().text_color(ui::MUTED).child("Selected"))
                            })
                            .acts_on((current.selection_key(), key))
                            .on_click(move |(_, selected), w, cx| {
                                let _ = weak.update(cx, |s, cx| s.choose_model(selected, w, cx));
                            }),
                    )
                })
                .collect()
        })
        .track_scroll(&self.catalog.scroll)
        .size_full();
        let loading = self.catalog.refreshing;
        let unavailable = self
            .config
            .iter()
            .flat_map(|config| &config.providers)
            .filter(|p| p.driver == "acpRegistry" && p.enabled && !p.available())
            .take(2)
            .map(|provider| {
                let name = provider.display_name.as_deref().unwrap_or("Host agent");
                let reason = if provider
                    .auth
                    .as_ref()
                    .is_some_and(|auth| auth.status == "unauthenticated")
                {
                    "Sign in on the host, then refresh."
                } else if !provider.installed {
                    "Check the executable on the host."
                } else {
                    "Unavailable. Check the agent on the host."
                };
                div()
                    .debug_selector(|| "server-agent-unavailable".into())
                    .truncate()
                    .px(px(9.))
                    .text_size(px(12.))
                    .text_color(ui::WARNING)
                    .child(format!("{name} · {reason}"))
            });
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(6.))
            .rounded(px(10.))
            .p(px(6.))
            .bg(ui::RAISED)
            .capture_action(cx.listener(|s, _: &MoveDown, _, cx| {
                cx.stop_propagation();
                s.move_model(true, cx);
            }))
            .capture_action(cx.listener(|s, _: &MoveUp, _, cx| {
                cx.stop_propagation();
                s.move_model(false, cx);
            }))
            .capture_action(cx.listener(|s, _: &Escape, w, cx| {
                cx.stop_propagation();
                s.toggle_model_picker(w, cx);
            }))
            .capture_action(cx.listener(|s, _: &Enter, w, cx| {
                cx.stop_propagation();
                if let Some((_, m)) = s.catalog.rows.get(s.catalog.cursor) {
                    let key = (m.instance_id.clone(), m.model.clone());
                    s.choose_model(&key, w, cx);
                }
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.catalog.search)
                                .aria_label("Search server models")
                                .w_full(),
                        ),
                    )
                    .child(
                        button(
                            "refresh-server-models",
                            if loading { "Refreshing…" } else { "Refresh" },
                        )
                        .quiet()
                        .small()
                        .when(loading, |b| b.off("Refreshing providers"))
                        .acts_on(Fixed)
                        .on_click(cx.listener(|s, _, _, cx| {
                            if !s.catalog.refreshing && s.send(Command::RefreshModels) {
                                s.catalog.refreshing = true;
                            }
                            cx.notify();
                        })),
                    ),
            )
            .children(unavailable)
            .child(
                div()
                    .id("remote-models")
                    .role(Role::ListBox)
                    .aria_label("Available models")
                    .w_full()
                    .h(px(count.clamp(1, 5) as f32 * 32.))
                    .when(count > 0, |body| body.child(list))
                    .when(count == 0, |body| {
                        body.px(px(9.))
                            .text_color(ui::MUTED)
                            .text_size(px(13.))
                            .child("No matches. Try another name or refresh.")
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use crate::shell::server::{
        Target,
        fixture::{Fixture, config},
    };
    use gpui::TestAppContext;
    use serde_json::json;
    use t3_client::{Command, Event};

    #[gpui::test]
    fn shared_acp_models_keep_the_draft_and_offer_only_supported_controls(cx: &mut TestAppContext) {
        let mut f = Fixture::new(cx, false);
        let mut settings = config(false);
        settings.can_upload_images = true;
        let mut providers = json!([
            {"instanceId":"orbitAcp-a", "driver":"acpRegistry","displayName":"Local assistant",
             "enabled":true,"installed":true,"status":"ready", "auth":{"status":"unknown"},
             "models":[{"name":"Small","slug":"small"},{"name":"Large","slug":"large"}]},
            {"instanceId":"orbitAcp-b", "driver":"acpRegistry","displayName":"Other agent",
             "enabled":true,"installed":false,"status":"error","availability":"unavailable",
             "message":"The host cannot run this agent.", "models":[{"name":"Hidden","slug":"hidden"}]}
        ]);
        settings.providers = serde_json::from_value(providers.clone()).unwrap();
        f.event(Event::Config(settings));
        f.w.update(|window, cx| {
            f.server.update(cx, |s, cx| {
                s.select(Target::New("project".into()), window, cx)
            });
        });
        f.w.run_until_parked();
        assert!(matches!(f.commands.try_recv(), Ok(Command::Close)));
        f.replace("Use the larger model");
        f.click("pick-server-model");
        f.assert_visible("server-agent-unavailable");
        f.assert_visible("server-model-1");
        assert!(f.w.debug_bounds("server-model-2").is_none());
        f.click("server-model-1");
        assert!(f.w.debug_bounds("remote-plan").is_none());
        assert!(f.w.debug_bounds("remote-image").is_none());
        providers[0]["supportsMessageAttachments"] = json!(true);
        f.event(Event::Models(Ok(
            serde_json::from_value(providers.clone()).unwrap()
        )));
        f.assert_visible("remote-image");
        assert!(f.w.debug_bounds("remote-plan").is_none());
        let refresh = |enabled| {
            let mut updated = providers.clone();
            updated[0]["showInteractionModeToggle"] = json!(enabled);
            Event::Models(Ok(serde_json::from_value(updated).unwrap()))
        };
        f.event(refresh(true));
        f.click("remote-plan");
        f.event(refresh(false));
        f.click("remote-send");
        assert!(f.commands.try_recv().is_err());
        f.event(refresh(true));
        f.click("remote-send");
        let Ok(Command::Launch {
            model_selection,
            plan,
            text,
            ..
        }) = f.commands.try_recv()
        else {
            panic!("expected a host agent launch");
        };
        assert_eq!(model_selection.instance_id, "orbitAcp-a");
        assert_eq!(model_selection.model, "large");
        assert_eq!(text, "Use the larger model");
        assert!(plan);
    }
}
