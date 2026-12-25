//! What is pasted, dropped or chosen for the composer. A picture goes along with
//! the prompt, and any other file goes in as its path.
use super::Chat;
use crate::{
    files,
    pictures::{self, MOST, Origin},
    ui,
};
use globe_core::session::Picture;
use globe_engine::thread::{Action, Message, Thread};
use gpui::{prelude::*, *};
use std::path::PathBuf;

/// The pictures in the composer.
#[derive(Default)]
pub(super) struct Pictures {
    pub list: Vec<Picture>,
    /// How many are still being made ready.
    adding: usize,
    /// What the user pressed meanwhile. It happens once all of them are here.
    then: Option<fn(Message) -> Action>,
    /// Why one isn't here.
    note: Option<String>,
}

impl Pictures {
    #[cfg(test)]
    pub fn note(&self) -> Option<&str> {
        self.note.as_deref()
    }

    /// The agent gets them with their prompt.
    pub fn leave(&mut self) {
        self.list.clear();
        self.note = None;
    }
}

/// A copied picture, unless there is text to paste with it.
fn copied(item: &ClipboardItem) -> Option<Vec<u8>> {
    if item.text().is_some_and(|text| !text.is_empty()) {
        return None;
    }
    item.entries().iter().find_map(|entry| match entry {
        ClipboardEntry::Image(picture) => Some(picture.bytes.clone()),
        _ => None,
    })
}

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
    /// Adds each file. One in the project goes by its place there, also when it
    /// is a picture, because the agent may have to work on the file itself.
    pub(super) fn attach(
        &mut self,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() || !self.has_folder() {
            return;
        }
        let folder = self.working_directory();
        let mut found = Vec::new();
        let mentions = paths.iter().filter_map(|path| {
            let inside = path.strip_prefix(&folder).ok();
            let inside = inside.filter(|path| !path.as_os_str().is_empty());
            if pictures::named(path) {
                found.push(Origin::File(path.clone()));
                return inside.map(files::mention);
            }
            Some(files::mention(inside.unwrap_or(path)))
        });
        let mentions: Vec<_> = mentions.collect();
        if !mentions.is_empty() {
            self.append_draft(&mentions.join(" "), window, cx);
        }
        if !found.is_empty() {
            self.add_pictures(found, window, cx);
        }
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
        if !self.has_folder() {
            return false;
        }
        // A copied file also offers its name as text, so it comes first.
        for entry in item.entries() {
            if let ClipboardEntry::ExternalPaths(paths) = entry {
                self.attach(paths.paths(), window, cx);
                return true;
            }
        }
        let Some(picture) = copied(item) else {
            return false;
        };
        self.add_pictures(vec![Origin::Copied(picture)], window, cx);
        true
    }

    /// The field of a waiting message takes words alone, and says so.
    pub(super) fn refuse_picture(&mut self, item: &ClipboardItem, cx: &mut Context<Self>) -> bool {
        let refused = copied(item).is_some();
        if refused {
            let why =
                "A waiting message can’t take another picture. Remove it, then write it again.";
            self.pictures.note = Some(why.into());
            cx.notify();
        }
        refused
    }

    /// Asks for files, for people who can't drag one.
    pub(crate) fn choose_pictures(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.has_folder() {
            return;
        }
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Add".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let chosen = chosen.await;
            let _ = this.update_in(cx, |chat, window, cx| match chosen {
                Ok(Ok(Some(paths))) => chat.attach(&paths, window, cx),
                Ok(Err(_)) => {
                    let why = "Couldn’t open the file picker. Paste or drop the picture instead.";
                    chat.pictures.note = Some(why.into());
                    cx.notify();
                }
                Ok(Ok(None)) | Err(_) => {}
            });
        })
        .detach();
    }

    fn add_pictures(
        &mut self,
        mut found: Vec<Origin>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        let room = MOST.saturating_sub(self.pictures.list.len() + self.pictures.adding);
        self.pictures.note = (found.len() > room)
            .then(|| format!("A message can have {MOST} pictures. The rest were left out."));
        found.truncate(room);
        if found.is_empty() {
            return;
        }
        if self.thread.read(Thread::pictures_folder).is_none() {
            self.pictures.note = Some("Globe can’t save files here, so it can’t add one.".into());
            return;
        }
        self.pictures.adding += found.len();
        let thread = self.thread.clone();
        let ready = cx.background_spawn(async move {
            // One after another, because each may take a lot of memory.
            let ready = found
                .into_iter()
                .map(|origin| pictures::add(origin, |file, data| thread.save_picture(file, data)));
            ready.collect::<Vec<_>>()
        });
        cx.spawn_in(window, async move |this, cx| {
            let ready = ready.await;
            let _ = this.update_in(cx, |chat, window, cx| chat.added(ready, window, cx));
        })
        .detach();
    }

    fn added(
        &mut self,
        ready: Vec<Result<Picture, String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pictures.adding -= ready.len();
        for picture in ready {
            match picture {
                Ok(picture) => self.pictures.list.push(picture),
                Err(why) => {
                    self.pictures.note = Some(why);
                    // The words may be about this one.
                    self.pictures.then = None;
                }
            }
        }
        self.keep_draft(cx);
        if self.pictures.adding == 0
            && let Some(send) = self.pictures.then.take()
        {
            self.hold();
            let _ = self.send_draft(window, cx, send);
        }
        cx.notify();
    }

    /// A prompt sent right after a paste goes out with the picture, as soon as
    /// that is ready.
    pub(super) fn waits_for_pictures(&mut self, send: fn(Message) -> Action) -> bool {
        let waits = self.pictures.adding > 0;
        self.pictures.then = waits.then_some(send);
        waits
    }

    fn remove_picture(&mut self, file: &str, window: &mut Window, cx: &mut Context<Self>) {
        let mut list = self.pictures.list.iter();
        if let Some(at) = list.position(|picture| picture.file == file) {
            let gone = self.pictures.list.remove(at);
            self.pictures.note = None;
            self.keep_draft(cx);
            let _ = self.thread.desk(Action::Discard(gone));
            self.focus_draft(window, cx);
            cx.notify();
        }
    }

    /// The pictures that go with the next prompt, above its words.
    pub(super) fn pictures_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let Pictures {
            list, adding, note, ..
        } = &self.pictures;
        if list.is_empty() && *adding == 0 && note.is_none() {
            return None;
        }
        let folder = self.thread.read(Thread::pictures_folder);
        let folder = folder.unwrap_or_default();
        let tiles = list.iter().enumerate().map(|(at, picture)| {
            let remove = cx.listener(|this, file: &String, w, cx| this.remove_picture(file, w, cx));
            pictures::waiting(at, list.len(), picture, &folder, remove)
        });
        let answers = !list.is_empty() && self.replying_to(cx).is_some();
        let line = |text: SharedString, color| {
            let line = div().text_size(px(12.)).text_color(color);
            line.child(text)
        };
        Some(
            div()
                .debug_selector(|| "pictures-bar".into())
                // In line with the words below.
                .pl(px(9.))
                .flex()
                .flex_col()
                .flex_shrink_0()
                .gap(px(7.))
                .when(!list.is_empty() || *adding > 0, |bar| {
                    bar.child(
                        div()
                            .id("pictures")
                            .role(Role::List)
                            .aria_label("Pictures for the next message")
                            .flex()
                            .flex_wrap()
                            // The buttons stick out of the corners.
                            .pt(px(7.))
                            .gap(px(12.))
                            .children(tiles)
                            .when(*adding > 0, |tiles| {
                                tiles.child(
                                    div()
                                        .h(px(56.))
                                        .flex()
                                        .items_center()
                                        .child(line("Adding…".into(), ui::MUTED)),
                                )
                            }),
                    )
                })
                .children(note.clone().map(|note| line(note.into(), ui::WARNING)))
                .when(answers, |bar| {
                    let says =
                        "An answer has no room for pictures. They stay for your next message.";
                    bar.child(line(says.into(), ui::MUTED))
                }),
        )
    }
}
