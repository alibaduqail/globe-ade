//! The local composer is the only way into the stash. No server or agent sees
//! these prompts. Restoring edits the composer and never submits it.
use super::Shell;
use crate::{chat::Chat, palette::Entry, usage};
use globe_engine::{
    engine::ThreadHandle,
    thread::{Message, Thread},
};
use gpui::{App, AppContext, Context, Entity, Window, actions};
use std::io;
use storage::{Preview, Stash};
use uuid::Uuid;

mod storage;

actions!(globe, [StashPrompt]);

#[derive(Clone, Copy)]
pub(super) enum Mode {
    Restore,
    Remove,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Restore => "Restore a stashed prompt",
            Self::Remove => "Remove a stashed prompt permanently",
        }
    }

    fn item(self, entry: Preview, cx: &App) -> (Entry, Request) {
        let mut detail = match self {
            Self::Restore => "Restore".to_owned(),
            Self::Remove => "Remove permanently".to_owned(),
        };
        if let Some(attachments) = entry.attachments {
            detail.push_str(&format!(" · {attachments}"));
        }
        if let Some(when) = usage::when(entry.when, cx) {
            detail.push_str(&format!(" · Saved {when}"));
        }
        (
            Entry {
                title: entry.title,
                detail,
            },
            Request::Pick(self, entry.id),
        )
    }
}

#[derive(Clone, Copy)]
pub(super) enum Request {
    Shortcut,
    Browse(Mode),
    Pick(Mode, Uuid),
}

enum Ready {
    Saved,
    Menu(Mode, Vec<Preview>),
    Restore(Uuid, Message),
    Removed,
}

impl Request {
    fn prepare(self, stash: &Stash, draft: &Message, thread: &ThreadHandle) -> io::Result<Ready> {
        match self {
            Self::Shortcut if !draft.is_blank() => {
                let folder = thread.read(Thread::pictures_folder);
                stash.save(draft, folder.as_deref())?;
                Ok(Ready::Saved)
            }
            Self::Pick(Mode::Restore, id) => {
                let message = stash.restore(id, thread, &draft.pictures)?;
                Ok(Ready::Restore(id, message))
            }
            Self::Pick(Mode::Remove, id) => {
                stash.remove(id)?;
                Ok(Ready::Removed)
            }
            Self::Shortcut | Self::Browse(_) => {
                let items = stash.list()?;
                let mode = match (self, items.as_slice()) {
                    (_, []) => return Err(io::Error::other("The prompt stash is empty.")),
                    (Self::Shortcut, [only]) => {
                        return Self::Pick(Mode::Restore, only.id).prepare(stash, draft, thread);
                    }
                    (Self::Browse(mode), _) => mode,
                    _ => Mode::Restore,
                };
                Ok(Ready::Menu(mode, items))
            }
        }
    }
}

impl Shell {
    fn stash_target(&self, chat: &Entity<Chat>, window: &Window, cx: &App) -> bool {
        self.server_view().is_none()
            && self.panel.is_none()
            && self.question.is_none()
            && !self.overlaid()
            && self.chat_in_front(window, cx).as_ref() == Some(chat)
            && chat.read(cx).draft_focused(window, cx)
    }

    pub(super) fn prompt_stash(
        &mut self,
        chat: Entity<Chat>,
        request: Request,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.stash.is_some() || !self.stash_target(&chat, window, cx) {
            return;
        }
        let before = match chat.read(cx).stash_draft(cx) {
            Ok(draft) => draft,
            Err(why) => return chat.update(cx, |chat, cx| chat.stash_note(why, cx)),
        };
        let Some(preferences) = self.preferences.clone() else {
            return chat.update(cx, |chat, cx| {
                chat.stash_note("The prompt stash needs a local Globe profile.", cx)
            });
        };
        let Some(thread) = self.engine.thread(chat.read(cx).id()) else {
            return;
        };
        let draft = before.clone();
        let target = thread.clone();
        let job = cx.background_spawn(async move {
            let stash = Stash::open(&preferences)?;
            let ready = request.prepare(&stash, &draft, &target)?;
            Ok::<_, io::Error>((stash, ready))
        });
        self.stash = Some(cx.spawn_in(window, async move |this, cx| {
            let result = job.await;
            let restored = this
                .update_in(cx, |shell, window, cx| {
                    let current = shell.stash_target(&chat, window, cx);
                    let (stash, ready) = match result {
                        Ok(result) => result,
                        Err(error) => {
                            if current {
                                let why = format!("Prompt stash · {error}");
                                chat.update(cx, |chat, cx| chat.stash_note(why, cx));
                            }
                            return None;
                        }
                    };
                    if !current || chat.read(cx).stash_draft(cx).as_ref() != Ok(&before) {
                        match ready {
                            Ready::Restore(_, message) => {
                                storage::discard(&thread, message.pictures)
                            }
                            Ready::Saved => {}
                            Ready::Menu(..) | Ready::Removed => return None,
                        }
                        if current {
                            let why = "The draft changed. The prompt stayed in the stash.";
                            chat.update(cx, |chat, cx| chat.stash_note(why, cx));
                        }
                        return None;
                    }
                    match ready {
                        Ready::Saved => {
                            chat.update(cx, |chat, cx| {
                                chat.replace_stash_draft(Message::default(), window, cx)
                            });
                            storage::discard(&thread, before.pictures);
                        }
                        Ready::Menu(mode, entries) => {
                            let items = entries
                                .into_iter()
                                .map(|entry| mode.item(entry, cx))
                                .collect();
                            shell.stash_picker(chat.clone(), mode, items, window, cx);
                        }
                        Ready::Restore(id, prompt) => {
                            let next = before.then(prompt);
                            chat.update(cx, |chat, cx| {
                                chat.replace_stash_draft(next.clone(), window, cx)
                            });
                            return Some((stash, id, next));
                        }
                        Ready::Removed => {}
                    }
                    None
                })
                .ok()
                .flatten();
            let warning = if let Some((stash, id, next)) = restored {
                cx.background_spawn(async move {
                    if thread.save_draft(next).is_err() {
                        Some("Couldn’t verify the draft was saved. The prompt stayed in the stash.")
                    } else if stash.remove(id).is_err() {
                        Some("The draft was restored. Couldn’t remove the stashed copy.")
                    } else {
                        None
                    }
                })
                .await
            } else {
                None
            };
            let _ = this.update_in(cx, |shell, _, cx| {
                shell.stash = None;
                if let Some(why) = warning {
                    chat.update(cx, |chat, cx| chat.stash_note(why, cx));
                }
            });
        }));
    }
}
