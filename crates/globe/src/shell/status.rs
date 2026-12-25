//! The marks that say what a thread or a space is doing.
use super::{Shell, Space};
use crate::{
    chat::{State, Summary, color},
    motion::reduce_motion,
};
use gpui::{prelude::*, *};
use std::time::Duration;

/// The first one wins when a space has several.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Mark {
    Waiting,
    Running,
    Failed,
    Done,
    Stopped,
    Draft,
}

impl Mark {
    /// A thread whose last reply the user has seen has nothing to report.
    pub fn of(chat: &Summary) -> Option<Self> {
        Some(match chat.state {
            State::Waiting => Self::Waiting,
            State::Preparing(_) | State::Running | State::Stopping => Self::Running,
            State::Error | State::Failed => Self::Failed,
            State::Done if chat.unread => Self::Done,
            State::Done => return None,
            State::Stopped => Self::Stopped,
            State::Draft => Self::Draft,
            State::New => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Waiting => "Needs you",
            Self::Running => "Running",
            Self::Failed => "Failed",
            Self::Done => "Finished",
            Self::Stopped => "Stopped",
            Self::Draft => "Draft",
        }
    }

    /// `known` says that it is so now. What was so last neither moves nor glows.
    pub fn icon(self, edge: Pixels, known: bool, cx: &App) -> Svg {
        let (art, color): (&[u8], _) = match self {
            Self::Waiting => (
                include_bytes!("../../../../assets/status/waiting.svg"),
                color(State::Waiting),
            ),
            Self::Running => (
                include_bytes!("../../../../assets/status/running.svg"),
                color(State::Running),
            ),
            Self::Failed => (
                include_bytes!("../../../../assets/status/failed.svg"),
                color(State::Failed),
            ),
            Self::Done => (
                include_bytes!("../../../../assets/status/done.svg"),
                color(State::Done),
            ),
            Self::Stopped => (
                include_bytes!("../../../../assets/status/stopped.svg"),
                color(State::Stopped),
            ),
            Self::Draft => (
                include_bytes!("../../../../assets/status/draft.svg"),
                color(State::Draft),
            ),
        };
        let icon = svg()
            .data(art)
            .size(edge)
            .flex_shrink_0()
            .text_color(rgb(color))
            .when(!known, |icon| icon.opacity(0.45));
        if self != Self::Running || !known || reduce_motion(cx) {
            return icon;
        }
        // GPUI turns the icon in the finished frame, so nothing draws again.
        icon.with_timed_transformation(
            TimedTransformation::rotation(Duration::from_millis(2400), Default::default())
                .with_max_fps(30.),
        )
    }
}

impl Shell {
    /// What a list of spaces shows for one of them. The thread list already
    /// marks the finished threads of the space on screen.
    pub(super) fn space_mark(&self, index: usize, cx: &App) -> Option<Mark> {
        let mark = self.spaces[index].mark(cx);
        mark.filter(|&mark| index != self.active || mark < Mark::Done)
    }
}

impl Space {
    /// The most urgent thing going on in the space, if anything is.
    pub(super) fn mark(&self, cx: &App) -> Option<Mark> {
        let mark = |chat: Summary| {
            let shown = !chat.archived && (chat.busy || chat.unread);
            shown.then(|| Mark::of(&chat)).flatten()
        };
        self.threads
            .iter()
            .filter_map(|thread| thread.read(cx).with_summary(mark))
            .min()
    }
}
