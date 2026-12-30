//! The shell owns command targets. The palette only ranks and selects them.
use crate::{
    files::{Folder, Follow, Listing},
    press::{Fixed, Press},
    search::{self, Key},
    ui::{self, button},
};
use gpui::{prelude::*, *};
use gpui_component::input::{
    Enter, Escape, IndentInline, Input, InputEvent, InputState, MoveDown, MoveUp, OutdentInline,
};
use std::{path::PathBuf, sync::Arc};

pub(crate) struct Entry {
    pub title: String,
    pub detail: String,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Pick {
    Cancel,
    Index(usize),
    File(PathBuf),
    /// Nothing here has these words, so look for them in the threads.
    Words(String),
}

struct Candidate {
    entry: Entry,
    pick: Pick,
    title: Key,
    detail: Key,
}

impl Candidate {
    fn new(entry: Entry, pick: Pick) -> Self {
        Self {
            title: Key::new(&entry.title),
            detail: Key::new(&entry.detail),
            entry,
            pick,
        }
    }

    fn file(path: PathBuf) -> Self {
        let entry = Entry {
            title: path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            detail: format!("File · {}", path.display()),
        };
        Self::new(entry, Pick::File(path))
    }
}

pub(crate) struct Palette {
    search: Entity<InputState>,
    scope: Option<&'static str>,
    catalog: Vec<Candidate>,
    // Catalog positions stay stable when files arrive and break ties in shell order.
    results: Vec<(u8, usize)>,
    cursor: usize,
    scroll: UniformListScrollHandle,
    status: Option<String>,
    empty: &'static str,
    /// How many of the catalog are not files.
    commands: usize,
    files: Option<Follow>,
    reading: Option<Task<()>>,
}

impl EventEmitter<Pick> for Palette {}

impl Palette {
    pub(crate) fn new(
        entries: Vec<Entry>,
        cwd: Option<PathBuf>,
        scope: Option<&'static str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(scope.unwrap_or("Search commands, projects, threads and files"))
        });
        cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.filter(None, cx);
            }
        })
        .detach();

        let mut palette = Self {
            search,
            scope,
            commands: 0,
            files: None,
            reading: None,
            catalog: Vec::new(),
            empty: "No matches.",
            results: Vec::new(),
            cursor: 0,
            scroll: UniformListScrollHandle::new(),
            status: None,
        };
        palette.set_choices(entries, "No matches.", cx);
        if let Some(root) = cwd {
            palette.status = Some("Looking for files…".into());
            palette.files = Some(Folder::each(&root, cx, |this, listed, cx| match listed {
                Ok(listing) => this.read(listing, cx),
                Err(error) => {
                    this.status = Some(error);
                    cx.notify();
                }
            }));
        }
        palette
    }

    pub(crate) fn set_choices(
        &mut self,
        entries: Vec<Entry>,
        empty: &'static str,
        cx: &mut Context<Self>,
    ) {
        self.commands = entries.len();
        self.empty = empty;
        self.catalog = entries
            .into_iter()
            .enumerate()
            .map(|(i, entry)| Candidate::new(entry, Pick::Index(i)))
            .collect();
        self.filter(None, cx);
    }

    pub(crate) fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.search.focus_handle(cx)
    }

    fn read(&mut self, listing: Arc<Listing>, cx: &mut Context<Self>) {
        self.reading = Some(cx.spawn(async move |this, cx| {
            let list = listing.clone();
            let read = async move { list.paths.iter().cloned().map(Candidate::file).collect() };
            let files = cx.background_spawn(read).await;
            let _ = this.update(cx, |this, cx| this.load(files, listing.limit(), cx));
        }));
    }

    fn load(&mut self, files: Vec<Candidate>, limit: Option<String>, cx: &mut Context<Self>) {
        let selected = self.results.get(self.cursor).map(|&(_, index)| index);
        // A new list can have other files in the old places.
        let pick = selected.map(|index| self.catalog[index].pick.clone());
        self.catalog.truncate(self.commands);
        self.catalog.extend(files);
        self.status = limit;
        let selected = pick.and_then(|pick| self.catalog.iter().position(|c| c.pick == pick));
        self.filter(selected, cx);
    }

    fn filter(&mut self, selected: Option<usize>, cx: &mut Context<Self>) {
        let query = Key::new(self.search.read(cx).value().trim());
        self.results.clear();
        self.results
            .extend(self.catalog.iter().enumerate().filter_map(
                |(index, Candidate { title, detail, .. })| {
                    let rank = search::rank(&query, title, detail)?;
                    // A project has many files and only one action by that name, so
                    // files wait behind the actions whose title has the word.
                    let word = index < self.commands && search::starts_a_word(&query, title);
                    let place = match rank {
                        0 => 0,
                        1 if index < self.commands => 1,
                        2 if word => 2,
                        1 => 3,
                        rank => rank + 2,
                    };
                    Some((place, index))
                },
            ));
        self.results.sort_unstable();
        self.cursor = selected
            .and_then(|current| self.results.iter().position(|&(_, index)| index == current))
            .unwrap_or(0);
        self.scroll
            .scroll_to_item(self.cursor, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let n = self.results.len();
        if n > 0 {
            self.cursor = (self.cursor + if forward { 1 } else { n - 1 }) % n;
            self.scroll
                .scroll_to_item(self.cursor, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn choose(&self, pick: Pick, cx: &mut Context<Self>) {
        cx.stop_propagation();
        cx.emit(pick);
    }

    pub(crate) fn words(&self, cx: &App) -> String {
        self.search.read(cx).value().trim().to_owned()
    }

    fn elsewhere(&self, cx: &App) -> Pick {
        Pick::Words(self.words(cx))
    }

    fn row(&self, i: usize, palette: Entity<Self>) -> Stateful<Div> {
        let (_, index) = self.results[i];
        let Candidate { entry, pick, .. } = &self.catalog[index];
        div()
            .id(("palette-option", index))
            .debug_selector(|| match pick {
                Pick::File(path) => format!("palette-file-{}", path.display()),
                _ => format!("palette-entry-{index}"),
            })
            .role(Role::ListBoxOption)
            .aria_label(match entry.detail.is_empty() {
                true => entry.title.clone(),
                false => format!("{} · {}", entry.title, entry.detail),
            })
            .aria_selected(i == self.cursor)
            .w_full()
            .h(px(34.))
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(10.))
            .rounded(px(7.))
            .cursor_pointer()
            .map(|el| match i == self.cursor {
                true => el.bg(ui::SELECTED),
                false => el.hover(|el| el.bg(ui::HOVER)),
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(entry.title.clone()),
            )
            .child(
                div()
                    .max_w(relative(0.50))
                    .truncate()
                    // The end of a path tells two spaces apart.
                    .text_ellipsis_middle()
                    .text_size(px(12.))
                    .text_color(ui::MUTED)
                    .child(entry.detail.clone()),
            )
            .acts_on(pick.clone())
            .on_click(move |pick, _, cx| {
                palette.update(cx, |this, cx| this.choose(pick.clone(), cx))
            })
    }
}

impl Render for Palette {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = cx.entity();
        let rows = uniform_list(
            "palette-options",
            self.results.len(),
            move |range, _, cx| {
                let this = palette.read(cx);
                range.map(|i| this.row(i, palette.clone())).collect()
            },
        )
        .track_scroll(&self.scroll)
        .size_full();
        div()
            .id("palette")
            .debug_selector(|| "palette".into())
            .occlude()
            .size_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap(px(7.))
            .p(px(10.))
            .rounded(px(14.))
            .border_1()
            .border_color(ui::BORDER)
            .bg(ui::FLOATING)
            .shadow_lg()
            .text_color(ui::STRONG)
            .text_size(px(13.))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.step(true, cx)))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.step(false, cx)))
            // The page behind the bar must not get the focus, and what is typed next.
            .capture_action(cx.listener(|this, _: &IndentInline, _, cx| this.step(true, cx)))
            .capture_action(cx.listener(|this, _: &OutdentInline, _, cx| this.step(false, cx)))
            .capture_action(cx.listener(|this, _: &Escape, _, cx| this.choose(Pick::Cancel, cx)))
            .capture_action(cx.listener(|this, _: &Enter, _, cx| {
                cx.stop_propagation();
                if let Some(&(_, index)) = this.results.get(this.cursor) {
                    this.choose(this.catalog[index].pick.clone(), cx);
                } else if this.scope.is_none() {
                    this.choose(this.elsewhere(cx), cx);
                }
            }))
            .on_key_down(|e: &KeyDownEvent, _, cx| {
                if matches!(e.keystroke.key.as_str(), "enter" | "escape") {
                    cx.stop_propagation();
                }
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .debug_selector(|| "palette-search".into())
                            .flex_1()
                            .min_w_0()
                            .child(
                                Input::new(&self.search).cleanable(true).aria_label(
                                    self.scope
                                        .unwrap_or("Search commands, projects, threads and files"),
                                ),
                            ),
                    )
                    .child(
                        button("palette-cancel", "Cancel")
                            .name("Close command bar")
                            .quiet()
                            .acts_on(Fixed)
                            .on_click(cx.listener(|this, _, _, cx| this.choose(Pick::Cancel, cx))),
                    ),
            )
            .child(
                div()
                    .id("palette-results")
                    .debug_selector(|| "palette-results".into())
                    .role(Role::ListBox)
                    .aria_label("Results")
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .when_else(
                        self.results.is_empty(),
                        |el| {
                            el.child(
                                div()
                                    .debug_selector(|| "palette-empty".into())
                                    .p(px(10.))
                                    .flex()
                                    .flex_col()
                                    .items_start()
                                    .gap(px(10.))
                                    .text_color(ui::MUTED)
                                    .child(if self.scope.is_some() {
                                        self.empty
                                    } else {
                                        "No matching command, project, thread or file."
                                    })
                                    .when(self.scope.is_none(), |empty| {
                                        empty.child(
                                            button("palette-elsewhere", "Find them in all threads")
                                                .acts_on(Fixed)
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.choose(this.elsewhere(cx), cx);
                                                })),
                                        )
                                    }),
                            )
                        },
                        |el| el.child(rows),
                    ),
            )
            .children(
                // What has this name can hide what was said about it.
                (self.scope.is_none() && !self.results.is_empty() && !self.words(cx).is_empty())
                    .then(|| {
                        div().flex().child(
                            button(
                                "palette-said",
                                format!("Find “{}” in all threads", self.words(cx)),
                            )
                            .quiet()
                            .small()
                            .max_w_full()
                            .truncate()
                            .acts_on(Fixed)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.choose(this.elsewhere(cx), cx);
                            })),
                        )
                    }),
            )
            .child(
                div()
                    .px(px(5.))
                    .truncate()
                    .text_size(px(12.))
                    .text_color(ui::MUTED)
                    .child(
                        self.status
                            .as_deref()
                            .unwrap_or("↑ ↓  Navigate     ↵  Select     Esc  Cancel")
                            .to_owned(),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Candidate, Entry, Folder, Palette, Pick};
    use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
    use gpui_component::Root;
    use std::{fs, path::PathBuf};

    fn open(
        cx: &mut TestAppContext,
        cwd: Option<PathBuf>,
    ) -> (Entity<Palette>, &mut VisualTestContext) {
        cx.update(crate::initialize);
        let (root, cx) = cx.add_window_view(move |window, cx| {
            let entries = [
                ("Toggle terminal", "Action"),
                ("Debug panel", "Thread · Terminal"),
                ("Terminal test", "Settled thread"),
                ("Term", "Space"),
            ]
            .into_iter()
            .map(|(title, detail)| Entry {
                title: title.into(),
                detail: detail.into(),
            })
            .collect();
            let view = cx.new(|cx| Palette::new(entries, cwd, None, window, cx));
            view.read(cx).focus_handle(cx).focus(window, cx);
            Root::new(view, window, cx)
        });
        let view = root.read_with(cx, |root, _| {
            root.view().clone().downcast::<Palette>().unwrap()
        });
        cx.simulate_resize(size(px(580.), px(360.)));
        cx.run_until_parked();
        (view, cx)
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing {selector}"));
        assert!(
            cx.debug_bounds("palette")
                .unwrap()
                .contains(&bounds.center())
        );
        cx.simulate_click(bounds.center(), Modifiers::default());
    }

    #[gpui::test]
    fn ranked_results_keep_original_targets_and_wrap(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, None);
        let mut events = cx.events(&view);
        assert_eq!(
            cx.debug_bounds("palette").unwrap().size,
            size(px(580.), px(360.))
        );
        let search = cx.debug_bounds("palette-search").unwrap();
        assert!(search.right() <= cx.debug_bounds("palette-cancel").unwrap().left());
        assert!(search.bottom() <= cx.debug_bounds("palette-results").unwrap().top());
        cx.simulate_input("TeRm");
        cx.simulate_keystrokes("enter down enter down enter down enter down enter up enter");
        for expected in [3, 2, 0, 1, 3, 1] {
            assert_eq!(events.try_recv().unwrap(), Pick::Index(expected));
        }
        cx.simulate_input(" debug");
        assert!(cx.debug_bounds("palette-entry-0").is_none());
        click(cx, "palette-entry-1");
        assert_eq!(events.try_recv().unwrap(), Pick::Index(1));
        cx.simulate_input(" missing");
        assert!(cx.debug_bounds("palette-empty").is_some());
        cx.simulate_keystrokes("up down enter escape");
        let words = Pick::Words("TeRm debug missing".into());
        assert_eq!(events.try_recv().unwrap(), words);
        assert_eq!(events.try_recv().unwrap(), Pick::Cancel);
        click(cx, "palette-cancel");
        assert_eq!(events.try_recv().unwrap(), Pick::Cancel);
        assert!(events.try_recv().is_err());
    }

    #[gpui::test]
    fn an_action_comes_before_the_files_with_its_word(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..9 {
            fs::write(dir.path().join(format!("terminal{i}.rs")), "").unwrap();
        }
        let (view, cx) = open(cx, Some(dir.path().to_owned()));
        let mut events = cx.events(&view);
        cx.simulate_input("terminal");
        cx.simulate_keystrokes("enter down enter down enter");
        assert_eq!(events.try_recv().unwrap(), Pick::Index(2));
        assert_eq!(events.try_recv().unwrap(), Pick::Index(0));
        assert_eq!(
            events.try_recv().unwrap(),
            Pick::File("terminal0.rs".into())
        );
    }

    #[gpui::test]
    fn file_search_returns_the_relative_path(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("src/test.rs"), "").unwrap();
        fs::write(dir.path().join("test.rs"), "").unwrap();
        let (view, cx) = open(cx, Some(dir.path().to_owned()));
        let mut events = cx.events(&view);
        cx.simulate_input("SRC/ test.rs");
        assert!(cx.debug_bounds("palette-file-test.rs").is_none());
        click(cx, "palette-file-src/test.rs");
        assert_eq!(events.try_recv().unwrap(), Pick::File("src/test.rs".into()));
        assert!(events.try_recv().is_err());
    }

    #[gpui::test]
    fn a_new_list_replaces_the_files_and_says_when_some_are_missing(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("test.rs"), "").unwrap();
        let (view, cx) = open(cx, Some(dir.path().to_owned()));
        let folder = cx.update(|_, cx| Folder::at(dir.path(), cx));
        assert_eq!(view.read_with(cx, |view, _| view.status.clone()), None);
        folder.update(cx, |folder, cx| folder.cut(cx));
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            let status = view.status.as_deref().unwrap();
            assert!(status.ends_with("Some are not listed."), "{status}");
            assert_eq!(view.catalog.len(), view.commands + 1);
        });
    }

    #[gpui::test]
    fn late_scan_keeps_the_highlighted_command_and_latest_query(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, None);
        let mut events = cx.events(&view);
        cx.simulate_input("term");
        cx.simulate_keystrokes("down");
        view.update(cx, |view, cx| {
            view.load(
                vec![
                    Candidate::file("term".into()),
                    Candidate::file("other".into()),
                ],
                None,
                cx,
            );
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("palette-file-other").is_none());
        cx.simulate_keystrokes("enter up enter");
        assert_eq!(events.try_recv().unwrap(), Pick::Index(2));
        assert_eq!(events.try_recv().unwrap(), Pick::File("term".into()));
        assert!(events.try_recv().is_err());
    }
}
