//! What Globe tells the user while they are in another app: a number on the
//! Dock icon, one bounce of it, and a notification of the system.
//!
//! A notification shows on a locked screen, so it holds a thread's title or an
//! agent's name, the project and one fixed word. What was asked or said stays out.
use super::{Shell, board::Glance, status::Mark};
use crate::{
    chat::{Chat, Summary},
    press::Press,
    ui,
};
use gpui::{prelude::*, *};
use std::collections::HashSet;

pub(super) struct Notify {
    pub on: bool,
    /// The threads and the boards, by space, that a notification still shows.
    shown: HashSet<String>,
    /// The number on the Dock icon.
    pub badge: usize,
    listening: bool,
    /// Globe is quitting, which cuts off every reply. That is no news.
    pub closing: bool,
}

impl Notify {
    pub fn new(on: bool) -> Self {
        Self {
            on,
            shown: HashSet::new(),
            badge: 0,
            listening: false,
            closing: false,
        }
    }
}

/// Only an app bundle has a Dock icon of its own, but this does no harm
/// without one. Other systems have nothing like it.
fn show_badge(_count: usize) {
    #[cfg(all(target_os = "macos", not(test)))]
    {
        use objc2::MainThreadMarker;
        use objc2_app_kit::NSApplication;
        use objc2_foundation::NSString;

        if let Some(main) = MainThreadMarker::new() {
            let label = (_count > 0).then(|| NSString::from_str(&_count.to_string()));
            let tile = NSApplication::sharedApplication(main).dockTile();
            tile.setBadgeLabel(label.as_deref());
        }
    }
}

/// What to say about a thread that changed, if it is worth leaving another app for.
fn news(before: &Summary, after: &Summary) -> Option<Mark> {
    if after.needs_attention {
        return (!before.needs_attention).then_some(Mark::Waiting);
    }
    let ended = before.at_work && !after.at_work && after.unread;
    let told = |mark: &Mark| matches!(mark, Mark::Failed | Mark::CutOff | Mark::Done);
    Mark::of(after).filter(|mark| ended && told(mark))
}

impl Shell {
    /// Runs once, as the window opens.
    pub(super) fn follow_attention(window: &mut Window, cx: &mut Context<Self>) {
        // Not while drawing: a window that is covered draws nothing, and that is
        // when the number matters.
        cx.observe_self(|shell, cx| shell.count_badge(cx)).detach();
        cx.observe_window_activation(window, |shell, window, cx| shell.mark_read(window, cx))
            .detach();
    }

    fn count_badge(&mut self, cx: &App) {
        let count = if self.notify.on { self.needing(cx) } else { 0 };
        if self.notify.badge != count {
            self.notify.badge = count;
            show_badge(count);
        }
    }

    /// Tells the user what happened to a thread, unless Globe is in front.
    pub(super) fn tell(
        &mut self,
        chat: &Entity<Chat>,
        before: &Summary,
        after: &Summary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = chat.read(cx).id();
        if !after.needs_attention && !after.unread && self.notify.shown.remove(id) {
            cx.dismiss_system_notification(id).detach();
        }
        if !self.notify.on || self.notify.closing || window.is_window_active() {
            return;
        }
        let Some(news) = news(before, after) else {
            return;
        };
        let mut spaces = self.spaces.iter();
        let Some(space) = spaces.find(|space| space.threads.contains(chat)) else {
            return;
        };
        let project = space.project.name();
        let title = after.title.to_string();
        self.show_notification(id.to_owned(), title, news, &project, window, cx);
    }

    /// Tells the user that an agent asked or mentioned them on a board, unless
    /// Globe is in front.
    pub(super) fn tell_of_board(
        &mut self,
        space: usize,
        was: &Glance,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let space = &self.spaces[space];
        let board = space.board.read(cx);
        let id = board.space().to_owned();
        if space.glance.needs == 0 && self.notify.shown.remove(&id) {
            cx.dismiss_system_notification(&id).detach();
        }
        // What waited before this window opened is no news. A board without a main
        // agent has just come.
        let new = was.main.is_some() && space.glance.needs > was.needs;
        if !new || !self.notify.on || self.notify.closing || window.is_window_active() {
            return;
        }
        if let Some(who) = board.asks() {
            let project = space.project.name();
            self.show_notification(id, who, Mark::Waiting, &project, window, cx);
        }
    }

    fn show_notification(
        &mut self,
        tag: String,
        title: String,
        news: Mark,
        project: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let notification = SystemNotification {
            tag: tag.clone().into(),
            title: title.into(),
            body: format!("{} · {project}", news.label()).into(),
            actions: Vec::new(),
        };
        self.notify.shown.insert(tag);
        self.listen(window, cx);
        cx.show_system_notification(notification);
        if news == Mark::Waiting {
            window.request_attention();
        }
    }

    /// A click on a notification opens its thread or its board. Asking the system for clicks
    /// loads its notification service, so that waits for the first one.
    fn listen(&mut self, window: &Window, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.notify.listening, true) {
            return;
        }
        let shell = cx.weak_entity();
        let handle = window.window_handle();
        cx.on_system_notification_response(move |response, cx| {
            let _ = handle.update(cx, |_, window, cx| {
                cx.activate(true);
                window.activate_window();
                let _ = shell.update(cx, |shell, cx| {
                    shell.notify.shown.remove(response.tag.as_ref());
                    let mut threads = shell.spaces.iter().flat_map(|space| &space.threads);
                    let told = threads.find(|chat| chat.read(cx).id() == response.tag.as_ref());
                    let mut boards = shell.spaces.iter().map(|space| &space.board);
                    if let Some(thread) = told.cloned() {
                        shell.open_thread(&thread, window, cx);
                    } else if boards.any(|board| board.read(cx).is(&response.tag)) {
                        shell.open_needs(window, cx);
                    }
                });
            });
        });
    }

    fn set_notify(&mut self, on: bool, cx: &mut Context<Self>) {
        self.notify.on = on;
        if !on {
            for id in self.notify.shown.drain() {
                cx.dismiss_system_notification(&id).detach();
            }
        }
        self.save();
        cx.notify();
    }

    pub(super) fn notify_panel(&self, cx: &mut Context<Self>) -> Div {
        let on = self.notify.on;
        let mac = cfg!(target_os = "macos");
        let (more, next) = if mac {
            (
                "The Dock icon shows how many threads need you.",
                "The first time, macOS asks whether Globe may do this. If you see no \
                 notifications, allow them in System Settings → Notifications → Globe ADE.",
            )
        } else {
            (
                "Click one to open what it is about.",
                "If you see no notifications, check that your desktop allows them.",
            )
        };
        let text = |words: &'static str| {
            div()
                .text_size(px(13.))
                .line_height(px(20.))
                .text_color(ui::MUTED)
                .child(words)
        };
        let row = div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(14.))
            .py(px(14.))
            .border_t_1()
            .border_b_1()
            .border_color(ui::BORDER)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Tell me when I’m in another app"),
                    )
                    .child(text(
                        "When a thread needs you, fails or finishes, Globe shows a notification.",
                    ))
                    .child(text(more)),
            )
            .child(
                ui::switch("notify-switch", "Tell me when I’m in another app", on)
                    .acts_on(if on { "turn off" } else { "turn on" })
                    .on_click(cx.listener(move |this, _, _, cx| this.set_notify(!on, cx))),
            );
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(row)
            .child(text(
                "A notification names the thread and its project. It never shows what you or the \
                 agent wrote after that.",
            ))
            .child(text(next))
    }
}
