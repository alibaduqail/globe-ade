//! Settings replace the workspace temporarily. Keep each space's active page,
//! selection and scroll position alive when switching sections or closing.
use super::reading::{PageBack, PageOn, ToEnd, ToStart};
use super::{CARD_INSET, Page, Shell, Theme, imports::Picker};
use crate::{
    discovery::{self, Discovery},
    glyph::{self, Glyph},
    icon::Icon,
    press::Fixed,
    spaces::Swipe,
    theme::HUES,
    ui::{self, button},
};
use gpui::{prelude::*, *};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Panel {
    Appearance,
    Spaces,
    Import,
    Subscriptions,
    Usage,
    GitHub,
    Phone,
    Username,
    Shortcuts,
    Notifications,
}

impl Panel {
    const ALL: [Self; 10] = [
        Self::Appearance,
        Self::Spaces,
        Self::Import,
        Self::Subscriptions,
        Self::Usage,
        Self::GitHub,
        Self::Phone,
        Self::Username,
        Self::Notifications,
        Self::Shortcuts,
    ];

    pub(super) fn visible_title(self, connect: bool) -> &'static str {
        if self == Self::Phone && connect {
            "Phones and computers"
        } else {
            self.title()
        }
    }

    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Spaces => "Spaces",
            Self::Import => "Import projects",
            Self::Subscriptions => "Accounts",
            Self::Usage => "Usage",
            Self::GitHub => "GitHub",
            Self::Phone => "Phone access",
            Self::Username => "Your name",
            Self::Shortcuts => "Keyboard shortcuts",
            Self::Notifications => "Notifications",
        }
    }

    /// Its name in tests, and the icon beside it.
    fn mark(self) -> (&'static str, Glyph) {
        match self {
            Self::Appearance => ("appearance", glyph::APPEARANCE),
            Self::Spaces => ("spaces", glyph::SPACES),
            Self::Import => ("import-projects", glyph::IMPORT),
            Self::Subscriptions => ("subscriptions", glyph::ACCOUNTS),
            Self::Usage => ("usage-settings", glyph::USAGE),
            Self::GitHub => ("github-settings", glyph::BRANCH),
            Self::Phone => ("phone", glyph::PHONE),
            Self::Username => ("username", glyph::AT),
            Self::Shortcuts => ("shortcuts", glyph::KEYBOARD),
            Self::Notifications => ("notifications", glyph::BELL),
        }
    }
}

impl Shell {
    pub(super) fn focus_page(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.mark_read(window, cx);
        if self.profile.is_some()
            || self.overlaid()
            || self.finder.is_some()
            || self.asking.read(cx).is_open()
        {
            return;
        }
        if self.panel.is_none()
            && let Some(channel) = self.open_channel()
        {
            return channel.update(cx, |channel, cx| channel.focus(window, cx));
        }
        if self.panel.is_none() && self.covered {
            return window.focus(&self.side_focus, cx);
        }
        let space = &self.spaces[self.active];
        if self.panel.is_none()
            && self.talk.is_none()
            // An import covers the page, and its result is closed with a key.
            && self.importing.is_none()
            && space.page == Page::Chat
        {
            space.threads[space.selected].update(cx, |chat, cx| {
                chat.draft_focus(window, cx).focus(window, cx);
            });
        } else {
            window.focus(&self.focus, cx);
        }
    }

    pub(super) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.panel.is_none() {
            self.spaces[self.active].graph.update(cx, |g, _| g.stop());
            self.slide = None;
            self.peek = None;
            self.finder = None;
            self.swipe = Swipe::default();
            self.panel = Some(Panel::Appearance);
            self.page_scroll = ScrollHandle::new();
            self.focus_page(window, cx);
            cx.notify();
        }
    }

    pub(super) fn open_panel(&mut self, panel: Panel, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(window, cx);
        self.select_panel(panel, window, cx);
    }

    /// The keys that work while Settings is open. Tab reaches the rest.
    pub(super) fn settings_keys(root: Div, cx: &mut Context<Self>) -> Div {
        fn moves<A: Action>(root: Div, by: f32, cx: &mut Context<Shell>) -> Div {
            root.on_action(cx.listener(move |this, _: &A, _, cx| {
                // The last lines of a page are the first of the next.
                let page = this.page_scroll.bounds().size.height * 0.9;
                ui::page(&this.page_scroll, page * by);
                cx.notify();
            }))
        }
        // Further than any page is long.
        const FAR: f32 = 1000.;
        let root = moves::<PageBack>(root, -1., cx);
        let root = moves::<PageOn>(root, 1., cx);
        let root = moves::<ToStart>(root, -FAR, cx);
        let root = moves::<ToEnd>(root, FAR, cx);
        root.on_action(cx.listener(|this, _: &super::NewThread, w, cx| {
            this.close_settings(w, cx);
            this.new_thread(w, cx);
        }))
        .on_action(cx.listener(|this, _: &super::EditSpace, w, cx| this.open_profile(w, cx)))
        .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
            match event.keystroke.key.as_str() {
                "escape" if this.profile.is_some() => this.escape_profile(window, cx),
                "escape" => this.close_settings(window, cx),
                // On a page these keys may belong to what has the focus.
                key @ ("up" | "down") if this.focus.is_focused(window) => {
                    let at = Panel::ALL.iter().position(|p| Some(*p) == this.panel);
                    let to =
                        at.and_then(|at| at.checked_add_signed(if key == "up" { -1 } else { 1 }));
                    if let Some(panel) = to.and_then(|to| Panel::ALL.get(to)) {
                        this.select_panel(*panel, window, cx);
                    }
                }
                _ => return,
            }
            cx.stop_propagation();
        }))
    }

    pub(super) fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.phone.update(cx, |phone, cx| phone.cancel_pairing(cx));
        self.connect.update(cx, |connect, cx| connect.close(cx));
        if self.panel == Some(Panel::GitHub) {
            self.github_account.update(cx, |view, _| view.cancel());
        }
        self.dial.cancel();
        self.scan = None;
        self.picker = None;
        self.profile = None;
        self.name_field = None;
        self.panel = None;
        self.focus_page(window, cx);
        cx.notify();
    }

    pub(super) fn select_panel(
        &mut self,
        panel: Panel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panel == Some(panel) && self.profile.is_none() {
            return;
        }
        if self.panel == Some(Panel::GitHub) {
            self.github_account.update(cx, |view, _| view.cancel());
        }
        self.dial.cancel();
        self.scan = None;
        self.picker = None;
        self.profile = None;
        if self.panel == Some(Panel::Phone) {
            self.phone.update(cx, |phone, cx| phone.cancel_pairing(cx));
            self.connect.update(cx, |connect, cx| connect.close(cx));
        }
        self.panel = Some(panel);
        self.name_field = None;
        self.ready_name_field(window, cx);
        self.page_scroll = ScrollHandle::new();
        self.focus_page(window, cx);
        if panel == Panel::Username
            && let Some(field) = &self.name_field
        {
            field.focus_handle(cx).focus(window, cx);
        }
        if panel == Panel::Phone {
            self.phone.update(cx, |phone, cx| phone.check(cx));
        } else if panel == Panel::GitHub {
            self.github_account.update(cx, |view, cx| view.check(cx));
        } else if panel == Panel::Subscriptions {
            self.subscriptions.update(cx, |view, cx| {
                view.in_settings = true;
                view.refresh(cx);
            });
        } else if panel == Panel::Usage {
            self.usage.update(cx, |view, cx| view.open(cx));
            crate::models::refresh(cx);
        } else if panel == Panel::Import {
            self.refresh_projects(cx);
        }
        cx.notify();
    }

    /// Reads the counts, and asks the CLIs what is left of the user's plans.
    fn refresh_usage(&mut self, cx: &mut Context<Self>) {
        self.usage.update(cx, |view, cx| view.check(cx));
        crate::models::refresh(cx);
    }

    pub(super) fn refresh_projects(&mut self, cx: &mut Context<Self>) {
        self.picker = None;
        if !cx.background_executor().is_test() {
            self.scan = Some(cx.spawn(async move |this, cx| {
                let data = cx.background_spawn(async { discovery::discover() }).await;
                let _ = this.update(cx, |shell, cx| shell.show_projects(data, cx));
            }));
        }
        cx.notify();
    }

    pub(super) fn show_projects(&mut self, data: Discovery, cx: &mut Context<Self>) {
        let existing = if self.placeholder {
            vec![]
        } else {
            self.spaces
                .iter()
                .map(|space| space.project.root.clone())
                .collect()
        };
        self.picker = Some(Picker::new(data, existing));
        cx.notify();
    }

    fn navigation(&self, panel: Panel, width: Pixels, cx: &mut Context<Self>) -> Div {
        let project = &self.spaces[self.active].project;
        let connect = self.connect.read(cx).is_set_up();
        div()
            .debug_selector(|| "sidebar".into())
            .w(width)
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .px(px(14.))
            .pt(super::SIDEBAR_TOP + px(8.))
            .pb(px(16.))
            .gap(px(4.))
            .child(
                div()
                    .px(px(10.))
                    .mb(px(4.))
                    .text_size(px(12.))
                    .text_color(ui::SIDE_MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Settings"),
            )
            .children(
                Panel::ALL
                    .into_iter()
                    // Agents write to the user on a board, and only a host has those.
                    .filter(|item| *item != Panel::Username || self.host.apart())
                    .map(|item| {
                        let (id, icon) = item.mark();
                        button(id, item.visible_title(connect))
                            .quiet()
                            .selected(item == panel)
                            .bg(if item == panel {
                                ui::SIDE_SELECTED
                            } else {
                                ui::NONE
                            })
                            .h(px(34.))
                            .rounded(px(8.))
                            .px(px(11.))
                            .justify_start()
                            .gap(px(10.))
                            .text_size(px(14.))
                            .when(item != panel, |s| s.font_weight(FontWeight::NORMAL))
                            .child(icon.draw(px(16.), rgba(0xffffffe6)))
                            .child(item.visible_title(connect))
                            .acts_on(Fixed)
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.select_panel(item, w, cx);
                            }))
                    }),
            )
            .child(div().flex_1())
            .children(self.undo_bar(cx).map(|bar| bar.mb(px(8.))))
            .child(
                div()
                    .px(px(10.))
                    .text_color(ui::SIDE_MUTED)
                    .text_size(px(12.))
                    .child("Active space"),
            )
            .child(
                div()
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(project.emblem(24.))
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(project.name()),
                    ),
            )
    }

    pub(super) fn settings_view(
        &self,
        panel: Panel,
        viewport: Size<Pixels>,
        sidebar_width: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.dial.preview(self.spaces[self.active].project.theme);
        let card_width = viewport.width - sidebar_width - CARD_INSET;
        let compact = card_width < px(643.) || viewport.height < px(640.);
        let title = if self.profile.is_some() {
            "Edit space"
        } else {
            panel.visible_title(self.connect.read(cx).is_set_up())
        };
        let mut actions = div().flex().items_center().gap(px(8.));
        let heading = div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .min_w_0()
                    .truncate()
                    .text_size(px(16.))
                    .child(title),
            );
        let body = match panel {
            Panel::Appearance => {
                if !self.spaces[self.active].is_elsewhere() {
                    actions = actions.child(
                        button("reset-theme", "Reset theme")
                            .acts_on(self.spaces[self.active].id())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_theme(Theme::for_space(this.active), cx)
                            })),
                    );
                }
                self.appearance(theme, compact, cx)
            }
            Panel::Spaces => {
                if let Some(editor) = &self.profile {
                    editor.view(&self.spaces[self.active].project, cx)
                } else {
                    actions = actions.child(
                        button("add-space", "Open folder…")
                            .acts_on(Fixed)
                            .on_click(cx.listener(|this, _, w, cx| this.choose_folder(w, cx))),
                    );
                    self.space_list(cx)
                }
            }
            Panel::Import => {
                if let Some(picker) = &self.picker {
                    actions = actions.child(
                        button("refresh-projects", "Refresh")
                            .acts_on(Fixed)
                            .on_click(cx.listener(|this, _, _, cx| this.refresh_projects(cx))),
                    );
                    picker.view(cx)
                } else {
                    div()
                        .text_color(ui::MUTED)
                        .child("Looking for local projects…")
                }
            }
            Panel::Subscriptions => {
                actions = actions.child(button("refresh", "Refresh").acts_on(Fixed).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.subscriptions.update(cx, |view, cx| view.refresh(cx));
                    }),
                ));
                div().w_full().child(self.subscriptions.clone())
            }
            Panel::Usage => {
                actions = actions.child(
                    button("refresh-usage", "Refresh")
                        .acts_on(Fixed)
                        .on_click(cx.listener(|this, _, _, cx| this.refresh_usage(cx))),
                );
                div().w_full().child(self.usage.clone())
            }
            Panel::Phone if self.connect.read(cx).is_set_up() => {
                let page = div().w_full().flex().flex_col().gap(px(18.));
                page.children(self.name_question(cx))
                    .child(self.connect.clone())
            }
            Panel::GitHub => div().w_full().child(self.github_account.clone()),
            Panel::Phone => div().w_full().child(self.phone.clone()),
            Panel::Username => self.username_view(cx),
            Panel::Shortcuts => shortcuts_view(cx),
            Panel::Notifications => self.notify_panel(cx),
        };
        let heading = heading
            .flex_shrink_0()
            .min_h(ui::HEADER)
            .px(px(if compact { 14. } else { 24. }))
            .border_b_1()
            .border_color(ui::BORDER)
            .child(actions.when(self.profile.is_none(), |actions| {
                actions.child(
                    button("done", "Close settings")
                        .icon(glyph::CLOSE)
                        .quiet()
                        .acts_on(Fixed)
                        .on_click(cx.listener(|this, _, w, cx| this.close_settings(w, cx))),
                )
            }));
        let content = div()
            .w_full()
            .when(panel == Panel::Import, |s| s.h_full())
            .max_w(px(if self.profile.is_some() { 480. } else { 752. }))
            .flex()
            .flex_col()
            .gap(px(if compact { 18. } else { 27. }))
            .children(self.error_notes(cx))
            .child(body);
        let section = div()
            .id(title)
            .debug_selector(|| "settings-panel".into())
            .w_full()
            .flex_1()
            .min_h_0()
            .when(panel != Panel::Import, |s| {
                s.overflow_y_scroll().track_scroll(&self.page_scroll)
            })
            .px(px(if compact { 16. } else { 32. }))
            .py(px(if compact { 20. } else { 32. }))
            .child(
                div()
                    .w_full()
                    .when(panel == Panel::Import, |s| s.h_full())
                    .flex()
                    .justify_center()
                    .child(content),
            );
        div()
            .size_full()
            .relative()
            .text_size(px(14.))
            .child(theme.backdrop(&self.grain, Some(sidebar_width)))
            .child(
                div()
                    .relative()
                    .size_full()
                    .flex()
                    .child(self.navigation(panel, sidebar_width, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .py(CARD_INSET)
                            .pr(CARD_INSET)
                            .child(
                                div()
                                    .size_full()
                                    .bg(ui::CARD)
                                    .flex()
                                    .flex_col()
                                    .rounded(px(12.))
                                    .shadow_lg()
                                    .overflow_hidden()
                                    .child(heading)
                                    .child(section),
                            ),
                    ),
            )
    }

    /// The place next to `index` in the order of this computer's spaces, unless
    /// it's at the end.
    fn beside(&self, index: usize, direction: isize) -> Option<usize> {
        let to = index.checked_add_signed(direction)?;
        (to < self.own_spaces()).then_some(to)
    }

    fn move_space(&mut self, space: EntityId, direction: isize, cx: &mut Context<Self>) {
        let Some(from) = self.find(space) else { return };
        let Some(to) = self.beside(from, direction) else {
            return;
        };
        self.spaces.swap(from, to);
        if self.active == from {
            self.active = to;
        } else if self.active == to {
            self.active = from;
        }
        self.save();
        cx.notify();
    }

    fn space_list(&self, cx: &mut Context<Self>) -> Div {
        let instructions = "Use the arrows to change swipe order. Removing a space keeps its files and threads. Add the folder again to get its threads, look and commands back.";
        let own = self.own_spaces();
        let rows = self.spaces[..own].iter().enumerate().map(|(index, space)| {
            let project = &space.project;
            let active = index == self.active;
            let path = ui::path(&project.root).replace(['\n', '\r'], " ");
            let info = div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .flex()
                        .gap(px(7.))
                        .items_center()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(project.name()),
                        )
                        .when(active, |s| {
                            s.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.))
                                    .text_color(ui::ACCENT)
                                    .child("Active"),
                            )
                        }),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .truncate()
                        .text_color(ui::TEXT)
                        .child(crate::models::name(&project.profile.model, cx)),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .truncate()
                        .text_ellipsis_start()
                        .text_color(ui::MUTED)
                        .child(path),
                );

            let arrow = |id: &'static str, icon, direction: isize| {
                let up = direction < 0;
                button((id, index), if up { "Move up" } else { "Move down" })
                    .icon(icon)
                    .name(format!(
                        "Move {} {}",
                        project.name(),
                        if up { "up" } else { "down" }
                    ))
                    .w(px(26.))
                    .when(self.beside(index, direction).is_none(), |arrow| {
                        arrow.off(if up { "Already first" } else { "Already last" })
                    })
                    .acts_on(space.id())
                    .on_click(
                        cx.listener(move |this, id, _, cx| this.move_space(*id, direction, cx)),
                    )
            };
            let mut controls = div().flex().items_center().gap(px(5.));
            if own > 1 {
                controls = controls
                    .child(arrow("space-up", glyph::UP, -1))
                    .child(arrow("space-down", glyph::DOWN, 1));
            }
            if active {
                controls = controls
                    .child(
                        button("edit-profile", "Edit")
                            .name(format!("Edit {}", project.name()))
                            .acts_on(space.id())
                            .on_click(cx.listener(|this, _, w, cx| this.open_profile(w, cx))),
                    )
                    .when(own > 1, |s| {
                        s.child(
                            button("remove", "Remove")
                                .name(format!("Remove {}", project.name()))
                                .danger()
                                .acts_on(space.id())
                                .on_click(
                                    cx.listener(|this, id, w, cx| this.remove_or_ask(*id, w, cx)),
                                ),
                        )
                    })
            } else {
                controls = controls.child(
                    button(("activate", index), "Switch")
                        .name(format!("Switch to {}", project.name()))
                        .acts_on(space.id())
                        .on_click(cx.listener(|this, id, w, cx| {
                            if let Some(i) = this.find(*id) {
                                this.switch(i, w, cx);
                            }
                        })),
                )
            }
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(10.))
                .py(px(13.))
                .border_b_1()
                .border_color(ui::BORDER)
                .child(project.emblem(36.))
                .child(info)
                .child(controls)
        });
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .line_height(px(20.))
                    .text_color(ui::MUTED)
                    .mb(px(8.))
                    .child(instructions),
            )
            .children(rows)
            .when(!self.others.computers.is_empty(), |list| {
                list.child(
                    div()
                        .debug_selector(|| "elsewhere-note".into())
                        .line_height(px(20.))
                        .text_color(rgb(0xb5b4bf))
                        .mt(px(16.))
                        .child(
                            "Spaces of your other computers are changed there. You find them \
                             in the list below the name of the space.",
                        ),
                )
            })
    }

    fn appearance(&self, theme: Theme, compact: bool, cx: &mut Context<Self>) -> Div {
        let project = &self.spaces[self.active].project;
        let h = if compact { 118. } else { 192. };
        let preview = div()
            .relative()
            .w_full()
            .h(px(h))
            .rounded(px(16.))
            .overflow_hidden()
            .bg(rgb(0x282733))
            .child(theme.backdrop(&self.grain, None))
            .child(horizon())
            .child(
                div()
                    .absolute()
                    .left(px(22.))
                    .bottom(px(19.))
                    .max_w(relative(0.57))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgba(0xffffffe0))
                            .child("Current space"),
                    )
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(if compact { 20. } else { 24. }))
                            .child(project.name()),
                    ),
            );
        let mut controls = div()
            .w_full()
            .flex()
            .flex_col()
            .child(preview)
            .child(div().h(px(12.)));
        let place = self.spaces[self.active].computer_name(cx);
        let hues = [("Top", theme.top), ("Bottom", theme.bottom)];
        for (name, selected) in hues.into_iter().filter(|_| place.is_none()) {
            controls = controls.child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(if compact { 59. } else { 72. }))
                    .border_b_1()
                    .border_color(ui::BORDER)
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child(format!("{name} color")),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(if compact { 5. } else { 10. }))
                            .items_center()
                            .children(HUES.into_iter().enumerate().map(|(i, hue)| {
                                let color = rgb(hue.colors().1);
                                button((name, i), format!("{name} color {}", hue.name()))
                                    .tip(hue.name())
                                    .quiet()
                                    .selected(hue == selected)
                                    .bg(ui::NONE)
                                    .size(px(if compact { 29. } else { 36. }))
                                    .rounded_full()
                                    .p(px(3.5))
                                    .border_2()
                                    .when(hue == selected, |s| s.border_color(color))
                                    .child(div().size_full().rounded_full().bg(color))
                                    .acts_on(self.spaces[self.active].id())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let mut next = this.spaces[this.active].project.theme;
                                        if name == "Top" {
                                            next.top = hue;
                                        } else {
                                            next.bottom = hue;
                                        }
                                        this.set_theme(next, cx);
                                    }))
                            })),
                    ),
            );
        }
        controls
            .map(|view| match place {
                Some(computer) => view.child(
                    div()
                        .debug_selector(|| "elsewhere-colors".into())
                        .py(px(16.))
                        .text_color(ui::MUTED)
                        .child(format!(
                            "You choose the colors of this space on {computer}."
                        )),
                ),
                None => view.child(self.dither_control(theme, compact, cx)),
            })
            .child(self.text_size_row(cx))
            .child(self.motion_row(cx))
            .when(!cfg!(target_os = "linux"), |view| {
                view.child(self.icon_picker(compact, cx))
            })
    }

    fn icon_picker(&self, compact: bool, cx: &mut Context<Self>) -> Div {
        let icons = Icon::ALL.into_iter().enumerate().map(|(index, icon)| {
            let selected = self.icon == icon;
            button(("app-icon", index), icon.name())
                .tip(icon.name())
                .quiet()
                .selected(selected)
                .bg(ui::NONE)
                .flex_1()
                .min_w_0()
                .h_auto()
                .px_0()
                .aspect_square()
                .rounded(px(if compact { 9. } else { 14. }))
                .border_2()
                .when(selected, |s| s.border_color(ui::STRONG))
                .child(img(icon.preview()).size_full())
                .acts_on(Fixed)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.icon = icon;
                    if !cx.background_executor().is_test() {
                        icon.apply();
                    }
                    this.save();
                    cx.notify();
                }))
        });
        div()
            .w_full()
            .mt(px(12.))
            .border_t_1()
            .border_color(ui::BORDER)
            .pt(px(16.))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(div().font_weight(FontWeight::MEDIUM).child("App icon"))
                    .child(div().text_color(ui::MUTED).child(self.icon.name())),
            )
            .child(
                div()
                    .mt(px(10.))
                    .flex()
                    .gap(px(if compact { 2. } else { 4. }))
                    .children(icons),
            )
    }
}

/// Every shortcut that Globe binds, with each key that works for it.
fn shortcuts_view(cx: &App) -> Div {
    let key = |text: String| {
        div()
            .flex_shrink_0()
            .px(px(8.))
            .py(px(2.))
            .rounded(px(6.))
            .border_1()
            .border_color(ui::BORDER)
            .bg(ui::RAISED)
            .text_size(px(13.))
            .text_color(ui::STRONG)
            .child(text)
    };
    let row = |(what, keys): (&'static str, Vec<String>)| {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .py(px(7.))
            .border_b_1()
            .border_color(ui::BORDER)
            .child(div().min_w_0().text_color(ui::TEXT).child(what))
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .gap(px(6.))
                    .children(keys.into_iter().map(key)),
            )
    };
    let sections = super::shortcuts::list(cx).into_iter().map(|(name, rows)| {
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .pb(px(4.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(name),
            )
            .children(rows.into_iter().map(row))
    });
    div()
        .debug_selector(|| "shortcuts-list".into())
        .w_full()
        .flex()
        .flex_col()
        .gap(px(24.))
        .children(sections)
        .when(cfg!(target_os = "linux"), |list| {
            list.child(div().text_color(ui::MUTED).child(
                "In the terminal, Ctrl+F, G, K, N, J, Q, S, Z and / belong to the program that \
                 runs there. Add Shift to F, K, N, J and Q to reach Globe.",
            ))
        })
}

// A wireframe horizon lets the preview show contrast against the space's
// actual two-color background and dither, without drawing a second file graph.
fn horizon() -> impl IntoElement {
    canvas(
        |_, _, _| (),
        |bounds, _, window, _| {
            let radius = f32::from(bounds.size.height) * 0.94;
            let center = bounds.bottom_right() - point(px(radius * 0.68), px(radius * 0.14));
            let at = |x: f32, y: f32| {
                center
                    + point(
                        px((x * 0.91 + y * 0.41) * radius),
                        px((y * 0.91 - x * 0.41) * radius),
                    )
            };
            let mut path = PathBuilder::stroke(px(0.85));
            for i in -5..=5 {
                let y = (i as f32 * 0.26).sin();
                let r = (1. - y * y).sqrt();
                path.move_to(at(-r, y));
                path.curve_to(at(r, y), at(0., y * 0.72));
            }
            for i in -6..=6 {
                let x = (i as f32 * std::f32::consts::PI / 12.).sin();
                path.move_to(at(0., -1.));
                path.cubic_bezier_to(at(x, 0.), at(x * 0.55, -1.), at(x, -0.55));
                path.cubic_bezier_to(at(0., 1.), at(x, 0.55), at(x * 0.55, 1.));
            }
            if let Ok(mesh) = path.build() {
                window.paint_path(mesh, rgba(0xfff7ff55));
            }
            // GPUI clips canvas children to a rectangle. Round the four corners
            // after painting the gradient, texture and globe together.
            window.paint_quad(
                outline(bounds.dilate(px(16.)), ui::CARD, BorderStyle::Solid)
                    .border_widths(px(16.))
                    .corner_radii(px(32.)),
            );
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}
