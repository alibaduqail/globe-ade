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
    Chat,
    Spaces,
    Repositories,
    Issues,
    Import,
    Subscriptions,
    Generation,
    Tools,
    Secrets,
    Usage,
    Schedules,
    Workflows,
    Renders,
    #[cfg(target_os = "macos")]
    Voice,
    #[cfg(target_os = "macos")]
    Snapshots,
    GitHub,
    Devices,
    LocalServer,
    Service,
    Phone,
    Ssh,
    Shortcuts,
    Updates,
    Policy,
    Notifications,
    Archive,
    Move,
}

impl Panel {
    pub(super) const ALL: &[Self] = &[
        Self::Appearance,
        Self::Chat,
        Self::Spaces,
        Self::Subscriptions,
        Self::Generation,
        Self::Usage,
        Self::Shortcuts,
        Self::Notifications,
        Self::LocalServer,
        Self::Service,
        Self::Phone,
        Self::Ssh,
        Self::GitHub,
        Self::Repositories,
        Self::Issues,
        Self::Import,
        Self::Archive,
        Self::Move,
        Self::Tools,
        Self::Secrets,
        Self::Schedules,
        Self::Workflows,
        Self::Renders,
        Self::Devices,
        #[cfg(target_os = "macos")]
        Self::Voice,
        #[cfg(target_os = "macos")]
        Self::Snapshots,
        Self::Updates,
        Self::Policy,
    ];

    pub(super) fn visible_title(self, connect: bool) -> &'static str {
        if self == Self::Phone && connect {
            "Globe Connect"
        } else {
            self.title()
        }
    }

    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Chat => "Chat",
            Self::Spaces => "Projects",
            Self::Import => "Import projects",
            Self::Subscriptions => "Accounts",
            Self::Usage => "Usage",
            Self::Workflows => "Workflows",
            Self::Repositories => "Repositories",
            Self::Issues => "Issues",
            Self::Tools => "Tools and skills",
            Self::Updates => "Updates",
            Self::Renders => "Visuals",
            Self::Devices => "Devices",
            Self::Ssh => "SSH connections",
            Self::Secrets => "Secrets",
            Self::Generation => "Text generation",
            Self::Service => "Background service",
            Self::Policy => "Managed policy",
            Self::Schedules => "Scheduled tasks",
            #[cfg(target_os = "macos")]
            Self::Voice => "Voice",
            #[cfg(target_os = "macos")]
            Self::Snapshots => "SnapShots",
            Self::Archive => "Archive",
            Self::Move => "Move conversation",
            Self::GitHub => "GitHub",
            Self::LocalServer => "Local server",
            Self::Phone => "Phone access",
            Self::Shortcuts => "Keyboard shortcuts",
            Self::Notifications => "Notifications",
        }
    }

    /// Its name in tests, and the icon beside it.
    fn mark(self) -> (&'static str, Glyph) {
        match self {
            Self::Appearance => ("appearance", glyph::APPEARANCE),
            Self::Chat => ("chat-settings", glyph::COMPOSE),
            Self::Spaces => ("spaces", glyph::SPACES),
            Self::Import => ("import-projects", glyph::IMPORT),
            Self::Subscriptions => ("subscriptions", glyph::ACCOUNTS),
            Self::Usage => ("usage-settings", glyph::USAGE),
            Self::Workflows => ("workflow-settings", glyph::BRANCH),
            Self::Repositories => ("project-repositories", glyph::BRANCH),
            Self::Issues => ("project-issues", glyph::CHECK),
            Self::Tools => ("tools-settings", glyph::BOX),
            Self::Updates => ("app-updates", glyph::UP),
            Self::Renders => ("thread-visuals", glyph::PICTURE),
            Self::Devices => ("devices", glyph::PHONE),
            Self::Ssh => ("ssh-settings", glyph::SERVER),
            Self::Secrets => ("private-requests", glyph::ASKS),
            Self::Generation => ("text-generation", glyph::BRANCH),
            Self::Service => ("background-service", glyph::SERVER),
            Self::Policy => ("managed-policy", glyph::SETTINGS),
            Self::Schedules => ("scheduled-tasks", glyph::CLOCK),
            #[cfg(target_os = "macos")]
            Self::Voice => ("voice-settings", glyph::MICROPHONE),
            #[cfg(target_os = "macos")]
            Self::Snapshots => ("snapshot-settings", glyph::PICTURE),
            Self::Archive => ("archive-settings", glyph::BOX),
            Self::Move => ("move-conversation", glyph::AWAY),
            Self::GitHub => ("github-settings", glyph::BRANCH),
            Self::LocalServer => ("local-server", glyph::SERVER),
            Self::Phone => ("phone", glyph::PHONE),
            Self::Shortcuts => ("shortcuts", glyph::KEYBOARD),
            Self::Notifications => ("notifications", glyph::BELL),
        }
    }
}

impl Shell {
    pub(super) fn focus_page(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.mark_read(window, cx);
        if self.profile.is_some() || self.overlaid() || self.finder.is_some() {
            return;
        }
        let space = &self.spaces[self.active];
        if self.panel.is_none()
            && self.importing.is_none()
            && let Some(channel) = self.open_channel()
        {
            channel.update(cx, |channel, cx| channel.focus(window, cx));
            return;
        }
        if self.panel.is_none()
            // An import covers the page, and its result is closed with a key.
            && self.importing.is_none()
            && space.page == Page::Chat
            && !self.popped(&space.threads[space.selected])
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
            self.settings_scroll = ScrollHandle::new();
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

    pub(super) fn reset_settings_target(&mut self, cx: &mut Context<Self>) {
        self.close_computer(cx);
        self.cancel_registry_read();
        self.secrets.cancel_provider_edit();
        self.shortcuts.cancel_edit();
        self.sharing.reset_draft();
        self.ssh.reset_draft();
        self.close_repositories();
        self.close_issues();
        self.appearance.close();
        self.tools.cancel_sign_in();
        self.close_devices(cx);
        self.close_moves();
        if self.panel == Some(Panel::Phone) {
            self.connect.update(cx, |connect, cx| connect.close(cx));
        }
    }

    pub(super) fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_settings_target(cx);
        self.phone.update(cx, |phone, cx| phone.cancel_pairing(cx));
        if self.panel == Some(Panel::GitHub) {
            self.github_account.update(cx, |view, _| view.cancel());
        }
        self.dial.cancel();
        self.scan = None;
        self.picker = None;
        self.profile = None;
        self.panel = None;
        self.archive = None;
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
        self.reset_settings_target(cx);
        if self.panel == Some(Panel::GitHub) {
            self.github_account.update(cx, |view, _| view.cancel());
        }
        self.dial.cancel();
        self.scan = None;
        self.picker = None;
        self.profile = None;
        if self.panel == Some(Panel::Phone) {
            self.phone.update(cx, |phone, cx| phone.cancel_pairing(cx));
        }
        self.panel = Some(panel);
        if let Some(index) = Panel::ALL.iter().position(|item| *item == panel) {
            self.settings_scroll.scroll_to_item(index);
        }
        self.archive = None;
        self.page_scroll = ScrollHandle::new();
        self.focus_page(window, cx);
        if panel == Panel::Phone {
            self.phone.update(cx, |phone, cx| phone.check(cx));
        } else if panel == Panel::GitHub {
            self.github_account.update(cx, |view, cx| view.check(cx));
        } else if panel == Panel::Subscriptions {
            self.subscriptions.update(cx, |view, cx| {
                view.in_settings = true;
                view.refresh(cx);
            });
        } else if panel == Panel::Secrets {
            self.open_secret_providers(cx);
        } else if panel == Panel::Usage {
            self.usage.update(cx, |view, cx| view.open(cx));
            crate::models::refresh(cx);
        } else if panel == Panel::Import {
            self.refresh_projects(cx);
        } else if panel == Panel::Workflows {
            self.open_workflows(cx);
        } else if panel == Panel::Issues {
            self.open_issues(window, cx);
        } else if panel == Panel::Repositories {
            self.open_repositories(cx);
        } else if panel == Panel::Tools {
            self.open_tools(window, cx);
        } else if panel == Panel::Renders {
            self.load_renders(window, cx);
        } else if panel == Panel::Devices {
            self.open_devices(window, cx);
        } else if panel == Panel::Generation {
            self.open_generation(window, cx);
        } else if panel == Panel::Service {
            self.open_service(cx);
        } else if panel == Panel::Schedules {
            self.open_schedules(cx);
        } else if panel == Panel::Archive {
            self.open_archive(window, cx);
        } else if panel == Panel::Move {
            self.load_moves(window, cx);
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

    fn navigation(&self, panel: Panel, size: Size<Pixels>, cx: &mut Context<Self>) -> Div {
        let project = &self.spaces[self.active].project;
        let short = size.height < px(710.);
        let connect = self.connect.read(cx).is_set_up();
        let content = div()
            .text_color(gpui::white())
            .debug_selector(|| "sidebar".into())
            .w(size.width)
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .px(px(14.))
            .pt(super::SIDEBAR_TOP + px(8.))
            .pb(px(if short { 10. } else { 16. }))
            .gap(px(if short { 2. } else { 4. }))
            .child(
                div()
                    .px(px(10.))
                    .mb(px(4.))
                    .text_size(px(12.))
                    .text_color(rgba(0xffffffd9))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Settings"),
            )
            .child(
                div()
                    .id("settings-navigation")
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap(px(if short { 2. } else { 4. }))
                    .overflow_y_scroll()
                    .track_scroll(&self.settings_scroll)
                    .children(Panel::ALL.iter().copied().map(|item| {
                        let (id, icon) = item.mark();
                        let label = item.visible_title(connect);
                        button(id, label)
                            .quiet()
                            .selected(item == panel)
                            .text_color(gpui::white())
                            .bg(if item == panel {
                                rgb(0x29292d)
                            } else {
                                rgba(0)
                            })
                            .h(px(if short { 28. } else { 34. }))
                            .rounded(px(8.))
                            .px(px(11.))
                            .justify_start()
                            .gap(px(10.))
                            .text_size(px(14.))
                            .when(item != panel, |s| s.font_weight(FontWeight::NORMAL))
                            .child(icon.draw(px(16.), rgba(0xffffffe6)))
                            .child(label)
                            .acts_on(Fixed)
                            .on_click(
                                cx.listener(move |this, _, w, cx| this.select_panel(item, w, cx)),
                            )
                    })),
            )
            .children(self.undo_bar(cx).map(|bar| bar.mb(px(8.))))
            .child(
                div()
                    .px(px(10.))
                    .text_color(rgba(0xffffffd9))
                    .text_size(px(12.))
                    .child("Active project"),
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
            );
        div().w(size.width).h_full().flex_shrink_0().child(content)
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
            "Edit project"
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
                if !self.appearance.expanded() {
                    actions = actions.child(
                        button("reset-theme", "Reset project colors")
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
                div()
                    .w_full()
                    .child(self.local_providers(cx))
                    .child(self.subscriptions.clone())
                    .child(
                        button("account-connect", "Connect to a T3 Code server")
                            .mt(px(14.))
                            .acts_on(Fixed)
                            .on_click(cx.listener(|this, _, w, cx| this.switch_environment(w, cx))),
                    )
            }
            Panel::Usage => {
                actions = actions.child(
                    button("refresh-usage", "Refresh")
                        .acts_on(Fixed)
                        .on_click(cx.listener(|this, _, _, cx| this.refresh_usage(cx))),
                );
                div().w_full().child(self.usage.clone())
            }
            Panel::Workflows => self.workflow_view(cx),
            Panel::Repositories => self.repository_view(cx),
            Panel::Issues => self.issues_view(cx),
            Panel::Tools => self.tools_view(cx),
            Panel::Updates => self.updates_panel(cx),
            Panel::Renders => self.renders_view(cx),
            Panel::Devices => self.devices_panel(cx),
            Panel::Ssh => self.ssh_panel(cx),
            Panel::Secrets => self.secrets_panel(cx),
            Panel::Generation => self.generation_page(cx),
            Panel::Service => self.service_panel(cx),
            Panel::Policy => self.policy_page(cx),
            Panel::Schedules => self.schedule_view(cx),
            #[cfg(target_os = "macos")]
            Panel::Voice => self.voice_panel(cx),
            #[cfg(target_os = "macos")]
            Panel::Snapshots => self.snapshots_panel(cx),
            Panel::Archive => self.archive_view(cx),
            Panel::Move => self.moves_view(cx),
            Panel::GitHub => {
                let page = div().w_full().child(self.github_account.clone());
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                let page = page.child(self.github_link_setting(cx));
                page
            }
            Panel::LocalServer => self.local_server_panel(cx),
            Panel::Phone if self.connect.read(cx).is_set_up() => {
                div().w_full().child(self.connect.clone())
            }
            Panel::Phone => div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(18.))
                .children(self.connect.read(cx).notice())
                .child(self.phone.clone()),
            Panel::Shortcuts => self.shortcuts_panel(cx),
            Panel::Chat => self.chat_settings(cx),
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
        let own_scroll = matches!(panel, Panel::Import | Panel::Archive);
        let content = div()
            .w_full()
            .when(own_scroll, |s| s.h_full())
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
            .when(!own_scroll, |s| {
                s.overflow_y_scroll().track_scroll(&self.page_scroll)
            })
            .px(px(if compact { 16. } else { 32. }))
            .py(px(if compact { 20. } else { 32. }))
            .child(
                div()
                    .w_full()
                    .when(own_scroll, |s| s.h_full())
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
                    .child(self.navigation(panel, size(sidebar_width, viewport.height), cx))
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

    /// The place next to `index` in the order of the spaces, unless it's at the end.
    fn beside(&self, index: usize, direction: isize) -> Option<usize> {
        if direction < 0 {
            self.project_indices().rfind(|&i| i < index)
        } else {
            self.project_indices().find(|&i| i > index)
        }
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
        let instructions = "Use the arrows to reorder projects. Removing a project keeps its files, threads and settings. Reopen its folder to restore it.";
        let projects = self.project_indices().count();
        let rows = self.project_indices().map(|index| {
            let space = &self.spaces[index];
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
            if projects > 1 {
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
                    .when(self.spaces.len() > 1, |s| {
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
                    .child(if projects == 0 {
                        "No projects yet. Scratch threads are in the sidebar."
                    } else {
                        instructions
                    }),
            )
            .children(rows)
    }

    fn appearance(&self, theme: Theme, compact: bool, cx: &mut Context<Self>) -> Div {
        let project = &self.spaces[self.active].project;
        if self.appearance.expanded() {
            return self.appearance_panel(compact, cx);
        }
        let h = if compact { 76. } else { 150. };
        let preview = div()
            .text_color(gpui::white())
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
                            .child("Current project"),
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
            .child(self.appearance_bar(cx))
            .child(preview)
            .child(div().h(px(12.)));
        for (name, selected) in [("Top", theme.top), ("Bottom", theme.bottom)] {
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
            .child(self.dither_control(theme, compact, cx))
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
