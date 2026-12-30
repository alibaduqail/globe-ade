use super::{
    super::{settings::Panel, welcome::Step},
    Form, Shell, State,
    registry::{self, Agent, Snapshot},
};
use crate::{
    press::Serial,
    ui::{self, button},
};
use globe_engine::acp_registry;
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputEvent, InputState};

const PAGE: usize = 6;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    File,
    Online,
}

type RegistryResponse = Result<Vec<u8>, &'static str>;

#[cfg(test)]
pub(super) struct TestRegistry(pub async_channel::Sender<async_channel::Sender<RegistryResponse>>);

#[cfg(test)]
impl Global for TestRegistry {}

impl Source {
    fn read(self, cx: &Context<Shell>) -> Task<Option<Result<Snapshot, &'static str>>> {
        match self {
            Self::File => {
                let picked = cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: false,
                    prompt: Some("Open ACP registry JSON".into()),
                });
                cx.background_spawn(async move {
                    match picked.await {
                        Ok(Ok(Some(paths))) if paths.len() == 1 => Some(registry::read(&paths[0])),
                        Ok(Err(_)) => Some(Err("Couldn’t open the file picker.")),
                        _ => None,
                    }
                })
            }
            Self::Online => {
                let (reply, receive) = async_channel::bounded::<RegistryResponse>(1);
                #[cfg(test)]
                cx.global::<TestRegistry>()
                    .0
                    .try_send(reply)
                    .expect("unexpected registry request");
                #[cfg(not(test))]
                cx.background_spawn(async move {
                    let result = acp_registry::fetch(|| reply.is_closed());
                    let _ = reply.try_send(result);
                })
                .detach();
                cx.background_spawn(async move {
                    let response = receive.recv().await.ok()?;
                    Some(response.and_then(|bytes| registry::online(&bytes)))
                })
            }
        }
    }
}

pub(super) struct Browser {
    source: Source,
    index: Snapshot,
    search: Entity<InputState>,
    matches: Vec<usize>,
    start: usize,
    selected: Option<usize>,
}

impl Form {
    pub(super) fn registry_buttons(&self, cx: &Context<Shell>) -> [ui::Button; 2] {
        let denied = acp_registry::check_policy(globe_core::policy::current()).err();
        let blank = self.blank(cx);
        [Source::Online, Source::File].map(|source| {
            let (id, label, hint) = match source {
                Source::Online => (
                    "acp-registry-refresh", "Refresh ACP registry online",
                    "Get the agent list from cdn.agentclientprotocol.com. Nothing is installed or run.",
                ),
                Source::File => (
                    "acp-registry-open", "Open registry file…",
                    "Browse a local ACP registry.json file without connecting to the internet.",
                ),
            };
            button(id, label)
                .small()
                .tip(hint)
                .when(!blank, |b| b.off("Clear the fields to browse the registry."))
                .when(self.state != State::Editing, |b| b.off("Finish the current action first."))
                .when_some(denied.filter(|_| source == Source::Online), |b, reason| b.off(reason))
                .acts_on((id, (self.name.entity_id(), Serial(self.revision))))
                .on_click(cx.listener(move |s, _, w, cx| s.open_registry(source, w, cx)))
        })
    }
}

impl Shell {
    pub(in crate::shell) fn cancel_registry_read(&mut self) -> bool {
        if let Some(form) = &mut self.agent_form
            && form.state == State::ReadingRegistry
        {
            form.reset_action(State::Editing);
            return true;
        }
        false
    }

    fn registry_visible(&self) -> bool {
        self.server_view().is_none()
            && (self.welcome == Some(Step::Accounts)
                || self.panel == Some(Panel::Subscriptions) && self.profile.is_none())
    }

    fn open_registry(&mut self, source: Source, window: &mut Window, cx: &mut Context<Self>) {
        if !self.registry_visible() {
            return;
        }
        let Some(form) = &mut self.agent_form else {
            return;
        };
        if form.state != State::Editing || !form.blank(cx) {
            return;
        }
        form.reset_action(State::ReadingRegistry);
        let id = form.name.entity_id();
        let revision = form.revision;
        form.status = Some(
            match source {
                Source::File => "Opening the offline registry…",
                Source::Online => "Refreshing the ACP registry…",
            }
            .into(),
        );
        let read = source.read(cx);
        form.pending = Some(cx.spawn_in(window, async move |shell, cx| {
            let result = read.await;
            let _ = shell.update_in(cx, |shell, w, cx| {
                let visible = shell.registry_visible();
                let Some(form) = &mut shell.agent_form else {
                    return;
                };
                if form.name.entity_id() != id
                    || form.revision != revision
                    || form.state != State::ReadingRegistry
                {
                    return;
                }
                form.reset_action(State::Editing);
                if !visible || !form.blank(cx) {
                    cx.notify();
                    return;
                }
                match result {
                    Some(Ok(index)) => {
                        let query = form
                            .registry
                            .as_ref()
                            .map(|b| b.search.read(cx).value())
                            .unwrap_or_default();
                        form.registry = Some(Browser::new(source, index, query, w, cx));
                        form.scroll.set_offset(Point::default());
                        shell.page_scroll.set_offset(Point::default());
                    }
                    Some(Err(error)) => form.error = Some(error.into()),
                    None => {}
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn close_registry(
        &mut self,
        use_name: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = &mut self.agent_form else {
            return;
        };
        let Some(browser) = &form.registry else {
            return;
        };
        let name = if use_name {
            let Some(agent) = browser.selected() else {
                return;
            };
            if !form.blank(cx) || agent.name.len() > 120 {
                return;
            }
            Some(agent.name.clone())
        } else {
            None
        };
        form.stop(State::Editing);
        form.scroll.set_offset(Point::default());
        self.page_scroll.set_offset(Point::default());
        if let Some(name) = name {
            form.name
                .update(cx, |field, cx| field.set_value(name, w, cx));
            form.command.focus_handle(cx).focus(w, cx);
            form.scroll.scroll_to_item(3);
            form.status =
                Some("Enter the executable you installed and any arguments you trust.".into());
        } else {
            form.name.focus_handle(cx).focus(w, cx);
        }
        cx.notify();
    }
}

impl Browser {
    fn new(
        source: Source,
        index: Snapshot,
        query: SharedString,
        w: &mut Window,
        cx: &mut Context<Shell>,
    ) -> Self {
        let matches = index.search(&query);
        let search = cx.new(|cx| {
            InputState::new(w, cx)
                .default_value(query)
                .placeholder("Search by name, ID, author or description")
                .validate(|q, _| q.encode_utf16().count() <= 120)
        });
        cx.subscribe(&search, |shell, input, event: &InputEvent, cx| {
            let Some(form) = &mut shell.agent_form else {
                return;
            };
            let Some(browser) = &mut form.registry else {
                return;
            };
            if browser.search != input {
                return;
            }
            match event {
                InputEvent::Change => {
                    browser.matches = browser.index.search(&input.read(cx).value());
                    browser.start = 0;
                    browser.selected = None;
                }
                InputEvent::PressEnter { .. } if browser.selected.is_none() => {
                    browser.selected = browser.matches.get(browser.start).copied();
                }
                _ => return,
            }
            form.scroll.set_offset(Point::default());
            cx.notify();
        })
        .detach();
        search.focus_handle(cx).focus(w, cx);
        Self {
            source,
            matches,
            index,
            search,
            start: 0,
            selected: None,
        }
    }

    fn selected(&self) -> Option<&Agent> {
        self.index.agents.get(self.selected?)
    }

    pub(super) fn fields(&self, form: &Form, cx: &Context<Shell>) -> Div {
        let pane = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(9.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child(
                        match self.source {
                            Source::File => "Offline ACP registry",
                            Source::Online => "Online ACP registry",
                        },
                    ))
                    .when(self.selected.is_none(), |d| {
                        d.children(form.registry_buttons(cx))
                    }),
            )
            .when_some(form.error.clone(), |d, error| {
                d.child(
                    div()
                        .debug_selector(|| "acp-error".into())
                        .text_color(ui::DANGER)
                        .child(error),
                )
            })
            .child(
                Input::new(&self.search)
                    .aria_label("Search ACP registry")
                    .w_full(),
            );
        if let Some(agent) = self.selected() {
            return pane.child(details(agent));
        }
        let count = self.matches.len();
        let end = (self.start + PAGE).min(count);
        let status = if self.index.agents.is_empty() {
            "No compatible agents in this file.".to_owned()
        } else if count == 0 {
            "No matches. Try another search.".to_owned()
        } else {
            format!("{}–{end} of {count} compatible agents", self.start + 1)
        };
        let page = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(div().flex_1().text_color(ui::MUTED).child(status))
            .when(count > PAGE, |row| {
                row.children(
                    [
                        (
                            "acp-registry-prev",
                            "Previous",
                            self.start.checked_sub(PAGE),
                        ),
                        ("acp-registry-next", "Next", (end < count).then_some(end)),
                    ]
                    .into_iter()
                    .map(|(key, text, next)| {
                        button(key, text)
                            .small()
                            .when(next.is_none(), |b| {
                                b.off("No more results in this direction.")
                            })
                            .acts_on((
                                self.search.entity_id(),
                                (self.search.read(cx).value(), next.map(Serial)),
                            ))
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if let Some(start) = next
                                    && let Some(browser) =
                                        s.agent_form.as_mut().and_then(|f| f.registry.as_mut())
                                    && start < browser.matches.len()
                                {
                                    browser.start = start;
                                    cx.notify();
                                }
                            }))
                    }),
                )
            });
        pane.child(page)
            .children(
                self.matches[self.start..end]
                    .iter()
                    .enumerate()
                    .map(|(n, &i)| {
                        let agent = &self.index.agents[i];
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .child(div().truncate().child(agent.name.clone()))
                                    .child(div().truncate().text_color(ui::MUTED).child(format!(
                                        "{} · {} · {}",
                                        agent.id, agent.version, agent.distribution
                                    ))),
                            )
                            .child(
                                button(format!("acp-registry-details-{n}"), "Details")
                                    .small()
                                    .name(format!("Review {}", agent.name))
                                    .acts_on((self.search.entity_id(), agent.id.clone()))
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        if let Some(form) = &mut s.agent_form
                                            && let Some(browser) = &mut form.registry
                                        {
                                            browser.selected = Some(i);
                                            form.scroll.set_offset(Point::default());
                                            s.page_scroll.set_offset(Point::default());
                                            cx.notify();
                                        }
                                    })),
                            )
                    }),
            )
            .when(self.index.skipped != 0, |d| {
                d.child(div().text_color(ui::MUTED).child(format!(
                    "Skipped {} invalid, duplicate or unsupported entries.",
                    self.index.skipped
                )))
            })
    }

    pub(super) fn actions(&self, cx: &Context<Shell>) -> Div {
        let close = button("acp-registry-close", "Back to setup")
            .small()
            .quiet()
            .acts_on(self.search.entity_id())
            .on_click(cx.listener(|s, _, w, cx| s.close_registry(false, w, cx)));
        let row = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(8.))
            .child(close);
        let Some(agent) = self.selected() else {
            return row;
        };
        let back = button("acp-registry-back", "Results")
            .small()
            .acts_on(self.search.entity_id())
            .on_click(cx.listener(|s, _, w, cx| {
                if let Some(form) = &mut s.agent_form
                    && let Some(browser) = &mut form.registry
                {
                    browser.selected = None;
                    form.scroll.set_offset(Point::default());
                    s.page_scroll.set_offset(Point::default());
                    browser.search.focus_handle(cx).focus(w, cx);
                    cx.notify();
                }
            }));
        let choose = button("acp-registry-use-name", "Use display name")
            .small()
            .main()
            .tip("Return to setup with only the name filled in.")
            .when(agent.name.len() > 120, |b| {
                b.off("Enter a shorter name in setup.")
            })
            .acts_on((self.search.entity_id(), agent.id.clone()))
            .on_click(cx.listener(|s, _, w, cx| s.close_registry(true, w, cx)));
        row.child(div().flex_1()).child(back).child(choose)
    }
}

fn details(agent: &Agent) -> Div {
    let metadata = [
        ("Authors", &agent.authors),
        ("License", &agent.license),
        ("Source", &agent.repository),
        ("Website", &agent.website),
    ]
    .into_iter()
    .filter(|(_, value)| !value.is_empty())
    .map(|(label, value)| {
        div()
            .flex()
            .gap(px(8.))
            .child(div().w(px(70.)).text_color(ui::MUTED).child(label))
            .child(div().flex_1().min_w_0().child(value.clone()))
    });
    let warning = "Registry entries are unverified. Review the source and license. Globe copies only the name. Use an executable you already installed and trust.";
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .line_height(px(18.))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(agent.name.clone()),
        )
        .child(div().text_color(ui::MUTED).child(format!(
            "{} · {} · {}",
            agent.id, agent.version, agent.distribution
        )))
        .child(agent.description.clone())
        .children(metadata)
        .child(div().text_color(ui::WARNING).child(warning))
}
