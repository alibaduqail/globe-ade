//! Chat preferences for this installation.
use super::{Page, Shell};
use crate::{
    chat::activity::{self, Announcements, Preferences, ToolCalls},
    press::Fixed,
    ui::{self, button},
};
use gpui::{prelude::*, *};

impl Shell {
    pub(super) fn chat_settings(&self, cx: &mut Context<Self>) -> Div {
        let selected = self.activity;
        let groups = self.engine.thread_groups_enabled();
        let suggestions = self.suggestions_settings(cx);
        let popout = self.popout_setting(cx);
        let choose = |id: &'static str, label: &'static str, next: Preferences| {
            button(id, label)
                .selected(selected == next)
                .acts_on(Fixed)
                .on_click(cx.listener(move |shell, _, _, cx| {
                    if shell.activity != next {
                        shell.activity = next;
                        cx.set_global(next);
                        shell.save();
                        cx.refresh_windows();
                    }
                }))
        };
        let calls = [
            ("chat-show-all", "Show all", ToolCalls::ShowAll),
            (
                "chat-hide-successful",
                "Hide successful",
                ToolCalls::HideSuccessful,
            ),
            ("chat-hide-all", "Hide all", ToolCalls::HideAll),
            ("chat-zen", "Zen", ToolCalls::Zen),
        ];
        let levels = [
            ("announce-status", "Status only", Announcements::Status),
            (
                "announce-messages",
                "Status and messages",
                Announcements::Messages,
            ),
            (
                "announce-everything",
                "Everything",
                Announcements::Everything,
            ),
        ];
        let buttons = || div().flex().flex_wrap().gap(px(6.));
        div()
            .flex()
            .flex_col()
            .gap(px(24.))
            .w_full()
            .child(setting(
                "Tool calls in chat",
                "Hide successful keeps running and failed calls. Zen also hides intermediate replies until you open Find. Questions, approvals and errors stay visible.",
                buttons().children(calls.map(|(id, label, calls)| {
                    choose(id, label, Preferences { calls, ..selected })
                })),
            ))
            .child(setting(
                "Screen reader announcements",
                "Hear when a turn starts, needs you or ends. Add completed intermediate messages, or choose Everything to hear the current step too. Final replies and private reasoning are never read aloud automatically.",
                buttons().children(levels.map(|(id, label, announcements)| {
                    choose(id, label, Preferences { announcements, ..selected })
                })),
            ))
            .child(setting(
                "Screen reader window title",
                "Include the open thread, project and current status in the window title. Other people can see them when you share your screen, and time trackers may record them.",
                buttons()
                    .child(choose("chat-window-title-off", "Off", Preferences { window_title: false, ..selected }))
                    .child(choose("chat-window-title-on", "On", Preferences { window_title: true, ..selected })),
            ))
            .child(setting(
                "Thread groups",
                "Choose Add to topic… in the thread menu to group local threads. Turning this off hides saved groups. Connected servers use their own setting.",
                buttons().child(
                    ui::switch("thread-groups", "Thread groups", groups)
                        .acts_on(if groups { "turn off" } else { "turn on" })
                        .on_click(cx.listener(move |shell, _, _, cx| {
                            shell.engine.set_thread_groups_enabled(!groups);
                            if groups {
                                shell.clear_topic_undo();
                            }
                            shell.save();
                            cx.refresh_windows();
                        })),
                ),
            ))
            .child(suggestions)
            .child(popout)
            .child(setting(
                "Open subagents and side chats in",
                "Use the side panel to keep the parent in view. Command-click or middle-click a side chat to open it in the main view.",
                buttons().children([
                    ("side-target-panel", "Side panel", crate::chat::side_chat::OpenTarget::Panel),
                    ("side-target-main", "Main view", crate::chat::side_chat::OpenTarget::Main),
                ].map(|(id, label, side_thread_open_target)| {
                    choose(id, label, Preferences { side_thread_open_target, ..selected })
                })),
            ))
    }

    pub(super) fn chat_announcements(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        activity::announce("Globe ADE", window, cx, |reading, window, cx| {
            if self.editor.is_some() || self.importing.is_some() {
                return None;
            }
            if let Some(server) = self.server_view() {
                return server.read(cx).chat_progress(reading);
            }
            let space = &self.spaces[self.active];
            if self.panel.is_some() || self.welcome.is_some() || space.page != Page::Chat {
                return None;
            }
            let chat = self.focused_chat(window, cx);
            if self.popped(&chat) {
                return None;
            }
            Some(chat.read(cx).progress(&space.project.name(), reading))
        })
    }
}

fn setting(title: &'static str, description: &'static str, controls: Div) -> Stateful<Div> {
    div()
        .id(title)
        .role(Role::Group)
        .aria_label(title)
        .aria_description(description)
        .flex()
        .flex_col()
        .gap(px(9.))
        .child(div().font_weight(FontWeight::MEDIUM).child(title))
        .child(
            div()
                .max_w(px(570.))
                .text_size(px(13.))
                .text_color(ui::MUTED)
                .child(description),
        )
        .child(controls)
}

#[cfg(test)]
pub(super) mod tests;
