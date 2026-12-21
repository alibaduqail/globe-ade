//! The shell owns command targets. The palette only ranks and selects them.
use crate::files;
use gpui::{prelude::*, *};
use gpui_component::input::{Enter, Escape, Input, InputEvent, InputState, MoveDown, MoveUp};
use std::path::PathBuf;

pub(crate) struct Entry {
    pub title: String,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Pick {
    Cancel,
    Index(usize),
    File(PathBuf),
}

struct Candidate {
    entry: Entry,
    pick: Pick,
    lower_title: String,
    lower_detail: String,
}

impl Candidate {
    fn new(entry: Entry, pick: Pick) -> Self {
        Self {
            lower_title: entry.title.to_lowercase(),
            lower_detail: entry.detail.to_lowercase(),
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

    fn rank(&self, query: &str) -> Option<u8> {
        if query.is_empty() || self.lower_title == query {
            Some(0)
        } else if self.lower_title.starts_with(query) {
            Some(1)
        } else if self.lower_title.contains(query) {
            Some(2)
        } else if query
            .split_whitespace()
            .all(|word| self.lower_title.contains(word) || self.lower_detail.contains(word))
        {
            Some(3)
        } else {
            None
        }
    }
}

pub(crate) struct Palette {
    search: Entity<InputState>,
    catalog: Vec<Candidate>,
    // Catalog positions stay stable when files arrive and break ties in shell order.
    results: Vec<(u8, usize)>,
    cursor: usize,
    scroll: UniformListScrollHandle,
    status: Option<String>,
}

impl EventEmitter<Pick> for Palette {}

impl Palette {
    pub(crate) fn new(
        entries: Vec<Entry>,
        cwd: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search commands, spaces, threads and files")
        });
        cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.filter(None, cx);
            }
        })
        .detach();

        let mut palette = Self {
            search,
            catalog: entries
                .into_iter()
                .enumerate()
                .map(|(i, entry)| Candidate::new(entry, Pick::Index(i)))
                .collect(),
            results: Vec::new(),
            cursor: 0,
            scroll: UniformListScrollHandle::new(),
            status: None,
        };
        palette.filter(None, cx);
        if let Some(root) = cwd {
            palette.status = Some("Looking for files…".into());
            cx.spawn(async move |this, cx| {
                let files = cx
                    .background_spawn(async move {
                        files::scan(&root)
                            .map(|paths| paths.into_iter().map(Candidate::file).collect())
                    })
                    .await;
                let _ = this.update(cx, |this, cx| this.load(files, cx));
            })
            .detach();
        }
        palette
    }

    pub(crate) fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.search.focus_handle(cx)
    }

    fn load(&mut self, files: Result<Vec<Candidate>, String>, cx: &mut Context<Self>) {
        match files {
            Ok(files) => {
                let selected = self.results.get(self.cursor).map(|&(_, index)| index);
                self.catalog.extend(files);
                self.status = None;
                self.filter(selected, cx);
            }
            Err(error) => {
                self.status = Some(error);
                cx.notify();
            }
        }
    }

    fn filter(&mut self, selected: Option<usize>, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value().trim().to_lowercase();
        self.results.clear();
        self.results.extend(
            self.catalog
                .iter()
                .enumerate()
                .filter_map(|(index, candidate)| candidate.rank(&query).map(|rank| (rank, index))),
        );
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
            .aria_label(format!("{} · {}", entry.title, entry.detail))
            .aria_selected(i == self.cursor)
            .w_full()
            .h(px(34.))
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(10.))
            .rounded(px(7.))
            .cursor_pointer()
            .when(i == self.cursor, |el| el.bg(rgb(0x443c5d)))
            .hover(|el| el.bg(rgb(0x51476f)))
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
                    .text_size(px(12.))
                    .text_color(rgb(0xc3bed3))
                    .child(entry.detail.clone()),
            )
            .on_click(move |_, _, cx| {
                palette.update(cx, |this, cx| {
                    if this
                        .results
                        .get(i)
                        .is_some_and(|&(_, current)| current == index)
                    {
                        this.choose(this.catalog[index].pick.clone(), cx);
                    }
                })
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
            .border_color(rgba(0xffffff23))
            .bg(rgb(0x24242d))
            .shadow_lg()
            .text_color(rgb(0xf4f0fd))
            .text_size(px(13.))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.step(true, cx)))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.step(false, cx)))
            .capture_action(cx.listener(|this, _: &Escape, _, cx| this.choose(Pick::Cancel, cx)))
            .capture_action(cx.listener(|this, _: &Enter, _, cx| {
                cx.stop_propagation();
                if let Some(&(_, index)) = this.results.get(this.cursor) {
                    this.choose(this.catalog[index].pick.clone(), cx);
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
                                Input::new(&self.search)
                                    .cleanable(true)
                                    .aria_label("Search commands, spaces, threads and files"),
                            ),
                    )
                    .child(
                        div()
                            .id("palette-cancel")
                            .debug_selector(|| "palette-cancel".into())
                            .role(Role::Button)
                            .aria_label("Close command bar")
                            .cursor_pointer()
                            .rounded(px(6.))
                            .p(px(6.))
                            .hover(|el| el.bg(rgba(0xffffff16)))
                            .child("Cancel")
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
                                    .text_color(rgb(0xc3bed3))
                                    .child("No matches"),
                            )
                        },
                        |el| el.child(rows),
                    ),
            )
            .child(
                div()
                    .px(px(5.))
                    .truncate()
                    .text_size(px(12.))
                    .text_color(rgb(0xbab5ca))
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
    use super::{Candidate, Entry, Palette, Pick};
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
                ("Terminal test", "Archived thread"),
                ("Term", "Space"),
            ]
            .into_iter()
            .map(|(title, detail)| Entry {
                title: title.into(),
                detail: detail.into(),
            })
            .collect();
            let view = cx.new(|cx| Palette::new(entries, cwd, window, cx));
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
        assert_eq!(events.try_recv().unwrap(), Pick::Cancel);
        click(cx, "palette-cancel");
        assert_eq!(events.try_recv().unwrap(), Pick::Cancel);
        assert!(events.try_recv().is_err());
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
    fn late_scan_keeps_the_highlighted_command_and_latest_query(cx: &mut TestAppContext) {
        let (view, cx) = open(cx, None);
        let mut events = cx.events(&view);
        cx.simulate_input("term");
        cx.simulate_keystrokes("down");
        view.update(cx, |view, cx| {
            view.load(
                Ok(vec![
                    Candidate::file("term".into()),
                    Candidate::file("other".into()),
                ]),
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
