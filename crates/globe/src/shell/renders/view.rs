use super::*;

const PAGE: usize = 24;

fn column() -> Div {
    div().w_full().flex().flex_col().gap(px(10.))
}

fn row() -> Div {
    div().flex().flex_wrap().items_center().gap(px(6.))
}

fn hint(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(13.))
        .line_height(px(19.))
        .text_color(ui::MUTED)
        .child(text.into())
}

#[derive(Clone, Copy)]
enum Choice {
    Read(Intent),
    Remove,
    Cancel,
    Confirm,
}

impl Shell {
    pub(in crate::shell) fn renders_view(&self, cx: &mut Context<Self>) -> Div {
        let state = &self.renders;
        let revision = Serial(state.revision);
        let busy = state.request.is_some();
        let Some(target) = self.current_render_target(cx) else {
            return column().child(hint("Open a local conversation to see its saved visuals."));
        };
        let name = if target.title.is_empty() {
            "Current thread"
        } else {
            &target.title
        };
        let mut panel = column()
            .gap(px(14.))
            .child(
                row()
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name.to_owned()),
                    )
                    .child(
                        button("visual-refresh", "Refresh")
                            .small()
                            .when(busy, |b| b.off("Waiting for the local host."))
                            .acts_on(revision)
                            .on_click(cx.listener(|s, revision: &Serial, window, cx| {
                                if s.renders.revision == revision.0 {
                                    s.request_render(Operation::List, window, cx);
                                }
                            })),
                    ),
            )
            .when_some(state.notice.as_ref(), |d, notice| match notice {
                Ok(note) => d.child(hint(*note)),
                Err(error) => d.child(hint(error.clone()).text_color(ui::DANGER)),
            });
        let Some(entries) = &state.entries else {
            return panel.when(busy, |d| d.child(hint("Loading saved visuals…")));
        };
        if entries.is_empty() {
            return panel.child(
                column()
                    .rounded(px(12.))
                    .p(px(18.))
                    .bg(ui::RAISED)
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("No saved visuals yet"),
                    )
                    .child(hint(
                        "Ask your agent to show a chart, table or diagram in this thread.",
                    )),
            );
        }
        let mut entries: Vec<_> = entries.iter().collect();
        if let Some(filter) = &state.filter {
            panel = panel.child(
                div()
                    .w_full()
                    .debug_selector(|| "visual-search".into())
                    .child(
                        Input::new(filter)
                            .aria_label("Find a saved visual")
                            .w_full(),
                    ),
            );
            let query = filter.read(cx).value().trim().to_lowercase();
            if !query.is_empty() {
                entries.retain(|entry| entry.title.to_lowercase().contains(&query));
                if entries.is_empty() {
                    return panel.child(hint("No matching visuals."));
                }
            }
        }
        let visible = state.visible.max(PAGE);
        let explanation = if cfg!(any(target_os = "macos", target_os = "linux")) {
            "Open shows the visual with scripts disabled. Run offline allows embedded scripts in an isolated window without network, file or chat access."
        } else {
            "Copy a saved visual’s HTML. The built-in viewer requires Linux or macOS."
        };
        panel = panel.child(hint(explanation));
        panel
            .children(
                entries
                    .iter()
                    .take(visible)
                    .map(|entry| self.visual_row(entry, cx)),
            )
            .when(visible < entries.len(), |d| {
                d.child(
                    button(
                        "visual-more",
                        format!("Show {} more", PAGE.min(entries.len() - visible)),
                    )
                    .small()
                    .acts_on(revision)
                    .on_click(cx.listener(|s, revision: &Serial, _, cx| {
                        if s.renders.revision == revision.0 {
                            s.renders.visible = s.renders.visible.max(PAGE) + PAGE;
                            cx.notify();
                        }
                    })),
                )
            })
    }

    fn visual_row(&self, item: &Entry, cx: &Context<Self>) -> Div {
        let state = &self.renders;
        let action = |key: &'static str, label: &'static str, choice: Choice| {
            button(format!("visual-{key}-{}", item.id), label)
                .small()
                .when(state.request.is_some(), |b| {
                    b.off("Waiting for the local host.")
                })
                .acts_on((Serial(state.revision), item.id.clone()))
                .on_click(
                    cx.listener(move |s, (revision, id): &(Serial, String), window, cx| {
                        if s.renders.revision != revision.0
                            || s.renders.request.is_some()
                            || s.current_render_target(cx).is_none()
                        {
                            return;
                        }
                        match choice {
                            Choice::Read(intent) => {
                                s.request_render(Operation::Read(id.clone(), intent), window, cx)
                            }
                            Choice::Confirm => {
                                s.request_render(Operation::Delete(id.clone()), window, cx)
                            }
                            Choice::Remove | Choice::Cancel => {
                                s.renders.remove =
                                    matches!(choice, Choice::Remove).then(|| id.clone());
                                s.renders.notice = None;
                                cx.notify();
                            }
                        }
                    }),
                )
        };
        let controls = if state.remove.as_ref() == Some(&item.id) {
            row()
                .child(hint("Permanently delete this visual?"))
                .child(action("cancel", "Cancel", Choice::Cancel))
                .child(action("confirm", "Delete visual", Choice::Confirm).danger())
        } else {
            row()
                .when(cfg!(any(target_os = "macos", target_os = "linux")), |d| {
                    d.child(action("open", "Open", Choice::Read(Intent::Open(Viewer::Static))).main())
                        .child(action("interactive", "Run offline", Choice::Read(Intent::Open(Viewer::Interactive)))
                            .tip("Run this visual’s embedded scripts without network, file or chat access"))
                })
                .child(action("copy", "Copy HTML", Choice::Read(Intent::Copy)))
                .child(action("delete", "Delete", Choice::Remove).quiet())
        };
        column()
            .rounded(px(12.))
            .p(px(14.))
            .bg(ui::RAISED)
            .child(
                row()
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(item.title.clone()),
                    )
                    .child(hint(item.date.clone())),
            )
            .child(controls)
    }
}
