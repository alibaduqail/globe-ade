//! The button that opens the space's threads beside the chat. The shell owns
//! that panel.
use super::{Chat, view::button};
use crate::press::{Fixed, Press};
use gpui::{prelude::*, *};

/// Whether the panel is open in the active space. Without a message board
/// nobody sets it, and there is no button.
#[derive(PartialEq)]
pub(crate) struct ThreadsPanel(pub bool);
impl Global for ThreadsPanel {}

/// The user wants the panel opened or closed.
pub(crate) struct ToggleThreads;
impl EventEmitter<ToggleThreads> for Chat {}

/// The user made the project a Git repository while it was open, which the host
/// has to know before it gives a task a branch.
pub(crate) struct FoundRepository;
impl EventEmitter<FoundRepository> for Chat {}

impl Chat {
    pub(super) fn threads_button(cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let open = cx.try_global::<ThreadsPanel>()?.0;
        let button = button("threads", "Threads")
            .role(Role::Button)
            .aria_label("Threads")
            .aria_expanded(open)
            .when(open, |button| button.bg(rgba(0xffffff26)))
            .acts_on(Fixed)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(ToggleThreads)));
        Some(button)
    }
}
