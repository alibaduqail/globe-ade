//! Files that are pasted or dropped into the composer. They go in as paths.
use super::Chat;
use crate::files;
use globe_engine::thread::Action;
use gpui::{
    App, ClipboardEntry, ClipboardItem, Context, DragMoveEvent, ExternalPaths, PlatformInput,
    Window,
};
use std::path::PathBuf;

const NO_PICTURES: &str = "Globe can’t take a copied picture yet. Save it as a file, then drop \
    the file here. The agent can open it.";

/// After typing, GPUI takes nothing to be under the pointer until the mouse
/// moves, and a file dragged in from another app doesn't count as that. Without
/// this the drop would do nothing.
pub(super) fn feel(drag: &DragMoveEvent<ExternalPaths>, window: &mut Window, cx: &mut App) {
    let moved = drag.event.clone();
    window.defer(cx, |window, cx| {
        if window.last_input_was_keyboard() {
            window.dispatch_event(PlatformInput::MouseMove(moved), cx);
        }
    });
}

impl Chat {
    /// Inserts the path of each file. One in the project goes by its place there.
    pub(super) fn attach(
        &mut self,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        let folder = self.working_directory();
        let mentions = paths.iter().map(|path| {
            let inside = path.strip_prefix(&folder);
            let inside = inside.ok().filter(|path| !path.as_os_str().is_empty());
            files::mention(inside.unwrap_or(path))
        });
        let mentions: Vec<_> = mentions.collect();
        self.append_draft(&mentions.join(" "), window, cx);
        self.focus_draft(window, cx);
        cx.notify();
    }

    /// Takes what is no text. Returns whether it did, and otherwise the composer
    /// pastes the text.
    pub(super) fn paste(
        &mut self,
        item: &ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // A copied file also offers its name as text, so it comes first.
        for entry in item.entries() {
            if let ClipboardEntry::ExternalPaths(paths) = entry {
                self.attach(paths.paths(), window, cx);
                return true;
            }
        }
        let picture = |entry: &ClipboardEntry| matches!(entry, ClipboardEntry::Image(_));
        let text = item.text().is_some_and(|text| !text.is_empty());
        if text || !item.entries().iter().any(picture) {
            return false;
        }
        let _ = self.thread.desk(Action::Report(NO_PICTURES.into()));
        cx.notify();
        true
    }
}
