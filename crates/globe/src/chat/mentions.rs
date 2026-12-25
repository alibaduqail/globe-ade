//! Mention completion inserts a relative path, never the contents of a file.
use super::Chat;
use crate::{
    files::{self, Folder, Follow, Listing},
    press::Press,
    search::{self, Key},
    ui,
};
use globe_engine::thread::Action;
use gpui::{prelude::*, *};
use gpui_component::input::{Enter, Escape, IndentInline, MoveDown, MoveUp};
use std::{
    collections::BTreeSet,
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};

/// More rows than anyone scrolls through. Another letter finds the rest.
const MOST: usize = 50;

#[derive(Default)]
pub(super) struct Mentions {
    /// The list of the project's files, for as long as the menu is open.
    files: Option<Follow>,
    /// Sorts the files out, away from the window's thread.
    task: Option<Task<()>>,
    listed: bool,
    /// The files and folders of the project, the ones near the top first.
    places: Vec<Place>,
    /// Says that some files are missing.
    limit: Option<String>,
    query: Key,
    /// The best matches, from the text as it last changed. A frame only draws them.
    pub(super) found: Vec<PathBuf>,
    selected: usize,
    scroll: ScrollHandle,
    visible: bool,
    /// Where the `@` is that Escape closed the list for.
    closed: Option<usize>,
}

struct Place {
    path: PathBuf,
    name: Key,
    whole: Key,
}

impl Place {
    fn new(path: PathBuf) -> Self {
        let name = path.file_name().unwrap_or_default();
        Self {
            name: Key::new(&name.to_string_lossy()),
            whole: Key::new(&path.to_string_lossy()),
            path,
        }
    }
}

/// The files and the folders they are in.
fn places(files: &[PathBuf]) -> Vec<Place> {
    let inside = files.iter().flat_map(|file| file.ancestors().skip(1));
    let folders: BTreeSet<&Path> = inside.filter(|dir| *dir != Path::new("")).collect();
    // The slash at the end tells a folder from a file, for the agent too.
    let folders: Vec<_> = folders.iter().map(|folder| folder.join("")).collect();
    let mut paths: Vec<_> = folders.into_iter().chain(files.iter().cloned()).collect();
    paths.sort_by_cached_key(|path| (path.components().count(), path.clone()));
    paths.into_iter().map(Place::new).collect()
}

impl Mentions {
    fn find(&mut self) {
        let ranked = self.places.iter().enumerate().filter_map(|(i, place)| {
            let rank = search::rank(&self.query, &place.name, &place.whole)?;
            Some((rank, i))
        });
        let mut ranked: Vec<_> = ranked.collect();
        ranked.sort_unstable();
        let best = ranked.into_iter().take(MOST);
        self.found = best.map(|(_, i)| self.places[i].path.clone()).collect();
        self.selected = 0;
        self.scroll.scroll_to_item(0);
    }

    /// Whether the arrow keys belong to the list.
    pub(super) fn listed(&self) -> bool {
        self.visible && !self.found.is_empty()
    }
}

/// Whether an `@` after this character starts a mention. It doesn't in an
/// address, a package name or a path. Japanese has no spaces between words, so
/// it does after any letter that isn't ASCII.
fn starts_after(before: char) -> bool {
    !before.is_ascii_alphanumeric() && !"._-/@".contains(before)
}

impl Chat {
    fn mention_token(&self, cx: &App) -> Option<(Range<usize>, String)> {
        if !self.has_folder() {
            return None;
        }
        let input = self.draft_field()?.read(cx);
        let value = input.value();
        let end = input.cursor();
        let before = value.get(..end)?;
        // Japanese keyboards type the wide one.
        let (start, sign) = before.rmatch_indices(['@', '＠']).next()?;
        if before[..start]
            .chars()
            .next_back()
            .is_some_and(|before| !starts_after(before))
        {
            return None;
        }
        let query = &before[start + sign.len()..];
        if query.contains(char::is_whitespace) || query.starts_with('"') {
            return None;
        }
        Some((start..end, query.to_owned()))
    }

    pub(super) fn draft_changed(&mut self, cx: &mut Context<Self>) {
        self.track_reply(cx);
        self.keep_draft(cx);
        cx.notify();
        let Some((range, query)) = self.mention_token(cx) else {
            self.mentions = Mentions::default();
            return;
        };
        if self.mentions.closed == Some(range.start) {
            return;
        }
        self.mentions.closed = None;
        self.mentions.query = Key::new(&query);
        self.mentions.find();
        if std::mem::replace(&mut self.mentions.visible, true) {
            return;
        }
        let root = self.working_directory();
        self.mentions.files = Some(Folder::each(&root, cx, |chat, listed, cx| {
            match listed {
                Ok(listing) => chat.sort_mentions(listing, cx),
                Err(error) => {
                    let _ = chat.thread.desk(Action::Report(error));
                    chat.mentions = Mentions::default();
                }
            }
            cx.notify();
        }));
    }

    /// Takes a new list of files, and keeps the place in the menu.
    fn sort_mentions(&mut self, listing: Arc<Listing>, cx: &mut Context<Self>) {
        self.mentions.limit = listing.limit();
        self.mentions.task = Some(cx.spawn(async move |this, cx| {
            let sort = async move { places(&listing.paths) };
            let places = cx.background_spawn(sort).await;
            let _ = this.update(cx, |chat, cx| {
                let menu = &mut chat.mentions;
                let selected = menu.selected;
                menu.places = places;
                menu.listed = true;
                menu.find();
                menu.selected = selected.min(menu.found.len().saturating_sub(1));
                cx.notify();
            });
        }));
    }

    fn choose_mention(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let Some((range, _)) = self.mention_token(cx) else {
            return;
        };
        if !self.mentions.found.iter().any(|found| found == path) {
            return;
        }
        self.mentions = Mentions::default();
        self.draft(window, cx).update(cx, |input, cx| {
            let before = input.value()[..range.start].chars().next_back();
            // The agent looks for the `@` after a space.
            let joined = before.is_some_and(|c| !c.is_ascii() && !c.is_whitespace());
            let gap = if joined { " " } else { "" };
            input.set_selected_range(range, cx);
            input.replace(format!("{gap}{} ", files::mention(path)), window, cx);
        });
        self.focus_draft(window, cx);
        cx.notify();
    }

    fn step_mention(&mut self, forward: bool, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let menu = &mut self.mentions;
        let n = menu.found.len();
        menu.selected = (menu.selected + if forward { 1 } else { n - 1 }) % n;
        menu.scroll.scroll_to_item(menu.selected);
        cx.notify();
    }

    fn take_mention(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let menu = &self.mentions;
        if let Some(path) = menu.found.get(menu.selected).cloned() {
            self.choose_mention(&path, window, cx);
        }
    }

    pub(super) fn with_mentions(
        &self,
        mut root: Div,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let menu = &self.mentions;
        if !menu.visible {
            return root;
        }
        root = root.capture_action(cx.listener(|this, _: &Escape, _, cx| {
            cx.stop_propagation();
            this.mentions = Mentions {
                closed: this.mention_token(cx).map(|(range, _)| range.start),
                ..Mentions::default()
            };
            cx.notify();
        }));
        if menu.listed() {
            root = root
                .capture_action(cx.listener(|this, _: &Enter, w, cx| this.take_mention(w, cx)))
                .capture_action(
                    cx.listener(|this, _: &IndentInline, w, cx| this.take_mention(w, cx)),
                )
                .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.step_mention(false, cx)))
                .capture_action(
                    cx.listener(|this, _: &MoveDown, _, cx| this.step_mention(true, cx)),
                );
        }
        let rows = menu.found.iter().enumerate();
        let rows = rows.map(|(i, path)| self.mention_row(i, path, cx));
        let list = div()
            .id("mentions")
            .debug_selector(|| "mentions".into())
            .role(Role::ListBox)
            .aria_label("Files and folders")
            .flex_shrink_0()
            // Eight rows, unless the window is low.
            .max_h(px(200.).min(window.viewport_size().height * 0.35))
            .overflow_y_scroll()
            .track_scroll(&menu.scroll)
            .text_size(ui::pt(12.))
            .text_color(ui::TEXT)
            .children(rows)
            .when(menu.found.is_empty(), |list| {
                list.child(if menu.listed {
                    "No matching files"
                } else {
                    "Finding files…"
                })
            })
            .children(menu.limit.clone().map(|limit| {
                div()
                    .debug_selector(|| "mentions-limit".into())
                    .px(px(8.))
                    .py(px(4.))
                    .text_color(ui::MUTED)
                    .child(limit)
            }));
        root.child(list)
    }

    fn mention_row(&self, i: usize, path: &Path, cx: &mut Context<Self>) -> Stateful<Div> {
        let selected = i == self.mentions.selected;
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let folder = path.to_string_lossy().ends_with('/');
        let slash = if folder { "/" } else { "" };
        let inside = path.parent().map(|parent| parent.display().to_string());
        div()
            .id(("mention", i))
            .debug_selector(|| format!("mention-{i}"))
            .flex()
            .gap(px(8.))
            .px(px(8.))
            .py(px(3.))
            .rounded(px(5.))
            .cursor_pointer()
            .role(Role::ListBoxOption)
            .aria_label(path.display().to_string())
            .aria_selected(selected)
            .map(|row| match selected {
                true => row.bg(ui::SELECTED),
                false => row.hover(|s| s.bg(ui::HOVER)),
            })
            .child(div().min_w_0().truncate().child(format!("{name}{slash}")))
            .children(inside.filter(|inside| !inside.is_empty()).map(|inside| {
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_ellipsis_start()
                    .text_color(ui::MUTED)
                    .child(inside)
            }))
            .acts_on(path.to_owned())
            .on_click(cx.listener(|this, path: &PathBuf, w, cx| this.choose_mention(path, w, cx)))
    }
}

#[cfg(test)]
mod tests {
    use crate::{archive::Worker, chat::tests::open, files::Folder, history::Record};
    use gpui::TestAppContext;

    #[gpui::test]
    fn a_list_with_missing_files_says_so(cx: &mut TestAppContext) {
        cx.update(crate::initialize);
        cx.executor().allow_parking();
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("a.md"), "").unwrap();
        let worker = Worker::start(tmp.path().join("support"));
        let (_chat, w) = open(cx, Record::new(root.clone()), &worker);
        w.simulate_input("@a.m");
        w.run_until_parked();
        assert!(w.debug_bounds("mention-0").is_some());
        assert!(w.debug_bounds("mentions-limit").is_none());
        let folder = w.update(|_, cx| Folder::at(&root, cx));
        folder.update(w, |folder, cx| folder.cut(cx));
        w.run_until_parked();
        assert!(w.debug_bounds("mentions-limit").is_some());
    }
}
