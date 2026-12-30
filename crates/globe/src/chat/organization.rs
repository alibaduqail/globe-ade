//! The title menu, sidebar and command bar offer the same thread actions.
use super::{Chat, Closing, Shelved, Summary};
use crate::history::{Visibility, millis};
use globe_core::thread_group::ThreadGroup;
use globe_engine::thread::{Action, Done};
use gpui::{App, Context, EventEmitter, Window};
use std::time::SystemTime;

pub(crate) struct ChooseTopic;
impl EventEmitter<ChooseTopic> for Chat {}

#[derive(Clone, Copy)]
pub(crate) struct Choice {
    pub id: &'static str,
    pub title: &'static str,
    pub act: fn(&mut Chat, &mut Window, &mut Context<Chat>),
}

pub(crate) fn choices(
    chat: &Chat,
    summary: &Summary,
    cx: &App,
) -> impl Iterator<Item = Choice> + use<> {
    let snooze = summary.can_snooze;
    [
        (
            chat.can_choose_topic(summary),
            Choice {
                id: "thread-topic",
                title: if summary.group.is_some() {
                    "Show topic…"
                } else {
                    "Add to topic…"
                },
                act: |_, _, cx| cx.emit(ChooseTopic),
            },
        ),
        (
            snooze,
            Choice {
                id: "snooze-hour",
                title: "Snooze for 1 hour",
                act: |chat, _, cx| chat.snooze(Some(1), cx),
            },
        ),
        (
            snooze,
            Choice {
                id: "snooze-day",
                title: "Snooze for 24 hours",
                act: |chat, _, cx| chat.snooze(Some(24), cx),
            },
        ),
        (
            snooze,
            Choice {
                id: "snooze-indefinitely",
                title: "Snooze indefinitely",
                act: |chat, _, cx| chat.snooze(None, cx),
            },
        ),
        (
            summary.visibility.snoozed(),
            Choice {
                id: "wake-thread",
                title: "Wake thread",
                act: |chat, _, cx| {
                    chat.organize(Action::Wake, cx);
                },
            },
        ),
        (
            summary.can_archive && !chat.tools.at_work(cx),
            Choice {
                id: "archive-thread",
                title: "Archive thread",
                act: |chat, _, cx| {
                    chat.organize(Action::Archive, cx);
                },
            },
        ),
    ]
    .into_iter()
    .filter_map(|(show, choice)| show.then_some(choice))
}

impl Chat {
    pub(crate) fn can_choose_topic(&self, summary: &Summary) -> bool {
        self.thread.engine().thread_groups_enabled()
            && (summary.open() || summary.visibility.snoozed() && summary.group.is_some())
            && !self.detached
            && !self.on_board()
            && !matches!(summary.state, super::State::Preparing(_))
    }

    pub(crate) fn follow_topic_change(&mut self, cx: &mut Context<Self>) {
        self.follow_quiet(cx);
        if self.summary().visibility.snoozed() {
            cx.emit(Shelved);
        }
    }

    pub(crate) fn set_topic(
        &mut self,
        expected: Option<ThreadGroup>,
        group: Option<ThreadGroup>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.thread.engine().thread_groups_enabled() {
            return false;
        }
        if self.organize(Action::SetGroup { expected, group }, cx) {
            return true;
        }
        self.stash_note(
            "Couldn’t change the topic. Check the thread and try again.",
            cx,
        );
        false
    }

    fn snooze(&mut self, hours: Option<u64>, cx: &mut Context<Self>) {
        let until_ms = hours.map(|h| millis(SystemTime::now()).saturating_add(h * 3_600_000));
        self.organize(Action::Snooze { until_ms }, cx);
    }

    pub fn restore(&mut self, cx: &mut Context<Self>) -> bool {
        let action = match self.summary().visibility {
            Visibility::Snoozed { .. } => Action::Wake,
            Visibility::Archived => Action::Unarchive,
            Visibility::Visible => return false,
        };
        self.organize(action, cx)
    }

    pub(super) fn organize(&mut self, action: Action, cx: &mut Context<Self>) -> bool {
        if matches!(action, Action::Archive) && self.tools.at_work(cx) {
            return false;
        }
        let closing = matches!(action, Action::Archive | Action::Snooze { .. })
            || (action == Action::ToggleSettled && !self.thread.settled());
        if self.thread.desk(action) != Ok(Done::Yes) {
            return false;
        }
        if closing {
            cx.emit(Closing);
        }
        self.follow_quiet(cx);
        if closing {
            cx.emit(Shelved);
        }
        true
    }
}
