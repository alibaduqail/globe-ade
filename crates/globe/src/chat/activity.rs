//! Device preferences for the transcript and the open window's screen reader.
use super::again::Reply;
use globe_core::session::{BlockId, Turn, TurnState};
use gpui::{App, Global};
use serde::{Deserialize, Serialize};

mod reader;
pub(crate) use reader::{Progress, Reading, announce};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ToolCalls {
    #[default]
    ShowAll,
    HideSuccessful,
    HideAll,
    Zen,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Announcements {
    #[default]
    Status,
    Messages,
    Everything,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Preferences {
    #[serde(rename = "toolCallVisibility")]
    pub(crate) calls: ToolCalls,
    #[serde(rename = "screenReaderAnnouncements")]
    pub(crate) announcements: Announcements,
    #[serde(rename = "screenReaderWindowTitle")]
    pub(crate) window_title: bool,
    #[serde(rename = "sideThreadOpenTarget")]
    pub(crate) side_thread_open_target: super::side_chat::OpenTarget,
}

impl Global for Preferences {}

impl Preferences {
    pub(crate) fn get(cx: &App) -> Self {
        cx.try_global::<Self>().copied().unwrap_or_default()
    }
}

impl ToolCalls {
    pub(crate) fn for_display(self, finding: bool) -> Self {
        match self {
            Self::Zen if finding => Self::HideAll,
            mode => mode,
        }
    }

    pub(crate) fn hidden(self) -> bool {
        matches!(self, Self::HideAll | Self::Zen)
    }

    pub(crate) fn final_reply(self, turn: &Turn) -> Option<BlockId> {
        if self == Self::Zen && matches!(turn.state, TurnState::Finished(_)) {
            Reply::last_text(turn)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests;
