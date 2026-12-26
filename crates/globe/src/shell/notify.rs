//! What Globe tells the user while they are in another app: a number on the
//! Dock icon, one bounce of it, and a notification of the system.
//!
//! A notification shows on a locked screen, so it holds a thread's title, its
//! project and one fixed word. What was asked or said stays out.
use super::Shell;
use crate::{
    chat::{Chat, Summary},
    press::Press,
    ui,
};
use globe_engine::thread::Alert;
use gpui::{prelude::*, *};
use std::collections::HashSet;

pub(super) struct Notify {
    pub on: bool,
    /// The threads that a notification still shows.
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
    pub fn new(on: bool) -> Self {
        Self {
            on,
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
        let notification = SystemNotification {
            tag: id.to_owned().into(),
            title: after.title.to_string().into(),
            body: format!("{} · {}", news.label(), space.project.name()).into(),
            actions: Vec::new(),
        };
        self.notify.shown.insert(id.to_owned());
        self.listen(window, cx);
        cx.show_system_notification(notification);
        if news == Alert::Waiting {
            window.request_attention();
        }
    }

    /// A click on a notification opens its thread. Asking the system for clicks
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
            self.open_thread(&thread, window, cx);
        }
    }

    /// Tells the host what the user chose, for when this window is gone.
    pub(super) fn share_notify(&self) {
        if let Ok(ask) = serde_json::to_value(globe_host::Ask::Notify(self.notify.on)) {
            self.engine.ask_host(ask);
        }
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
                "Click one to open its thread.",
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
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Tell me when I’m in another app"),
                    )
                    .child(text(
                        "When a thread needs you, fails or finishes, Globe shows a notification. \
                         It also does while its window is closed and agents go on.",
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
