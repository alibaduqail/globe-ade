//! What Globe couldn’t read, and where it is, told in the sidebar. It also says
//! when the window or its engine ended without quitting.
use super::Shell;
use crate::{history::Listing, press::Press, shell::settings::button, spaces::Damage};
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

/// A path as people write it, with `~` for their home folder.
fn shown(path: &Path) -> String {
    match dirs::home_dir().and_then(|home| path.strip_prefix(home).ok().map(Path::to_owned)) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

fn spaces_message(damage: &Damage) -> String {
    let what = match damage.left_out {
        None => "your saved spaces".to_owned(),
        Some(0) => "some settings".to_owned(),
        Some(1) => "1 project".to_owned(),
        Some(count) => format!("{count} projects"),
    };
    let Some(copy) = &damage.copy else {
        return format!(
            "Couldn’t read {what} or copy the file, so changes to spaces won’t be saved. \
             Check {}, then restart Globe.",
            shown(&damage.file)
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
        shown(copy)
    )
}

fn threads_message(count: usize, folder: &Path) -> String {
    let (threads, files) = match count {
        1 => ("1 thread".to_owned(), "Its file is"),
        _ => (format!("{count} threads"), "Their files are"),
    };
    format!(
        "Couldn’t read {threads}. {files} still in {}",
        shown(folder)
    )
}

/// A warning. The button shows the file or folder it is about, if there is one.
fn note(name: &'static str, message: String, path: Option<PathBuf>) -> Div {
    let show = if cfg!(target_os = "linux") {
        "Show folder"
    } else {
        "Show in Finder"
    };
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
        .bg(rgba(0x00000052))
        .text_size(px(12.))
        .text_color(rgb(0xffd2c2))
        .child(div().w_full().child(message))
        .children(path.map(|path| {
            button(name, show)
                .debug_selector(move || format!("show-{name}"))
                .role(Role::Button)
                .aria_label(show)
                .acts_on(path)
                .on_click(|path, _, cx| cx.reveal_path(path))
        }))
}

impl Shell {
    /// What the sidebar of a space has to say about files it couldn’t read, and
    /// about a crash.
    pub(super) fn unread_notes(&self, index: usize) -> Option<Stateful<Div>> {
        let spaces = self.unread.spaces.as_ref().map(|damage| {
            let path = damage.copy.as_ref().unwrap_or(&damage.file);
            note("unread-spaces", spaces_message(damage), Some(path.clone()))
        });
        let threads = self
            .unread
            .threads
            .get(&self.spaces[index].project.root)
            .map(|(count, folder)| {
                let message = threads_message(*count, folder);
                note("unread-threads", message, Some(folder.clone()))
            });
        let crash = self.crashed.as_ref().map(|crash| {
            let message = match (crash.window, crash.host) {
                (true, true) => {
                    "Globe didn’t quit properly last time, so it opened without your last \
                     thread. Replies that were running are cut off."
                }
                (true, false) => {
                    "Globe’s window didn’t close properly last time, so it opened without your \
                     last thread. No reply was cut off."
                }
                (false, _) => {
                    "Globe’s engine stopped unexpectedly and was started again. Replies that \
                     were running are cut off."
                }
            };
            note("crashed", message.into(), crash.log.clone())
        });
        // In a short window the notes scroll, so that threads stay in sight.
        (crash.is_some() || spaces.is_some() || threads.is_some()).then(|| {
            div()
                .id("unread")
                .flex()
                .flex_col()
                .flex_shrink_0()
                .max_h(relative(0.45))
                .overflow_y_scroll()
                .children(crash)
                .children(spaces)
                .children(threads)
        })
    }
}

#[cfg(test)]
mod tests;
