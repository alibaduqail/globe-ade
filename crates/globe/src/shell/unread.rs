//! What Globe couldn’t read or save, told in the sidebar until the user puts it
//! away. It also says when the window or its engine ended without quitting.
use super::Shell;
use crate::{
    glyph,
    history::Listing,
    open,
    press::Fixed,
    spaces::Damage,
    ui::{self, Button, button},
};
use gpui::{prelude::*, *};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub(super) struct Unread {
    spaces: Option<Damage>,
    /// By project folder: how many thread files were left out, and where they are.
    threads: HashMap<PathBuf, (usize, PathBuf)>,
    /// By project folder: why its threads couldn’t be listed at all.
    pub unlisted: HashMap<PathBuf, String>,
    /// Why the last save of the spaces failed.
    pub unsaved: Option<String>,
    /// The user put away the note about the spaces. The damage is still there.
    spaces_seen: bool,
}

impl Unread {
    pub fn new(spaces: Option<Damage>) -> Self {
        Self {
            spaces,
            ..Default::default()
        }
    }

    /// Whether saving the spaces would lose what their file held, for want of a copy.
    pub fn holds_the_only_copy(&self) -> bool {
        self.spaces
            .as_ref()
            .is_some_and(|damage| damage.copy.is_none())
    }

    /// Records what reading a project's threads left out, and says whether that changed.
    pub fn threads(&mut self, project: &Path, listing: &Listing) -> bool {
        let earlier = if listing.unreadable == 0 {
            self.threads.remove(project)
        } else {
            let found = (listing.unreadable, listing.folder.clone());
            self.threads.insert(project.to_owned(), found)
        };
        earlier.map_or(0, |(count, _)| count) != listing.unreadable
    }
}

fn spaces_message(damage: &Damage) -> String {
    // Which folder to add again is the one thing that the user has to know.
    let folders: Vec<_> = damage.folders.iter().map(|path| ui::path(path)).collect();
    let named = |count: usize| count == folders.len() && count <= 3;
    let what = match damage.left_out {
        None => "your saved spaces".to_owned(),
        Some(0) => "some settings".to_owned(),
        Some(1) if named(1) => format!("the project {}", folders[0]),
        Some(1) => "1 project".to_owned(),
        Some(count) if named(count) => format!("{count} projects ({})", folders.join(", ")),
        Some(count) => format!("{count} projects"),
    };
    let Some(copy) = &damage.copy else {
        return format!(
            "Couldn’t read {what} or copy the file, so changes to spaces won’t be saved. \
             Check {}, then restart Globe.",
            ui::path(&damage.file)
        );
    };
    let again = match damage.left_out {
        None => " Add your folders again to get their threads back.",
        Some(0) => "",
        Some(1) => " Add its folder again to get its threads back.",
        Some(_) => " Add their folders again to get their threads back.",
    };
    format!(
        "Couldn’t read {what}.{again} The earlier file is kept at {}",
        ui::path(copy)
    )
}

fn threads_message(count: usize, folder: &Path) -> String {
    let (threads, files) = match count {
        1 => ("1 thread".to_owned(), "Its file is"),
        _ => (format!("{count} threads"), "Their files are"),
    };
    format!(
        "Couldn’t read {threads}. {files} still in {}",
        ui::path(folder)
    )
}

/// A warning, with what the user can do about it. `close` puts it away.
pub(super) fn note(
    name: &'static str,
    message: impl Into<SharedString>,
    close: Option<Button>,
    actions: impl IntoIterator<Item = Button>,
) -> Div {
    let actions: Vec<_> = actions.into_iter().collect();
    let message: SharedString = message.into();
    div()
        .debug_selector(move || name.into())
        .flex_shrink_0()
        .flex()
        .flex_col()
        .items_start()
        .gap(px(6.))
        .mb(px(9.))
        .p(px(10.))
        .rounded(px(9.))
        .bg(ui::SIDE_SELECTED)
        .text_size(px(12.))
        .text_color(ui::STRONG)
        .child(
            div()
                .w_full()
                .flex()
                .items_start()
                .gap(px(4.))
                .child(
                    ui::said(name, Role::Status, &message)
                        .flex_1()
                        .min_w_0()
                        .child(message),
                )
                .children(close),
        )
        .when(!actions.is_empty(), |note| {
            note.child(div().flex().flex_wrap().gap(px(6.)).children(actions))
        })
}

/// Shows the file or folder that a note is about.
fn show(name: &'static str, path: PathBuf) -> Button {
    button(format!("show-{name}"), open::SHOW)
        .small()
        .acts_on(path)
        .on_click(|path, _, cx| {
            let _ = open::start(open::Task::Show(path.clone()), cx);
        })
}

pub(super) fn close(
    name: &'static str,
    cx: &Context<Shell>,
    act: impl Fn(&mut Shell, &mut Context<Shell>) + 'static,
) -> Button {
    button(format!("close-{name}"), "Close")
        .icon(glyph::CLOSE)
        .name("Close this message")
        .quiet()
        .small()
        .size(px(20.))
        .acts_on(Fixed)
        .on_click(cx.listener(move |shell, _, _, cx| {
            act(shell, cx);
            cx.notify();
        }))
}

impl Shell {
    /// What went wrong and isn’t about one space.
    pub(super) fn error_notes(&self, cx: &Context<Self>) -> Vec<Div> {
        let error = self.error.map(|message| {
            let close = close("error", cx, |shell, _| shell.error = None);
            note("error", message, Some(close), [])
        });
        let unsaved = self.unread.unsaved.as_ref().map(|why| {
            let close = close("unsaved", cx, |shell, _| shell.unread.unsaved = None);
            let again = button("save-again", "Try again")
                .small()
                .acts_on(Fixed)
                .on_click(cx.listener(|shell, _, _, _| shell.save()));
            let message = format!(
                "Couldn’t save your spaces and settings: {why}. Globe tries again with the next \
                 change."
            );
            let folder = self.preferences.as_deref().and_then(Path::parent);
            let show = folder.map(|folder| show("unsaved", folder.to_owned()));
            note(
                "unsaved",
                message,
                Some(close),
                [again].into_iter().chain(show),
            )
        });
        error.into_iter().chain(unsaved).collect()
    }

    /// What the sidebar of a space has to say about errors, about files it
    /// couldn’t read, and about a crash.
    pub(super) fn unread_notes(&self, index: usize, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let space = &self.spaces[index];
        let root = &space.project.root;
        let mut notes = self.error_notes(cx);
        notes.extend(self.crash_note(cx));
        if let Some(damage) = self
            .unread
            .spaces
            .as_ref()
            .filter(|_| !self.unread.spaces_seen)
        {
            let path = damage.copy.as_ref().unwrap_or(&damage.file).clone();
            // Without a copy nothing is saved, which has to stay in sight.
            let close = damage.copy.is_some().then(|| {
                close("unread-spaces", cx, |shell, _| {
                    shell.unread.spaces_seen = true
                })
            });
            let show = show("unread-spaces", path);
            notes.push(note("unread-spaces", spaces_message(damage), close, [show]));
        }
        if let Some((count, folder)) = self.unread.threads.get(root) {
            let project = root.clone();
            let close = close("unread-threads", cx, move |shell, _| {
                shell.unread.threads.remove(&project);
            });
            let show = show("unread-threads", folder.clone());
            let message = threads_message(*count, folder);
            notes.push(note("unread-threads", message, Some(close), [show]));
        }
        if let Some(why) = self.unread.unlisted.get(root) {
            let project = root.clone();
            let close = close("unlisted-threads", cx, move |shell, _| {
                shell.unread.unlisted.remove(&project);
            });
            let again = button("load-again", "Try again")
                .small()
                .acts_on(space.id())
                .on_click(cx.listener(|shell, space, window, cx| {
                    if let Some(index) = shell.find(*space) {
                        shell.load_threads(index, window, cx);
                    }
                }));
            let message = format!("Couldn’t load the threads of this space. {why}");
            notes.push(note("unlisted-threads", message, Some(close), [again]));
        }
        // In a short window the notes scroll, so that threads stay in sight.
        (!notes.is_empty()).then(|| {
            div()
                .id("unread")
                .flex()
                .flex_col()
                .flex_shrink_0()
                .max_h(relative(0.45))
                .overflow_y_scroll()
                .children(notes)
        })
    }

    fn crash_note(&self, cx: &Context<Self>) -> Option<Div> {
        let crash = self.crashed.as_ref()?;
        let last = crash.thread.as_ref().and_then(|last| {
            let threads = self.spaces.iter().flat_map(|space| &space.threads);
            let mut threads = threads.map(|thread| (thread.entity_id(), thread.read(cx)));
            threads.find(|(_, chat)| chat.id() == last)
        });
        let last_thread = match &last {
            Some((_, chat)) => format!(
                ", so it didn’t open your last thread, “{}”",
                chat.summary().title
            ),
            None => String::new(),
        };
        let message = match (crash.window, crash.host) {
            (true, true) => format!(
                "Globe didn’t quit properly last time{last_thread}. Replies that were running are \
                 cut off."
            ),
            (true, false) => format!(
                "Globe’s window didn’t close properly last time{last_thread}. No reply was cut off."
            ),
            (false, _) => "Globe’s engine stopped unexpectedly and was started again. Replies \
                           that were running are cut off."
                .to_owned(),
        };
        let open = last.map(|(thread, _)| {
            button("open-crashed", "Open last thread")
                .small()
                .acts_on(thread)
                .on_click(cx.listener(|shell, thread, window, cx| {
                    shell.crashed = None;
                    let holds = |space: &super::Space| {
                        space.threads.iter().any(|t| t.entity_id() == *thread)
                    };
                    if let Some(index) = shell.spaces.iter().position(holds) {
                        shell.switch(index, window, cx);
                        shell.select_thread(*thread, window, cx);
                    }
                }))
        });
        let log = crash.log.clone().map(|log| show("crashed", log));
        let close = close("crashed", cx, |shell, _| shell.crashed = None);
        let actions = open.into_iter().chain(log);
        Some(note("crashed", message, Some(close), actions))
    }
}

#[cfg(test)]
mod tests;
