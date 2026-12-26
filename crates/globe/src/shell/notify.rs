//! What Globe tells the user while they are in another app: a number on the
//! Dock icon, one bounce of it, and a notification of the system.
//!
//! A notification shows on a locked screen, so it holds a thread's title or an
//! agent's name, the project and one fixed word. What was asked or said stays out.
use super::{Shell, board::Glance};
use crate::{
    chat::{Chat, Summary},
    ui::{self, Button},
};
use globe_engine::thread::Alert;
use globe_host::Asked;
use gpui::{prelude::*, *};
use std::collections::HashSet;

pub(super) struct Notify {
    pub on: bool,
    /// Whether the host keeps the computer awake while agents work.
    pub stay_awake: bool,
    /// The threads and the boards, by space, that a notification still shows.
    shown: HashSet<String>,
    /// The number on the Dock icon.
    pub badge: usize,
    listening: bool,
    /// Globe is quitting, which cuts off every reply. That is no news.
    pub closing: bool,
    /// The thread of a notification that was clicked, until it is listed.
    wanted: Option<String>,
}

/// The thread of a notification that was clicked before there was a window.
struct Clicked(Option<String>);

impl Global for Clicked {}

/// Has the first window open on `thread`. With `resumes`, a click on a
/// notification may be what started Globe. A Mac says so only to a program that
/// asks for clicks before it has finished launching. That loads the notification
/// service, so nobody else asks before the first notification.
pub(crate) fn expect_click(thread: Option<String>, resumes: bool, cx: &mut App) {
    if resumes || thread.is_some() {
        cx.set_global(Clicked(thread));
    }
    if resumes {
        cx.on_system_notification_response(|response, cx| {
            cx.set_global(Clicked(Some(response.tag.to_string())));
        });
    }
}

impl Notify {
    pub fn new(on: bool, stay_awake: bool) -> Self {
        Self {
            on,
            stay_awake,
            shown: HashSet::new(),
            badge: 0,
            listening: false,
            closing: false,
            wanted: None,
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
        let Some(news) = after.alert(before) else {
            return;
        };
        let mut spaces = self.spaces.iter();
        let Some(space) = spaces.find(|space| space.threads.contains(chat)) else {
            return;
        };
        if !self.speaks_for(space, cx) {
            return;
        }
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
            self.show_notification(id, who, Alert::Waiting, &project, window, cx);
        }
    }

    fn show_notification(
        &mut self,
        tag: String,
        title: String,
        news: Alert,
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
        if news == Alert::Waiting {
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
                    shell.open_told(response.tag.to_string(), window, cx);
                });
            });
        });
    }

    /// Opens the thread of a click that came before this window.
    pub(super) fn open_clicked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !cx.has_global::<Clicked>() {
            return;
        }
        let Clicked(thread) = cx.remove_global();
        self.listen(window, cx);
        if let Some(thread) = thread {
            self.open_told(thread, window, cx);
        }
    }

    /// Opens the thread of a notification, at once or when it is listed.
    pub(super) fn open_told(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.notify.wanted = Some(id);
        self.open_wanted(window, cx);
    }

    pub(super) fn open_wanted(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = &self.notify.wanted else {
            return;
        };
        let mut threads = self.spaces.iter().flat_map(|space| &space.threads);
        let told = threads.find(|chat| chat.read(cx).id() == id);
        if let Some(thread) = told.cloned() {
            self.notify.wanted = None;
            return self.open_thread(&thread, window, cx);
        }
        let mut boards = self.spaces.iter().map(|space| &space.board);
        if boards.any(|board| board.read(cx).is(id)) {
            self.notify.wanted = None;
            self.open_needs(window, cx);
        }
    }

    /// Tells the host what the user chose, for when this window is gone.
    pub(super) fn share_notify(&self) {
        let notify = Asked::Notify(self.notify.on);
        let awake = Asked::StayAwake(self.notify.stay_awake);
        for ask in [notify, awake] {
            if let Ok(ask) = serde_json::to_value(ask) {
                self.engine.ask_host(ask);
            }
        }
    }

    fn set_stay_awake(&mut self, on: bool, cx: &mut Context<Self>) {
        self.notify.stay_awake = on;
        self.share_notify();
        self.save();
        cx.notify();
    }

    fn set_notify(&mut self, on: bool, cx: &mut Context<Self>) {
        self.notify.on = on;
        self.share_notify();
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
        let row = |title: &'static str, words: Vec<&'static str>, switch: Button| {
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(14.))
                .p(px(16.))
                .bg(ui::RAISED)
                .rounded(px(10.))
                .border_1()
                .border_color(ui::BORDER)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                        .children(words.into_iter().map(text)),
                )
                .child(switch)
        };
        let turns = |on: bool| if on { "turn off" } else { "turn on" };
        let tells = "Tell me when I’m in another app";
        let tell = ui::switch("notify-switch", tells, on)
            .acts_on(turns(on))
            .on_click(cx.listener(move |this, _, _, cx| this.set_notify(!on, cx)));
        let row_tell = row(
            tells,
            vec![
                "When a thread needs you, fails or finishes, Globe shows a notification. \
                 It also does while its window is closed and agents go on.",
                more,
            ],
            tell,
        );
        let stays = self.notify.stay_awake;
        let awake = "Keep this computer awake while agents work";
        let stay = ui::switch("awake-switch", awake, stays)
            .acts_on(turns(stays))
            .on_click(cx.listener(move |this, _, _, cx| this.set_stay_awake(!stays, cx)));
        let row_awake = row(
            awake,
            vec![
                "It doesn’t go to sleep by itself while an agent works, or while a thread waits \
                 to continue. On battery it does, and always when you close the lid.",
            ],
            stay,
        );
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(row_tell)
            .child(text(
                "A notification names the thread and its project. It never shows what you or the \
                 agent wrote after that.",
            ))
            .child(text(next))
            .child(row_awake)
    }
}
