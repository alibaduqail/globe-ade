//! Find text in displayed rows of a diff or a connected conversation.
//! A query never starts another Git command or server request.
use crate::{
    glyph::{self, Glyph},
    press::Fixed,
    readable::Found,
    search,
    shell::reading::{Find, FindNext, FindPrevious},
    ui::{self, button},
};
use gpui::{prelude::*, *};
use gpui_component::input::{Enter, Escape, Input, InputEvent, InputState};
use std::{
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_ROWS: usize = 150_000;
const MAX_HITS: usize = 10_000;

struct Row {
    file: usize,
    row: usize,
    text: SharedString,
}

#[derive(Default)]
pub(crate) struct Index {
    rows: Vec<Row>,
    bytes: usize,
    partial: bool,
}

impl Index {
    /// Supply rows in the order in which Enter visits them. Empty lines
    /// cannot match, but their original numbers still count for scrolling.
    pub fn push(&mut self, file: usize, row: usize, text: &str) -> bool {
        if text.is_empty() {
            return true;
        }
        if self.rows.len() >= MAX_ROWS || text.len() > MAX_BYTES - self.bytes {
            self.partial();
            return false;
        }
        debug_assert!(
            self.rows
                .last()
                .is_none_or(|last| (last.file, last.row) < (file, row))
        );
        self.bytes += text.len();
        self.rows.push(Row {
            file,
            row,
            text: text.to_owned().into(),
        });
        true
    }

    pub fn partial(&mut self) {
        self.partial = true;
    }

    fn matches(&self, query: &str, stop: &AtomicBool) -> Marks {
        let query = search::Key::new(query);
        let mut hits = Vec::new();
        for line in &self.rows {
            if stop.load(Ordering::Relaxed) {
                return Marks::default();
            }
            // Normalization can expand a single glyph into several letters.
            // Two matches must never style overlapping bytes of that glyph.
            let mut end = 0;
            for range in search::places(&query, &line.text, false) {
                if range.start < end {
                    continue;
                }
                end = range.end;
                if hits.len() == MAX_HITS {
                    return Marks {
                        hits: hits.into(),
                        more: true,
                        at: 0,
                    };
                }
                hits.push(Hit {
                    file: line.file,
                    row: line.row,
                    text: line.text.clone(),
                    range,
                });
            }
        }
        Marks {
            hits: hits.into(),
            ..Default::default()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Hit {
    pub file: usize,
    pub row: usize,
    pub text: SharedString,
    pub range: Range<usize>,
}

/// A cheap snapshot for virtual lists. A file can change on disk between
/// indexing and opening it. Never apply old byte offsets to new text.
#[derive(Clone, Default)]
pub(crate) struct Marks {
    hits: Arc<[Hit]>,
    at: usize,
    more: bool,
}

impl Marks {
    pub fn current(&self) -> Option<&Hit> {
        self.hits.get(self.at)
    }

    pub fn row(&self, file: usize, row: usize, text: &str, shift: usize) -> Vec<Found> {
        let key = (file, row);
        let start = self.hits.partition_point(|hit| (hit.file, hit.row) < key);
        let Some(first) = self.hits.get(start) else {
            return Vec::new();
        };
        if (first.file, first.row) != key || &*first.text != text {
            return Vec::new();
        }
        self.hits[start..]
            .iter()
            .take_while(|hit| (hit.file, hit.row) == key)
            .enumerate()
            .map(|(i, hit)| {
                let range = hit.range.start + shift..hit.range.end + shift;
                (range, start + i == self.at)
            })
            .collect()
    }

    fn step(&mut self, forward: bool) {
        let count = self.hits.len();
        if count > 0 {
            let offset = if forward { 1 } else { count - 1 };
            self.at = (self.at + offset) % count;
        }
    }
}

pub(crate) enum Event {
    Changed(Option<Hit>),
    Close,
}

struct Job {
    stop: Arc<AtomicBool>,
    _task: Task<()>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub(crate) struct Finder {
    label: &'static str,
    field: Entity<InputState>,
    index: Option<Arc<Index>>,
    job: Option<Job>,
    marks: Marks,
    empty: bool,
}

impl EventEmitter<Event> for Finder {}

impl Finder {
    pub fn open(
        window: &mut Window,
        cx: &mut App,
        load: impl FnOnce(&AtomicBool) -> Index + Send + 'static,
    ) -> Entity<Self> {
        let finder = Self::new("Find in diff", window, cx);
        finder.update(cx, |finder, cx| finder.load(load, cx));
        finder
    }

    pub fn new(label: &'static str, window: &mut Window, cx: &mut App) -> Entity<Self> {
        let finder = cx.new(|cx: &mut Context<Self>| {
            let field = cx.new(|cx| InputState::new(window, cx).placeholder(label));
            cx.subscribe(&field, |this, _, event, cx| match event {
                InputEvent::Change => this.search(cx),
                InputEvent::PressEnter { shift, .. } => this.step(!shift, cx),
                _ => {}
            })
            .detach();
            Self {
                label,
                field,
                index: None,
                job: None,
                marks: Marks::default(),
                empty: true,
            }
        });
        finder
            .read(cx)
            .field
            .clone()
            .update(cx, |input, cx| input.focus(window, cx));
        finder
    }

    pub fn load(
        &mut self,
        load: impl FnOnce(&AtomicBool) -> Index + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        self.index = None;
        let stop = Arc::<AtomicBool>::default();
        let cancel = stop.clone();
        let task = cx.spawn(async move |this, cx| {
            let index = cx.background_spawn(async move { load(&cancel) }).await;
            let _ = this.update(cx, |this, cx| {
                this.index = Some(Arc::new(index));
                this.search(cx);
            });
        });
        self.job = Some(Job { stop, _task: task });
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.field.update(cx, |field, cx| {
            field.select_all(window, cx);
            field.focus(window, cx);
        });
    }

    pub fn focused(&self, window: &Window, cx: &App) -> bool {
        self.field.focus_handle(cx).is_focused(window)
    }

    pub fn marks(&self) -> Marks {
        self.marks.clone()
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        // Input during the initial read is already in the field. Read its
        // latest value when the index arrives, without cancelling the load.
        let Some(index) = self.index.clone() else {
            return;
        };
        self.job = None;
        self.marks = Marks::default();
        let query = self.field.read(cx).value();
        self.empty = query.trim().is_empty();
        cx.emit(Event::Changed(None));
        cx.notify();
        if self.empty {
            return;
        }
        let stop = Arc::<AtomicBool>::default();
        let current = stop.clone();
        let task = cx.spawn(async move |this, cx| {
            let cancel = current.clone();
            let marks = cx
                .background_spawn(async move { index.matches(&query, &cancel) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if current.load(Ordering::Relaxed) {
                    return;
                }
                this.job = None;
                this.marks = marks;
                this.reveal(cx);
            });
        });
        self.job = Some(Job { stop, _task: task });
    }

    fn reveal(&self, cx: &mut Context<Self>) {
        cx.emit(Event::Changed(self.marks.current().cloned()));
        cx.notify();
    }

    fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        if self.marks.current().is_some() {
            self.marks.step(forward);
            self.reveal(cx);
        }
    }

    pub fn status(&self) -> String {
        let Some(index) = &self.index else {
            return "Loading…".into();
        };
        if self.job.is_some() {
            return "Searching…".into();
        }
        let mut status = if self.empty {
            String::new()
        } else if self.marks.hits.is_empty() {
            "No matches".to_owned()
        } else {
            let plus = if self.marks.more { "+" } else { "" };
            format!("{} of {}{plus}", self.marks.at + 1, self.marks.hits.len())
        };
        if index.partial {
            if !status.is_empty() {
                status.push_str(" · ");
            }
            status.push_str("Partial");
        }
        status
    }
}

impl Render for Finder {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let none = self.marks.current().is_none();
        let count = self.status();
        let step = |id: &'static str, glyph: Glyph, label: &'static str, forward: bool| {
            button(id, label)
                .small()
                .quiet()
                .icon(glyph)
                .when(none, |b| b.off("No matches"))
                .acts_on(Fixed)
                .on_click(cx.listener(move |this, _, _, cx| this.step(forward, cx)))
        };
        div()
            .id("diff-find-bar")
            .debug_selector(|| "diff-find-bar".into())
            .role(Role::Search)
            .key_context("DiffFind")
            .on_action(cx.listener(|this, _: &Find, w, cx| this.focus(w, cx)))
            .on_action(cx.listener(|this, _: &FindNext, _, cx| this.step(true, cx)))
            .on_action(cx.listener(|this, _: &FindPrevious, _, cx| this.step(false, cx)))
            .capture_action(cx.listener(|_, _: &Escape, _, cx| {
                cx.stop_propagation();
                cx.emit(Event::Close);
            }))
            .on_action(|_: &Enter, _, cx| cx.stop_propagation())
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(4.))
            .px(px(8.))
            .py(px(4.))
            .bg(ui::RAISED)
            .border_b_1()
            .border_color(ui::BORDER)
            .child(glyph::SEARCH.draw(ui::pt(15.), ui::MUTED))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .debug_selector(|| "diff-find-input".into())
                    .child(
                        Input::new(&self.field)
                            .appearance(false)
                            .bordered(false)
                            .aria_label(self.label),
                    ),
            )
            .child(
                div()
                    .id("diff-find-count")
                    .debug_selector(|| "diff-find-count".into())
                    .role(Role::Status)
                    .aria_label(count.clone())
                    .flex_shrink_0()
                    .px(px(4.))
                    .text_size(ui::pt(12.))
                    .text_color(ui::MUTED)
                    .child(count),
            )
            .child(step(
                "diff-find-previous",
                glyph::UP,
                "Previous match",
                false,
            ))
            .child(step("diff-find-next", glyph::DOWN, "Next match", true))
            .child(
                button("diff-find-close", "Close search")
                    .icon(glyph::CLOSE)
                    .small()
                    .quiet()
                    .acts_on(Fixed)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Close))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Index, MAX_BYTES, MAX_HITS};
    use std::sync::atomic::AtomicBool;

    #[test]
    fn results_use_displayed_utf8_offsets_and_skip_stale_lines() {
        let mut index = Index::default();
        index.push(0, 0, "No changes");
        let text = "ب Café, CAFE";
        index.push(2, 14, text);
        index.push(3, 1, "cafe");
        let mut marks = index.matches("cafe", &AtomicBool::default());
        let first = marks.current().unwrap();
        assert_eq!((first.file, first.row), (2, 14));
        assert_eq!(&text[first.range.clone()], "Café");
        let shift = '\u{200e}'.len_utf8();
        let marked = marks.row(2, 14, text, shift);
        let shown = format!("\u{200e}{text}");
        assert_eq!(&shown[marked[0].0.clone()], "Café");
        assert_eq!(&shown[marked[1].0.clone()], "CAFE");
        assert!(marked[0].1 && !marked[1].1);
        assert!(marks.row(2, 14, "changed", 0).is_empty());
        assert!(marks.row(2, 15, text, 0).is_empty());
        assert!(marks.row(1, 14, text, 0).is_empty());
        marks.step(false);
        assert_eq!(marks.current().unwrap().file, 3);
        marks.step(true);
        assert_eq!(marks.at, 0);
        marks.step(true);
        assert!(marks.row(2, 14, text, shift)[1].1);
    }

    #[test]
    fn one_glyph_cannot_be_highlighted_twice() {
        let mut index = Index::default();
        index.push(0, 1, ".…");
        let marks = index.matches("..", &AtomicBool::default());
        assert_eq!(marks.row(0, 1, ".…", 0), vec![(0..4, true)]);
    }

    #[test]
    fn search_stops_at_explicit_limits_and_cancellation() {
        let mut index = Index::default();
        for i in 0..6 {
            assert!(index.push(0, i, &"x".repeat(2048)));
        }
        let matches = index.matches("x", &AtomicBool::default());
        assert!(matches.more);
        assert_eq!(matches.hits.len(), MAX_HITS);
        assert!(index.matches("x", &AtomicBool::new(true)).hits.is_empty());
        index.bytes = MAX_BYTES - 1;
        assert!(!index.push(0, 6, "ø"));
        assert!(index.partial);
    }
}
