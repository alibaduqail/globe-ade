//! Pasted, dropped and chosen files are copied before the draft can leave.
//! Only an explicit path paste inserts the source of an external document.
use super::{Catalog, Chat, Model};
use crate::{
    accounts::Provider,
    files,
    pictures::{self, Origin},
    ui,
};
use globe_core::{
    runtime::{InteractionMode, Own, Permissions},
    session::{
        Picture,
        attachments::{Budget, MAX_FILES},
    },
};
use globe_engine::thread::{Action, Message, Thread, WorkspaceChoice};
use gpui::{prelude::*, *};
use std::path::PathBuf;

/// More than this goes to a file. The composer lays out all its lines each time, and a
/// log of 16,000 lines froze the window for minutes. The agent can search in a file, too.
const LONG: (usize, usize) = (1_000, 64 << 10);

fn too_long(text: &str) -> bool {
    text.len() > LONG.1 || text.lines().count() > LONG.0
}

#[derive(Clone, Copy, PartialEq)]
enum Documents {
    Copy,
    Mention,
}

struct PendingSend {
    send: fn(Message) -> Action,
    draft: Message,
    settings: SendSettings,
}

#[derive(PartialEq)]
struct SendSettings {
    model: Model,
    effort: Option<String>,
    permissions: Permissions,
    interaction: InteractionMode,
    workspace: WorkspaceChoice,
    instructions: Option<bool>,
    own: Own,
}

/// The pictures in the composer.
#[derive(Default)]
pub(super) struct Pictures {
    pub list: Vec<Picture>,
    /// How many are still being made ready.
    adding: usize,
    waiting: Vec<Origin>,
    /// The in-flight size check can still need files removed from the draft.
    discard_after_check: Vec<Picture>,
    /// Only the draft the user submitted can leave when the files arrive.
    then: Option<Box<PendingSend>>,
    /// How many long texts are on their way into a file.
    texts: usize,
    /// The user pressed Enter to answer a request with one of them.
    submits: bool,
    /// Why one isn't here.
    note: Option<String>,
}

impl Pictures {
    pub(super) fn adding(&self) -> bool {
        self.adding > 0
    }

    pub(super) fn sending(&self) -> bool {
        self.then.is_some()
    }

    pub(super) fn check_draft(&mut self, draft: &Message) {
        self.then.take_if(|pending| pending.draft != *draft);
    }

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

fn file_paths(item: &ClipboardItem) -> Option<&[PathBuf]> {
    item.entries().iter().find_map(|entry| match entry {
        ClipboardEntry::ExternalPaths(paths) => Some(paths.paths()),
        _ => None,
    })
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
    pub(crate) fn draft_focused(&self, window: &Window, cx: &App) -> bool {
        self.draft_field()
            .is_some_and(|field| field.focus_handle(cx).is_focused(window))
    }

    pub(crate) fn stash_draft(&self, cx: &App) -> Result<Message, &'static str> {
        if self.asked.is_some() || self.thread.request_id().is_some() {
            return Err("Finish answering the agent before using the prompt stash.");
        }
        if self.pictures.adding != 0 {
            return Err("Wait for the attachments to finish before using the prompt stash.");
        }
        let draft = self.draft_message(cx);
        if self.outgoing.is_some()
            || self.rewriting.is_some()
            || self.thread.read(|t| t.record().draft_message() != draft)
        {
            return Err("Wait for the current draft to finish updating.");
        }
        Ok(draft)
    }

    pub(crate) fn replace_stash_draft(
        &mut self,
        message: Message,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.recalled = None;
        self.pictures.note = None;
        self.set_draft(message, window, cx);
        self.reply_to = None;
        self.save(cx);
    }

    pub(crate) fn stash_note(&mut self, why: impl Into<String>, cx: &mut Context<Self>) {
        self.pictures.note = Some(why.into());
        cx.notify();
    }

    pub(super) fn paste_file_paths(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(item) = cx.read_from_clipboard()
            && let Some(paths) = file_paths(&item)
        {
            self.add_paths(paths, Documents::Mention, window, cx);
            return;
        }
        self.pictures.note = Some("Copy files first to paste their paths.".into());
        cx.notify();
    }

    pub(super) fn attach(
        &mut self,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add_paths(paths, Documents::Copy, window, cx);
    }

    fn add_paths(
        &mut self,
        paths: &[PathBuf],
        documents: Documents,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        self.pictures.then = None;
        if paths.len() > MAX_FILES {
            self.pictures.note = Some(pictures::LIMIT.into());
            cx.notify();
            return;
        }
        self.pictures.note = None;
        let folder = self.working_directory();
        let mut found = Vec::new();
        let mut mentions = Vec::new();
        for path in paths {
            let inside = path
                .strip_prefix(&folder)
                .ok()
                .filter(|p| !p.as_os_str().is_empty());
            let image = pictures::named(path);
            if image || documents == Documents::Copy {
                found.push(Origin::File(path.clone()));
            }
            // A workspace image keeps its editable mention alongside the preview.
            if image {
                mentions.extend(inside.map(files::mention));
            } else if documents == Documents::Mention {
                mentions.push(files::mention(inside.unwrap_or(path)));
            }
        }
        if !found.is_empty() && !self.add_pictures(found, window, cx) {
            return;
        }
        if !mentions.is_empty() {
            self.append_draft(&mentions.join(" "), window, cx);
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
        // A copied file also offers its name as text, so it comes first.
        if let Some(paths) = file_paths(item) {
            self.attach(paths, window, cx);
            return true;
        }
        if let Some(text) = item.text().filter(|text| too_long(text)) {
            self.add_long(text, window, cx);
            return true;
        }
        let Some(picture) = copied(item) else {
            return false;
        };
        self.add_pictures(vec![Origin::Copied(picture)], window, cx);
        true
    }

    /// The field of a waiting message takes words alone, and not too many. It says so.
    pub(super) fn refuse_paste(&mut self, item: &ClipboardItem, cx: &mut Context<Self>) -> bool {
        let why = if copied(item).is_some() || file_paths(item).is_some() {
            "A queued message can’t take another attachment. Remove it, then write it again."
        } else if item.text().is_some_and(|text| too_long(&text)) {
            "That is too long for a waiting message. Remove it, then write it again."
        } else {
            return false;
        };
        self.pictures.note = Some(why.into());
        cx.notify();
        true
    }

    /// Saves a long text beside the thread, and names the file in the message.
    fn add_long(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.pictures.then = None;
        self.pictures.note = None;
        self.pictures.adding += 1;
        self.pictures.texts += 1;
        cx.notify();
        let thread = self.thread.clone();
        let saved = cx.background_spawn(async move {
            let lines = text.lines().count();
            thread.save_pasted(&text).map(|path| (path, lines))
        });
        cx.spawn_in(window, async move |this, cx| {
            let saved = saved.await;
            let _ = this.update_in(cx, |chat, window, cx| {
                chat.pictures.adding -= 1;
                chat.pictures.texts -= 1;
                match saved {
                    Ok((path, lines)) => {
                        // Only this paste's own mention can change the submitted text.
                        let draft = chat.draft(window, cx);
                        chat.pictures
                            .then
                            .take_if(|pending| pending.draft.text != draft.read(cx).value());
                        chat.append_draft(&files::mention(&path), window, cx);
                        if let Some(pending) = &mut chat.pictures.then {
                            pending.draft.text = draft.read(cx).value().into();
                        }
                        chat.pictures.note = Some(match lines {
                            1 => "What you pasted is a file now, because it is so long.".into(),
                            _ => format!(
                                "What you pasted is a file now, because it has {} lines.",
                                files::count(lines)
                            ),
                        });
                    }
                    Err(why) => {
                        chat.pictures.note =
                            Some(format!("What you pasted is too long to add here. {why}"));
                        chat.pictures.then = None;
                        chat.pictures.submits = false;
                    }
                }
                chat.all_here(window, cx);
                if chat.pictures.texts == 0 && std::mem::take(&mut chat.pictures.submits) {
                    chat.submit(window, cx);
                }
            });
        })
        .detach();
    }

    /// Asks for files, for people who can't drag one.
    pub(crate) fn choose_pictures(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
                    let why = "Couldn’t open the file picker. Paste or drop the file instead.";
                    chat.pictures.note = Some(why.into());
                    cx.notify();
                }
                Ok(Ok(None)) | Err(_) => {}
            });
        })
        .detach();
    }

    pub(crate) fn add_pictures(
        &mut self,
        found: Vec<Origin>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if found.is_empty() {
            return false;
        }
        self.pictures.then = None;
        self.prepare_pictures(found, window, cx)
    }

    fn prepare_pictures(
        &mut self,
        found: Vec<Origin>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        cx.notify();
        let pending = self.pictures.adding - self.pictures.texts;
        if found.len() > MAX_FILES.saturating_sub(self.pictures.list.len() + pending) {
            self.pictures.note = Some(pictures::LIMIT.into());
            self.pictures.then = None;
            return false;
        }
        let Some(folder) = self.thread.read(Thread::pictures_folder) else {
            self.pictures.note = Some("Globe can’t save files here, so it can’t add one.".into());
            self.pictures.then = None;
            return false;
        };
        self.pictures.note = None;
        self.pictures.adding += found.len();
        if pending > 0 {
            self.pictures.waiting.extend(found);
            return true;
        }
        let existing = self.pictures.list.clone();
        let thread = self.thread.clone();
        let ready = cx.background_spawn(async move {
            let mut budget = Budget::stored(&existing, &folder);
            found
                .into_iter()
                .map(|origin| {
                    let budget = budget
                        .as_mut()
                        .ok_or("Remove the missing or oversized attachment first.")?;
                    let pictures::Prepared { picture, data, .. } = pictures::prepare(origin)?;
                    if !budget.add(picture.document.is_none(), data.len()) {
                        return Err(pictures::LIMIT.into());
                    }
                    if picture.document.is_some() {
                        thread.save_document(&picture, &data)?;
                    } else {
                        thread.save_picture(&picture.file, data)?;
                    }
                    Ok(picture)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn_in(window, async move |this, cx| {
            let ready = ready.await;
            let _ = this.update_in(cx, |chat, window, cx| chat.added(ready, window, cx));
        })
        .detach();
        true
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
                Ok(picture) => {
                    if let Some(pending) = &mut self.pictures.then {
                        pending.draft.pictures.push(picture.clone());
                    }
                    self.pictures.list.push(picture);
                }
                Err(why) => {
                    self.pictures.note = Some(why);
                    // The words may be about this one.
                    self.pictures.then = None;
                }
            }
        }
        let waiting = std::mem::take(&mut self.pictures.waiting);
        if !waiting.is_empty() {
            self.pictures.adding -= waiting.len();
            let note = self.pictures.note.take();
            self.prepare_pictures(waiting, window, cx);
            self.pictures.note = self.pictures.note.take().or(note);
        }
        self.all_here(window, cx);
    }

    /// Sends what the user wanted to send, once nothing is on its way into it.
    fn all_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.keep_draft(cx);
        if self.pictures.adding() {
            return;
        }
        for gone in self.pictures.discard_after_check.drain(..) {
            let _ = self.thread.desk(Action::Discard(gone));
        }
        if let Some(pending) = self.pictures.then.take()
            && pending.settings == self.send_settings(cx)
        {
            self.hold();
            if !self.local_command(window, cx) {
                let _ = self.send_draft(window, cx, pending.send);
            }
        }
        cx.notify();
    }

    /// The same for an answer, which waits only for texts.
    pub(super) fn waits_for_text(&mut self) -> bool {
        self.pictures.submits = self.pictures.texts > 0;
        self.pictures.submits
    }

    fn send_settings(&self, cx: &App) -> SendSettings {
        self.thread.read(|thread| {
            let record = thread.record();
            SendSettings {
                model: thread.choice().clone(),
                effort: record.effort.clone(),
                permissions: record.permissions,
                interaction: record.interaction,
                workspace: thread.workspace_choice(),
                instructions: thread.instructions(),
                own: match thread.choice().provider {
                    Provider::Claude => cx.global::<Catalog>().own(),
                    Provider::Codex | Provider::Acp => Own::default(),
                },
            }
        })
    }

    pub(super) fn check_send_settings(&mut self, cx: &App) {
        if let Some(pending) = &self.pictures.then
            && pending.settings != self.send_settings(cx)
        {
            self.pictures.then = None;
        }
    }

    /// A prompt sent right after a paste goes out with the picture, as soon as
    /// that is ready.
    pub(super) fn waits_for_pictures(&mut self, send: fn(Message) -> Action, cx: &App) -> bool {
        self.pictures.then = self.pictures.adding().then(|| {
            Box::new(PendingSend {
                send,
                draft: self.draft_message(cx),
                settings: self.send_settings(cx),
            })
        });
        self.pictures.sending()
    }

    fn remove_picture(&mut self, file: &str, window: &mut Window, cx: &mut Context<Self>) {
        let mut list = self.pictures.list.iter();
        if let Some(at) = list.position(|picture| picture.file == file) {
            let gone = self.pictures.list.remove(at);
            self.pictures.note = None;
            self.keep_draft(cx);
            if self.pictures.adding > self.pictures.texts {
                self.pictures.discard_after_check.push(gone);
            } else {
                let _ = self.thread.desk(Action::Discard(gone));
            }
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
                            .aria_label("Attachments for the next message")
                            .flex()
                            .flex_wrap()
                            .max_h(px(145.))
                            .overflow_y_scroll()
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
                        "These attachments stay with your next message. Use the question’s attachment button to add files to an answer.";
                    bar.child(line(says.into(), ui::MUTED))
                }),
        )
    }
}
