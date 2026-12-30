//! A capture belongs to one editable local draft. Window metadata and pixels
//! stay in memory until the user selects a window and the draft still matches.
use super::{Panel, Shell};
use crate::{
    chat::Chat,
    palette::{Entry, Palette, Pick},
    pictures,
    ui::{self, button},
};
use globe_engine::{
    engine::ThreadHandle,
    thread::{Action, Message, Thread},
};
use gpui::{prelude::*, *};
use gpui_component::input::TextareaState;
use helper::{Bridge, Cancel, Choice, Event, Failure, Request};
use preferences::Preferences;
use std::{sync::atomic::Ordering, time::Duration};

mod caption;
mod helper;
mod preferences;
#[cfg(test)]
mod tests;
mod view;

actions!(globe, [TakeSnapshot]);

const CHANGED: &str = "The draft changed. No snapshot was attached.";
const LOCAL: &str = "Open a local message draft to attach a snapshot.";
const CAMERA: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" width="16" height="16"><path fill="none" stroke="black" stroke-width="1.3" stroke-linejoin="round" d="M2.8 4.5h1.7l1.3-2h4.4l1.3 2h1.7A1.3 1.3 0 0 1 14.5 5.8v6.4a1.3 1.3 0 0 1-1.3 1.3H2.8a1.3 1.3 0 0 1-1.3-1.3V5.8a1.3 1.3 0 0 1 1.3-1.3ZM8 6.4a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5Z"/></svg>"#;

struct Enabled(bool);
impl Global for Enabled {}

pub(crate) fn snapshot_button(
    field: Option<&Entity<TextareaState>>,
    cx: &App,
) -> Option<ui::Button> {
    let field = field?;
    if !cx.try_global::<Enabled>().is_some_and(|enabled| enabled.0) {
        return None;
    }
    let focus = field.focus_handle(cx);
    let keys = super::shortcuts::label(&TakeSnapshot, cx);
    let tip = if keys.is_empty() {
        "Choose a window to attach".to_owned()
    } else {
        format!("Choose a window to attach  {keys}")
    };
    Some(
        button("snapshot-button", "Attach window snapshot")
            .quiet()
            .w(ui::pt(30.))
            .px_0()
            .tip(tip)
            .child(svg().data(CAMERA).size(ui::pt(16.)).text_color(ui::STRONG))
            .acts_on(field.entity_id())
            .on_click(move |_, window, cx| {
                focus.focus(window, cx);
                window.dispatch_action(Box::new(TakeSnapshot), cx);
            }),
    )
}

struct Draft {
    chat: Entity<Chat>,
    field: EntityId,
    turns: usize,
    before: Message,
    thread: ThreadHandle,
}

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Working {
        draft: Draft,
        label: &'static str,
        _cancel: Cancel,
        _task: Task<()>,
    },
    Choosing {
        draft: Draft,
        view: Entity<Palette>,
        choices: Vec<Choice>,
    },
    Notice {
        message: &'static str,
        error: bool,
        _dismiss: Option<Task<()>>,
    },
}

impl State {
    fn draft(&self) -> Option<&Draft> {
        match self {
            Self::Working { draft, .. } | Self::Choosing { draft, .. } => Some(draft),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(super) struct Snapshots {
    state: State,
    serial: usize,
    preferences: Preferences,
    bridge: Bridge,
}

// Dropping an in-flight save (including when the window closes) must not
// leave an unattached image behind in the thread's picture directory.
struct Saved {
    thread: ThreadHandle,
    message: Message,
    missing_text: bool,
}

impl Drop for Saved {
    fn drop(&mut self) {
        for picture in self.message.pictures.drain(..) {
            let _ = self.thread.desk(Action::Discard(picture));
        }
    }
}

enum Ready {
    Choices(Vec<Choice>),
    Saved(Saved),
}

impl Shell {
    fn snapshot_chat(&self, window: &Window, cx: &App) -> Option<Entity<Chat>> {
        if self.server_view().is_some()
            || self.panel.is_some()
            || self.question.is_some()
            || self.overlaid()
            || self.importing.is_some()
            || self.welcome.is_some()
            || self.stash.is_some()
            || self.notify.closing
        {
            return None;
        }
        self.chat_in_front(window, cx)
    }

    fn snapshot_draft(&self, window: &Window, cx: &App) -> Result<Draft, &'static str> {
        let chat = self.snapshot_chat(window, cx).ok_or(LOCAL)?;
        let current = chat.read(cx);
        if !current.shows_only_chat(cx) && !current.draft_focused(window, cx) {
            return Err(LOCAL);
        }
        let field = current.draft_field().ok_or(LOCAL)?;
        if !field.read(cx).is_editable() || field.read(cx).is_composing() {
            return Err("Finish entering text before attaching a snapshot.");
        }
        let before = current.stash_draft(cx).map_err(
            |_| "Wait for the draft to finish updating or answer the pending request first.",
        )?;
        if !pictures::room_for_image(&before.pictures) {
            return Err("Remove an attachment before adding a snapshot.");
        }
        let thread = self.engine.thread(current.id()).ok_or(LOCAL)?;
        if thread.read(Thread::pictures_folder).is_none() {
            return Err("Open a saved project or scratch draft to attach a snapshot.");
        }
        Ok(Draft {
            field: field.entity_id(),
            chat,
            turns: thread.read(|t| t.record().session.turns().len()),
            before,
            thread,
        })
    }

    fn same_draft(&self, draft: &Draft, window: &Window, cx: &App) -> bool {
        if self.snapshot_chat(window, cx).as_ref() != Some(&draft.chat) {
            return false;
        }
        let chat = draft.chat.read(cx);
        chat.draft_field().is_some_and(|field| {
            field.entity_id() == draft.field
                && field.read(cx).is_editable()
                && !field.read(cx).is_composing()
        }) && draft.thread.read(|t| t.record().session.turns().len()) == draft.turns
            && chat.stash_draft(cx).as_ref() == Ok(&draft.before)
    }

    pub(super) fn take_snapshot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.snapshots.preferences.enabled() {
            if self.question.is_none() && self.welcome.is_none() {
                self.open_panel(Panel::Snapshots, window, cx);
            }
            return;
        }
        self.begin_snapshot(None, window, cx);
    }

    fn begin_snapshot(
        &mut self,
        front: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.snapshots.preferences.enabled() || self.snapshots.state.draft().is_some() {
            return;
        }
        let draft = match self.snapshot_draft(window, cx) {
            Ok(draft) => draft,
            Err(why) => return self.snapshot_notice(why, true, cx),
        };
        let request = front.map_or(Request::List, |key| Request::Capture {
            key,
            front: true,
            text: self.snapshots.preferences.settings.text,
        });
        self.run_snapshot(draft, request, window, cx);
    }

    fn run_snapshot(
        &mut self,
        draft: Draft,
        request: Request,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let label = if matches!(request, Request::List) {
            "Finding windows…"
        } else {
            "Attaching snapshot…"
        };
        self.snapshots.serial += 1;
        let serial = self.snapshots.serial;
        let settings = self.snapshots.preferences.settings;
        let (cancel, reply) = self.snapshots.bridge.start(request, cx);
        let stopped = cancel.0.clone();
        let thread = draft.thread.clone();
        let existing = draft.before.pictures.clone();
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = match reply.await {
                Ok(Event::Windows { windows }) => Ok(Ready::Choices(windows)),
                Ok(Event::Image { window, text, png }) => {
                    // A draft change can race the next render. Check again before
                    // writing any pixels, then recheck after the asynchronous save.
                    let current = this.update_in(cx, |shell, w, cx| {
                        if shell.snapshots.serial != serial {
                            return false;
                        }
                        let Some(draft) = shell.snapshots.state.draft() else {
                            return false;
                        };
                        if !shell.same_draft(draft, w, cx) {
                            shell.snapshot_notice(CHANGED, true, cx);
                            return false;
                        }
                        true
                    });
                    if !current.unwrap_or(false) {
                        return;
                    }
                    cx.background_spawn(async move {
                        let name = settings
                            .name
                            .then_some((window.app.as_str(), window.title.as_str()));
                        let missing_text =
                            settings.text && text.as_deref().is_none_or(|s| s.trim().is_empty());
                        let text = caption::caption(name, text.as_deref());
                        let folder = thread.read(Thread::pictures_folder).ok_or(Failure::Save)?;
                        let mut budget =
                            globe_core::session::attachments::Budget::stored(&existing, &folder)
                                .ok_or(Failure::Save)?;
                        let picture =
                            pictures::add(pictures::Origin::Copied(png), |file, bytes| {
                                if stopped.load(Ordering::Relaxed) || !budget.add(true, bytes.len())
                                {
                                    return Err("Snapshot was cancelled or too large.".into());
                                }
                                thread.save_picture(file, bytes)
                            })
                            .map_err(|_| Failure::Save)?;
                        Ok(Ready::Saved(Saved {
                            thread,
                            message: Message {
                                text,
                                pictures: vec![picture],
                            },
                            missing_text,
                        }))
                    })
                    .await
                }
                Err(why) => Err(why),
                _ => Err(Failure::Invalid),
            };
            let _ = this.update_in(cx, |shell, window, cx| {
                if shell.snapshots.serial == serial
                    && matches!(shell.snapshots.state, State::Working { .. })
                {
                    shell.finish_snapshot(result, window, cx);
                }
            });
        });
        self.snapshots.state = State::Working {
            draft,
            label,
            _cancel: cancel,
            _task: task,
        };
        cx.notify();
    }

    fn finish_snapshot(
        &mut self,
        result: Result<Ready, Failure>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let State::Working { draft, .. } = std::mem::take(&mut self.snapshots.state) else {
            return;
        };
        if !self.same_draft(&draft, window, cx) {
            return self.snapshot_notice(CHANGED, true, cx);
        }
        match result {
            Err(why) => self.snapshot_notice(why.message(), true, cx),
            Ok(Ready::Choices(choices)) => {
                let entries = choices
                    .iter()
                    .map(|entry| Entry {
                        title: if entry.title.is_empty() {
                            entry.app.clone()
                        } else {
                            entry.title.clone()
                        },
                        detail: format!("{} · {} × {}", entry.app, entry.width, entry.height),
                    })
                    .collect();
                let view = cx.new(|cx| {
                    Palette::new(entries, None, Some("Choose a window to attach"), window, cx)
                });
                cx.subscribe_in(&view, window, |shell, source, pick: &Pick, w, cx| {
                    if matches!(&shell.snapshots.state, State::Choosing { view, .. } if view == source) {
                        shell.pick_snapshot(pick, w, cx);
                    }
                }).detach();
                view.read(cx).focus_handle(cx).focus(window, cx);
                self.snapshots.state = State::Choosing {
                    draft,
                    view,
                    choices,
                };
                cx.notify();
            }
            Ok(Ready::Saved(mut saved)) => {
                let next = draft.before.then(std::mem::take(&mut saved.message));
                draft.chat.update(cx, |chat, cx| {
                    chat.replace_stash_draft(next, window, cx);
                    chat.focus_draft(window, cx);
                });
                if !window.is_window_active() {
                    cx.activate(true);
                    window.activate_window();
                }
                if self.snapshots.preferences.settings.sound
                    && !cfg!(test)
                    && !cx.background_executor().is_test()
                {
                    objc2_app_kit::NSBeep();
                }
                let message = if saved.missing_text {
                    "Snapshot attached without app text. Check Accessibility or try another window."
                } else {
                    "Snapshot attached to your draft."
                };
                self.snapshot_notice(message, false, cx);
            }
        }
    }

    fn pick_snapshot(&mut self, pick: &Pick, window: &mut Window, cx: &mut Context<Self>) {
        let State::Choosing {
            draft,
            view: _,
            choices,
        } = std::mem::take(&mut self.snapshots.state)
        else {
            return;
        };
        cx.notify();
        if !self.same_draft(&draft, window, cx) {
            return self.snapshot_notice(CHANGED, true, cx);
        }
        draft
            .chat
            .update(cx, |chat, cx| chat.focus_draft(window, cx));
        let Pick::Index(i) = pick else { return };
        let Some(choice) = choices.get(*i) else {
            return;
        };
        let request = Request::Capture {
            key: choice.key.clone(),
            front: false,
            text: self.snapshots.preferences.settings.text,
        };
        self.run_snapshot(draft, request, window, cx);
    }

    fn snapshot_notice(&mut self, message: &'static str, error: bool, cx: &mut Context<Self>) {
        self.snapshots.serial += 1;
        let serial = self.snapshots.serial;
        let dismiss = (!error).then(|| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(4)).await;
                let _ = this.update(cx, |s, cx| {
                    if s.snapshots.serial == serial {
                        s.snapshots.state = State::Idle;
                        cx.notify();
                    }
                });
            })
        });
        self.snapshots.state = State::Notice {
            message,
            error,
            _dismiss: dismiss,
        };
        cx.notify();
    }
}
