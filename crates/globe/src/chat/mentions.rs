//! The menu that opens over the composer. After an `@` it has the project's files,
//! and choosing one inserts its path, never what is in it. After a `/` at the start
//! of a message it has what Claude Code can run by name.
use super::{Chat, scratch::OpenAccounts};
use crate::{
    accounts::Provider,
    files::{self, Folder, Follow, Listing},
    models::Catalog,
    press::{Fixed, Press},
    search::{self, Key},
    ui::{self, button},
};
use globe_core::{claude::ListedCommand, runtime::Own};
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
    pub(super) found: Vec<Found>,
    /// It lists commands and not files.
    commands: bool,
    /// More commands can be turned on.
    more: bool,
    /// Enter takes the selected row. Without it, the message goes out as it is.
    pub(super) takes: bool,
    pub(super) selected: usize,
    scroll: ScrollHandle,
    visible: bool,
    /// Where the `@` is that Escape closed the list for.
    closed: Option<usize>,
}

/// A row of the menu.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Found {
    Place(PathBuf),
    Command(ListedCommand),
}

impl Found {
    /// What tells it from the others, and is said of it.
    pub(super) fn name(&self) -> String {
        match self {
            Self::Place(path) => path.display().to_string(),
            Self::Command(command) => format!("/{}", command.name),
        }
    }
}

/// What the words before the cursor ask for.
enum Token {
    /// From an `@` on.
    Place(Range<usize>, String),
    /// All of the message so far, after its `/`.
    Command(Range<usize>, String),
}

impl Token {
    fn range(self) -> Range<usize> {
        match self {
            Self::Place(range, _) | Self::Command(range, _) => range,
        }
    }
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
        self.takes = true;
        let best = ranked.into_iter().take(MOST);
        let path = |i: usize| Found::Place(self.places[i].path.clone());
        self.found = best.map(|(_, i)| path(i)).collect();
        self.selected = 0;
        self.scroll.scroll_to_item(0);
    }

    /// Finds commands by their own name, then by the plugin they are in and by what
    /// they do.
    fn find_commands(&mut self, commands: &[ListedCommand]) {
        let ranked = commands.iter().enumerate().filter_map(|(i, command)| {
            let own = command.name.rsplit(':').next().unwrap_or_default();
            let around = Key::new(&format!("{} {}", command.name, command.description));
            Some((search::rank(&self.query, &Key::new(own), &around)?, i))
        });
        let mut ranked: Vec<_> = ranked.collect();
        ranked.sort_unstable();
        // A command that only has the words in what it is for is a suggestion, and one
        // that is written out needs nothing more.
        let written = |i: usize| Key::new(&commands[i].name) == self.query;
        self.takes = ranked
            .first()
            .is_some_and(|&(rank, i)| rank < 3 && !written(i));
        let best = ranked.into_iter().take(MOST);
        let command = |i: usize| Found::Command(commands[i].clone());
        self.found = best.map(|(_, i)| command(i)).collect();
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
    fn mention_token(&self, cx: &App) -> Option<Token> {
        // Files and commands of another computer aren't known here.
        if !self.has_folder() {
            return None;
        }
        let input = self.draft_field()?.read(cx);
        let value = input.value();
        let end = input.cursor();
        let before = value.get(..end)?;
        // Japanese keyboards type the wide ones.
        if let Some(query) = before.strip_prefix(['/', '／']) {
            // What follows the command is a message like any other.
            if !query.contains(char::is_whitespace) {
                let claude = self.thread.choice().provider == Provider::Claude;
                return claude.then(|| Token::Command(0..end, query.to_owned()));
            }
        }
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
        Some(Token::Place(start..end, query.to_owned()))
    }

    pub(super) fn draft_changed(&mut self, cx: &mut Context<Self>) {
        self.filled = None;
        self.track_reply(cx);
        self.keep_draft(cx);
        cx.notify();
        let (range, query) = match self.mention_token(cx) {
            Some(Token::Place(range, query)) => (range, query),
            Some(Token::Command(_, query)) => return self.list_commands(&query, cx),
            None => {
                self.mentions = Mentions::default();
                return;
            }
        };
        if self.mentions.commands {
            self.mentions = Mentions::default();
        }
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

    /// The commands or the model are others now, also under an open menu.
    pub(super) fn commands_changed(&mut self, cx: &mut Context<Self>) {
        match self.mention_token(cx) {
            Some(Token::Command(_, query)) => self.list_commands(&query, cx),
            _ if self.mentions.commands => self.mentions = Mentions::default(),
            _ => {}
        }
    }

    fn list_commands(&mut self, query: &str, cx: &mut Context<Self>) {
        if self.mentions.closed == Some(0) {
            return;
        }
        if !self.mentions.commands {
            self.mentions = Mentions::default();
        }
        let model = self.model(cx);
        let catalog = cx.global::<Catalog>();
        let menu = &mut self.mentions;
        menu.query = Key::new(query);
        menu.find_commands(catalog.commands(&model));
        menu.more = catalog.own() == Own::Nothing;
        (menu.listed, menu.commands) = (true, true);
        // A message can also start with a path.
        let command = !query.contains('/');
        menu.visible = !menu.found.is_empty() || (menu.more && command);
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

    fn choose_mention(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let mut found = self.mentions.found.iter();
        let Some(chosen) = found.find(|found| found.name() == name).cloned() else {
            return;
        };
        let Some(token) = self.mention_token(cx) else {
            return;
        };
        let range = token.range();
        self.mentions = Mentions::default();
        self.draft(window, cx).update(cx, |input, cx| {
            let text = match &chosen {
                Found::Place(path) => {
                    let before = input.value()[..range.start].chars().next_back();
                    // The agent looks for the `@` after a space.
                    let joined = before.is_some_and(|c| !c.is_ascii() && !c.is_whitespace());
                    let gap = if joined { " " } else { "" };
                    format!("{gap}{} ", files::mention(path))
                }
                Found::Command(_) => format!("{} ", chosen.name()),
            };
            input.set_selected_range(range, cx);
            input.replace(text, window, cx);
        });
        self.focus_draft(window, cx);
        cx.notify();
    }

    fn step_mention(&mut self, forward: bool, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let menu = &mut self.mentions;
        let n = menu.found.len();
        menu.selected = match menu.takes {
            true => (menu.selected + if forward { 1 } else { n - 1 }) % n,
            // Nothing was selected yet.
            false if forward => 0,
            false => n - 1,
        };
        menu.takes = true;
        menu.scroll.scroll_to_item(menu.selected);
        cx.notify();
    }

    fn take_mention(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let menu = &self.mentions;
        if let Some(chosen) = menu.found.get(menu.selected) {
            let name = chosen.name();
            self.choose_mention(&name, window, cx);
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
                closed: this.mention_token(cx).map(|token| token.range().start),
                ..Mentions::default()
            };
            cx.notify();
        }));
        if menu.listed() {
            root = root
                .when(menu.takes, |root| {
                    root.capture_action(
                        cx.listener(|this, _: &Enter, w, cx| this.take_mention(w, cx)),
                    )
                })
                .capture_action(
                    cx.listener(|this, _: &IndentInline, w, cx| this.take_mention(w, cx)),
                )
                .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.step_mention(false, cx)))
                .capture_action(
                    cx.listener(|this, _: &MoveDown, _, cx| this.step_mention(true, cx)),
                );
        }
        let rows = menu.found.iter().enumerate();
        let commands = menu.commands;
        let rows = rows.map(|(i, found)| self.mention_row(i, found, cx));
        let list = div()
            .id("mentions")
            .debug_selector(|| "mentions".into())
            .role(Role::ListBox)
            .aria_label(if commands {
                "Commands"
            } else {
                "Files and folders"
            })
            .flex_shrink_0()
            // Eight rows, unless the window is low.
            .max_h(px(200.).min(window.viewport_size().height * 0.35))
            .overflow_y_scroll()
            .track_scroll(&menu.scroll)
            .text_size(ui::pt(12.))
            .text_color(ui::TEXT)
            .children(rows)
            .when(menu.found.is_empty() && !commands, |list| {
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
        let more = menu.more.then(|| {
            div()
                .debug_selector(|| "own-skills-off".into())
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(10.))
                .px(px(8.))
                .text_size(ui::pt(12.))
                .text_color(ui::MUTED)
                .child("Your own Claude Code skills and commands are off.")
                .child(
                    button("turn-on-skills", "Turn on…")
                        .small()
                        .acts_on(Fixed)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(OpenAccounts))),
                )
        });
        root.child(list).children(more)
    }

    fn mention_row(&self, i: usize, found: &Found, cx: &mut Context<Self>) -> Stateful<Div> {
        let selected = i == self.mentions.selected && self.mentions.takes;
        let (title, beside, hint, paths) = match found {
            Found::Place(path) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                let folder = path.to_string_lossy().ends_with('/');
                let slash = if folder { "/" } else { "" };
                let inside = path.parent().map(|parent| parent.display().to_string());
                (format!("{name}{slash}"), inside, None, true)
            }
            Found::Command(command) => {
                let hint = Some(command.hint.clone()).filter(|hint| !hint.is_empty());
                (found.name(), Some(command.description.clone()), hint, false)
            }
        };
        let name = found.name();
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
            .aria_label(name.clone())
            .aria_selected(selected)
            .map(|row| match selected {
                true => row.bg(ui::SELECTED),
                false => row.hover(|s| s.bg(ui::HOVER)),
            })
            .child(div().min_w_0().truncate().child(title))
            .children(beside.filter(|beside| !beside.is_empty()).map(|beside| {
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    // The end of a path tells it apart, and the start of a sentence.
                    .when(paths, |beside| beside.text_ellipsis_start())
                    .text_color(ui::MUTED)
                    .child(beside)
            }))
            // What to write after it matters least while choosing.
            .children(hint.map(|hint| {
                div()
                    .max_w(relative(0.3))
                    .truncate()
                    .text_color(ui::FAINT)
                    .child(hint)
            }))
            .acts_on(name)
            .on_click(cx.listener(|this, name: &String, w, cx| this.choose_mention(name, w, cx)))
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
