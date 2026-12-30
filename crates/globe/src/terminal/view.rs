use super::*;

impl TerminalPane {
    fn tab_bar(&self, cx: &mut Context<Self>) -> Div {
        let number = self.active().number;
        let pane = cx.entity_id();
        let target = (pane, number);
        let full = self.groups[self.selected.0].tabs.len() >= MAX_SPLIT;
        let mut strip = div()
            .id("terminal-tabs")
            .flex()
            .flex_1()
            .min_w_0()
            .gap(px(4.))
            .overflow_x_scroll()
            .track_scroll(&self.strip);
        for group in &self.groups {
            for tab in &group.tabs {
                let id = tab.number;
                let title = format!("Terminal {}", id.0);
                let name = match (&tab.terminal, group.tabs.len()) {
                    (Err(_), _) => format!("{title}, failed to start"),
                    (Ok((_, None)), _) => format!("{title}, exited"),
                    (_, 1) => title.clone(),
                    _ => format!("{title}, in a split of {}", group.tabs.len()),
                };
                strip = strip.child(
                    button(format!("terminal-tab-{}", id.0), title)
                        .small()
                        .quiet()
                        .selected(number == id)
                        .name(name)
                        .when(group.tabs.len() > 1, |tab| tab.border_color(ui::BORDER))
                        .acts_on((pane, id))
                        .on_click(cx.listener(|pane, &(_, number), w, cx| {
                            pane.switch(number, w, cx);
                        })),
                );
            }
        }
        let split = |id: &'static str, label: &'static str, tip: &'static str| {
            button(id, label).small().quiet().tip(tip).when(full, |b| {
                b.off("A split holds four terminals. Open a new tab instead.")
            })
        };
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .h(ui::pt(38.))
            .px(px(10.))
            .gap(px(4.))
            .border_b_1()
            .border_color(ui::BORDER)
            .child(strip)
            .child(
                button("terminal-new", "New terminal")
                    .small()
                    .quiet()
                    .icon(glyph::PLUS)
                    .acts_on(pane)
                    .on_click(cx.listener(|pane, _, _, cx| pane.request(TerminalAction::New, cx))),
            )
            .child(
                split("terminal-split", "Split", "Open a terminal side by side")
                    .acts_on(target)
                    .on_click(cx.listener(|pane, _, _, cx| {
                        pane.request(TerminalAction::Split(Axis::Horizontal), cx);
                    })),
            )
            .child(
                split("terminal-stack", "Stack", "Open a terminal below")
                    .acts_on(target)
                    .on_click(cx.listener(|pane, _, _, cx| {
                        pane.request(TerminalAction::Split(Axis::Vertical), cx);
                    })),
            )
    }

    fn header(&self, cx: &mut Context<Self>) -> Div {
        let tab = self.active();
        let target = (
            cx.entity_id(),
            (tab.number, tab.screen().map(Entity::entity_id)),
        );
        let path = SharedString::from(ui::path(&tab.cwd));
        let place = match &self.copy_of {
            Some(project) => format!("{project} · this thread’s copy").into(),
            None => path.clone(),
        };
        let header = div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .h(ui::pt(35.))
            .px(px(12.))
            .gap(px(8.))
            .bg(ui::SUNKEN)
            .child(
                div()
                    .id("terminal-place")
                    .debug_selector(|| "terminal-place".into())
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_ellipsis_middle()
                    .text_color(ui::MUTED)
                    .when(self.copy_of.is_some(), |s| s.tooltip(ui::Tip::view(path)))
                    .child(place),
            );
        let exited = tab.exited(cx);
        if let Some(action) = self.asking.filter(|_| !exited) {
            let (id, title) = if action == TerminalAction::Restart {
                ("terminal-restart-anyway", "Restart anyway")
            } else {
                ("terminal-end-anyway", "End anyway")
            };
            return header
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(ui::WARNING)
                        .child("A command is still running."),
                )
                .child(
                    button("terminal-keep", "Keep it")
                        .small()
                        .acts_on(target)
                        .on_click(cx.listener(|pane, _, window, cx| {
                            pane.asking = None;
                            pane.active().focus.focus(window, cx);
                            cx.notify();
                        })),
                )
                .child(
                    button(id, title)
                        .small()
                        .danger()
                        .acts_on(target)
                        .on_click(cx.listener(move |pane, _, w, cx| {
                            pane.end(action, true, w, cx);
                        })),
                );
        }
        header
            .when(exited, |s| {
                s.child(
                    div()
                        .debug_selector(|| "terminal-exited".into())
                        .text_color(ui::WARNING)
                        .child("Exited"),
                )
            })
            .when(tab.screen().is_some(), |header| {
                header.child(
                    button("terminal-find-open", "Find in terminal")
                        .icon(glyph::SEARCH)
                        .small()
                        .quiet()
                        .acts_on(target)
                        .on_click(cx.listener(|pane, _, window, cx| {
                            pane.active().focus.focus(window, cx);
                            window.dispatch_action(Box::new(crate::shell::reading::Find), cx);
                        })),
                )
            })
            .child(
                button("terminal-restart", "Restart")
                    .small()
                    .name(format!("Restart terminal {}", tab.number.0))
                    .acts_on(target)
                    .on_click(cx.listener(|pane, _, w, cx| {
                        pane.end(TerminalAction::Restart, false, w, cx);
                    })),
            )
            .child(
                button("terminal-end", "End")
                    .small()
                    .name(format!("End terminal {}", tab.number.0))
                    .acts_on(target)
                    .on_click(cx.listener(|pane, _, w, cx| {
                        pane.end(TerminalAction::End, false, w, cx);
                    })),
            )
    }

    fn screens(&self, cx: &Context<Self>) -> Div {
        let (group, selected) = self.selected;
        let group = &self.groups[group];
        let split = group.tabs.len() > 1;
        let mut screens = div()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .when(group.axis == Axis::Vertical, |s| s.flex_col());
        for (i, tab) in group.tabs.iter().enumerate() {
            let number = tab.number.0;
            let body = div()
                .id(("terminal-screen", number))
                .debug_selector(move || format!("terminal-screen-{number}"))
                .flex_1()
                .min_h_0()
                .min_w_0()
                .overflow_hidden()
                .px(px(10.))
                .py(px(6.))
                .when(split, |s| {
                    let border = if selected == i {
                        ui::ACCENT
                    } else {
                        ui::BORDER
                    };
                    s.border_1().border_color(border)
                });
            screens = screens.child(match &tab.terminal {
                Ok((term, _)) => body.child(Screen {
                    terminal: term.clone(),
                    origin: Origin::Tab(cx.weak_entity()),
                }),
                Err(error) => body
                    .key_context("TerminalTabs")
                    .track_focus(&tab.focus)
                    .debug_selector(|| "terminal-error".into())
                    .text_color(ui::DANGER)
                    .child(error.clone()),
            });
        }
        screens
    }
}

impl Render for TerminalPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .debug_selector(|| "terminal-pane".into())
            .on_action(
                cx.listener(|pane, _: &NewTerminal, _, cx| pane.request(TerminalAction::New, cx)),
            )
            .on_action(cx.listener(|pane, _: &SplitTerminal, _, cx| {
                pane.request(TerminalAction::Split(Axis::Horizontal), cx)
            }))
            .on_action(cx.listener(|pane, _: &StackTerminal, _, cx| {
                pane.request(TerminalAction::Split(Axis::Vertical), cx)
            }))
            .on_action(cx.listener(|pane, _: &CloseTerminal, w, cx| {
                pane.end(TerminalAction::End, false, w, cx)
            }))
            .on_action(cx.listener(|pane, _: &NextTerminal, w, cx| pane.cycle(true, w, cx)))
            .on_action(cx.listener(|pane, _: &PreviousTerminal, w, cx| pane.cycle(false, w, cx)))
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .text_size(ui::pt(12.))
            .text_color(ui::TEXT)
            .child(self.tab_bar(cx))
            .child(self.header(cx))
            .child(self.screens(cx))
    }
}
