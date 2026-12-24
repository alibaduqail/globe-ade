//! "Skip for now" leaves the first chat in a folder of Globe's own. An empty
//! thread there says so and offers a project.
use super::{Chat, view::button};
use crate::press::{Fixed, Press};
use gpui::{prelude::*, *};
use std::path::PathBuf;

/// The folder Globe made for someone who had not chosen a project.
pub(crate) struct Scratch(pub PathBuf);
impl Global for Scratch {}

/// The user wants to open a project, which the shell does.
pub(crate) struct OpenProject;
impl EventEmitter<OpenProject> for Chat {}

impl Chat {
    pub(super) fn in_scratch(&self, cx: &App) -> bool {
        cx.try_global::<Scratch>()
            .is_some_and(|scratch| scratch.0 == self.working_directory())
    }

    pub(super) fn open_project_button(&self, cx: &mut Context<Self>) -> Div {
        div().flex().child(
            button("scratch-open", "Open a project folder…")
                .role(Role::Button)
                .aria_label("Open a project folder…")
                .font_weight(FontWeight::SEMIBOLD)
                .bg(rgb(0xd5cafc))
                .text_color(rgb(0x231b34))
                .acts_on(Fixed)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(OpenProject))),
        )
    }
}
