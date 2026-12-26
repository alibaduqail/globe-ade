//! Finds words in the thread. The search reads the same rows that the list
//! draws, away from the thread that draws, so what it counts is what it marks.
use super::{Body, Key, Live, MAP_WIDTH, Section, paging::Jump, steps::speaks};
use crate::{
    glyph::{self, Glyph},
    press::Fixed,
    readable::Found,
    search,
    ui::{self, button},
};
use globe_core::{
    readable::{Work, visible},
    session::{ItemContent, Outcome, Session, Turn, TurnState},
};
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputEvent, InputState};
use std::{
    ops::Range,
    path::{Path, PathBuf},
    time::Duration,
};

/// More than anyone steps through.
const MOST: usize = 10_000;
/// While the agent works, the thread changes many times in a second.
const REST: Duration = Duration::from_millis(400);

/// The query has changed, and the search needs the thread. Only the chat has
/// it, because holding it would copy a reply that is still being written.
pub(crate) struct Look;
impl EventEmitter<Look> for Live {}

/// A place in the thread that has the words.
#[derive(Clone, Debug, PartialEq)]
struct Match {
    key: Key,
    /// The row of the section, once the section is open.
    part: usize,
    range: Range<usize>,
    /// About how far down the row it is, from 0 to 1.
    depth: f32,
}

/// Where something was said in a thread.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct Place(Key);

/// Something that the user or an agent said.
pub(crate) struct Passage {
    pub place: Place,
    /// The user wrote it.
    pub yours: bool,
    /// It is drawn from Markdown, so nobody sees the signs around its words.
    pub markdown: bool,
    pub text: String,
}

/// What was said in a thread, without what the agent did in between.
pub(crate) fn said(session: &Session) -> Vec<Passage> {
    let asking: Vec<_> = session.asking().cloned().collect();
    let mut passages = Vec::new();
    for (i, turn) in session.turns().iter().enumerate() {
        let prompt = turn
            .prompt
            .as_deref()
            .filter(|text| !text.trim().is_empty());
        passages.extend(prompt.map(|text| Passage {
            place: Place(Key::Prompt(i)),
            yours: true,
            markdown: false,
            text: text.to_owned(),
        }));
        for item in turn.items.iter().filter(|item| speaks(item)) {
            let mut section = Section::new(Key::Item(item.block));
            section.update_item(item, session, &[]);
            // A question or a plan is closed until the user opens it.
            if let Some(details) = &mut section.details {
                details.expanded = true;
                if details.unopened.take().is_some() {
                    section.fill_details(item, &[], &asking);
                }
            }
            let text = match &item.content {
                ItemContent::Text(text) => text.clone(),
                _ => {
                    let parts = (0..section.len()).filter_map(|part| section.text(part));
                    parts.collect::<Vec<_>>().join("\n")
                }
            };
            passages.push(Passage {
                place: Place(section.key),
                yours: false,
                markdown: matches!(item.content, ItemContent::Text(_)),
                text,
            });
        }
    }
    passages
}

pub(super) struct Find {
    field: Entity<InputState>,
    /// Where these words are to be shown, once the thread has been read.
    aim: Option<(Key, search::Key)>,
    /// What had the focus before.
    back: Option<FocusHandle>,
    /// What the matches are for.
    query: search::Key,
    matches: Vec<Match>,
    at: Option<usize>,
    /// The section that was opened to show the match in it.
    opened: Option<(Key, Unfolded)>,
    looking: Option<Task<()>>,
    /// The thread has changed since the first search for these words began.
    stale: bool,
}

/// What had to be opened for a match.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Unfolded {
    /// The line of several steps that it is under.
    steps: Option<Key>,
    /// The step itself.
    step: bool,
}

/// Why a turn has no reply, or only part of one.
pub(super) fn notice(turn: &Turn) -> Option<String> {
    let TurnState::Finished(outcome) = &turn.state else {
        return None;
    };
    match outcome {
        Outcome::Completed if turn.items.is_empty() => Some("No reply".to_owned()),
        Outcome::Completed => None,
        Outcome::Failed { errors } if errors.is_empty() => Some("Turn failed".to_owned()),
        Outcome::Failed { errors } => Some(errors.join("\n")),
        Outcome::Abandoned => Some(
            turn.reason
                .clone()
                .unwrap_or_else(|| "The reply was cut off.".to_owned()),
        ),
        Outcome::Interrupted => Some("Stopped".to_owned()),
    }
}

/// Looks through the whole thread. It builds the rows of one section at a time.
fn look(session: &Session, folders: &[PathBuf], query: &search::Key) -> Vec<Match> {
    let folders: Vec<&Path> = folders.iter().map(PathBuf::as_path).collect();
    let asking: Vec<_> = session.asking().cloned().collect();
    let mut found = Vec::new();
    let plain = |key, text: &str| {
        let mut section = Section::new(key);
        section.body = Body::plain(text);
        section
    };
    for (i, turn) in session.turns().iter().enumerate() {
        if let Some(prompt) = &turn.prompt {
            plain(Key::Prompt(i), prompt).search(query, &mut found);
        }
        for item in &turn.items {
            let mut section = Section::new(Key::Item(item.block));
            section.update_item(item, session, &folders);
            if let Some(details) = &mut section.details {
                details.expanded = true;
                if details.unopened.take().is_some() {
                    section.fill_details(item, &folders, &asking);
                }
            } else if !speaks(item) {
                continue;
            }
            section.search(query, &mut found);
        }
        if let Some(text) = notice(turn) {
            plain(Key::Notice(i), &visible(&text)).search(query, &mut found);
        }
        if found.len() >= MOST {
            found.truncate(MOST);
            break;
        }
    }
    found
}

/// About how far down `text` a place in it is once the text is laid out.
fn depth(text: &str, at: usize) -> f32 {
    let lines = |text: &str| -> usize {
        let lines = text.split('\n').map(|line| line.len().div_ceil(95).max(1));
        lines.sum()
    };
    (lines(&text[..at]) - 1) as f32 / lines(text) as f32
}

impl Section {
    /// The text of a row as it is drawn, or `None` for a row that only names
    /// what is under it.
    pub(super) fn text(&self, part: usize) -> Option<SharedString> {
        let Some(details) = &self.details else {
            let speaks = matches!(self.key, Key::Prompt(_) | Key::Item(_) | Key::Notice(_));
            return speaks.then(|| self.body.part(part));
        };
        let part = part.checked_sub(1)?;
        if let Some(piece) = details.input.get(part) {
            return Some(piece.text.clone());
        }
        let part = part - details.input.len();
        Some(match part.checked_sub(self.body.len()) {
            None => visible(&self.body.part(part)).into_owned().into(),
            Some(part) => details.output.as_ref()?.part(part),
        })
    }

    /// The places in a row that have the words.
    fn places(&self, part: usize, query: &search::Key) -> Vec<Range<usize>> {
        let Some(text) = self.text(part) else {
            return Vec::new();
        };
        let markdown = matches!(self.key, Key::Item(_)) && self.details.is_none();
        let mut places = search::places(query, &text, markdown);
        if markdown && !places.is_empty() {
            // The row before has these words too, and shows them.
            let (_, repeated) = self.body.place(part);
            places.retain(|place| place.start >= repeated);
        }
        places
    }

    fn search(&self, query: &search::Key, found: &mut Vec<Match>) {
        let before = found.len();
        for part in 0..self.len() {
            let places = self.places(part, query);
            if places.is_empty() {
                continue;
            }
            let text = self.text(part).unwrap_or_default();
            found.extend(places.into_iter().map(|range| Match {
                key: self.key,
                part,
                depth: depth(&text, range.start),
                range,
            }));
        }
        self.search_across(query, found);
        found[before..].sort_by_key(|found| (found.part, found.range.start));
    }

    /// Finds words that go on in the next line of a plan, where each line is a row. The
    /// first of the two shows where they begin.
    fn search_across(&self, query: &search::Key, found: &mut Vec<Match>) {
        let details = self.details.as_ref();
        let Some(details) = details.filter(|d| d.work == Some(Work::Plan)) else {
            return;
        };
        for (i, pair) in details.input.windows(2).enumerate() {
            let (first, next) = (&pair[0].text, &pair[1].text);
            let both = format!("{first}\n{next}");
            let places = search::places(query, &both, false).into_iter();
            let across = places.filter(|at| at.start < first.len() && at.end > first.len() + 1);
            found.extend(across.map(|at| Match {
                key: self.key,
                part: i + 1,
                depth: depth(first, at.start),
                range: at.start..first.len(),
            }));
        }
    }
}

impl Live {
    /// Opens the search, or selects its words to write others.
    pub(crate) fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_none() {
            let field = cx.new(|cx| InputState::new(window, cx).placeholder("Find in the thread"));
            cx.subscribe_in(&field, window, |live, _, event, _, cx| match event {
                InputEvent::Change => cx.emit(Look),
                InputEvent::PressEnter { shift, .. } => live.step_match(!shift, cx),
                _ => {}
            })
            .detach();
            self.find = Some(Find {
                field,
                aim: None,
                back: window.focused(cx),
                query: search::Key::default(),
                matches: Vec::new(),
                at: None,
                opened: None,
                looking: None,
                stale: false,
            });
        }
        if let Some(find) = &self.find {
            find.field.update(cx, |field, cx| {
                field.select_all(window, cx);
                field.focus(window, cx);
            });
        }
        cx.notify();
    }

    /// Opens the search on these words, at a place that has them. The transcript
    /// may still have to be read.
    pub(crate) fn find_at(
        &mut self,
        Place(key): Place,
        words: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_find(window, cx);
        let Some(find) = &mut self.find else { return };
        find.query = search::Key::default();
        find.aim = Some((key, search::Key::new(words.trim())));
        let words = words.to_owned();
        find.field
            .update(cx, |field, cx| field.set_value(words, window, cx));
        cx.emit(Look);
    }

    pub(crate) fn finding(&self) -> bool {
        self.find.is_some()
    }

    /// Whether the keyboard is in the conversation.
    pub(crate) fn focused(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
    }

    pub(crate) fn find_focused(&self, window: &Window, cx: &App) -> bool {
        let field = self.find.as_ref().map(|find| find.field.focus_handle(cx));
        field.is_some_and(|field| field.is_focused(window))
    }

    /// Leaves the thread where the search has brought it.
    pub(crate) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.find_focused(window, cx);
        if let Some(find) = self.find.take()
            && focused
            && let Some(back) = find.back
        {
            back.focus(window, cx);
        }
        cx.notify();
    }

    /// Searches the thread for what is in the field. The last answer stays on
    /// screen until the new one is there.
    pub(crate) fn look(&mut self, session: Session, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        let query = search::Key::new(find.field.read(cx).value().trim());
        // Whoever comes from a list of places waits for nothing.
        let aimed = find.aim.as_ref().is_some_and(|(_, words)| *words == query);
        let again = query == find.query && !aimed;
        if query.is_empty() {
            (find.query, find.at, find.looking) = (query, None, None);
            find.matches.clear();
            return cx.notify();
        }
        let folders = self.folders.clone();
        find.looking = Some(cx.spawn(async move |live, cx| {
            if again {
                cx.background_executor().timer(REST).await;
            }
            let search = cx.background_spawn(async move {
                let found = look(&session, &folders, &query);
                (query, found, session.turns().is_empty())
            });
            let (query, found, empty) = search.await;
            let _ = live.update(cx, |live, cx| live.found(query, found, empty, cx));
        }));
    }

    /// Searches again because the thread has changed.
    pub(super) fn look_again(&mut self, session: &Session, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        if !find.query.is_empty() {
            self.look(session.clone(), cx);
        } else if find.looking.is_some() {
            // To begin again now could go on for as long as the agent writes.
            find.stale = true;
        }
    }

    /// Takes the answer of a search. The thread was `empty` if its transcript was
    /// still to come.
    fn found(
        &mut self,
        query: search::Key,
        matches: Vec<Match>,
        empty: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(find) = &mut self.find else { return };
        let old = find.at.and_then(|at| find.matches.get(at)).cloned();
        let same = find.query == query;
        find.looking = None;
        if std::mem::take(&mut find.stale) {
            cx.emit(Look);
        }
        (find.query, find.matches, find.at) = (query, matches, None);
        if let Some((key, words)) = &find.aim {
            let there = find.matches.iter().position(|found| found.key == *key);
            let over = !empty || *words != find.query;
            if over {
                find.aim = None;
            }
            if let Some(there) = there {
                return self.show_match(there, cx);
            }
        }
        if same && let Some(old) = old {
            // New text moves nobody.
            find.at = find.matches.iter().position(|found| *found == old);
            if find.at.is_some() {
                return cx.notify();
            }
        }
        // The first one from the top of the page on, or else the last before it.
        let top = {
            let drift = self.drift.borrow();
            drift.row_at(drift.offset())
        };
        let rows = self.match_rows();
        let next = rows.iter().position(|(row, _)| *row >= top);
        let next = next.or(rows.len().checked_sub(1));
        match next {
            Some(next) if !same => self.show_match(next, cx),
            next => {
                if let Some(find) = &mut self.find {
                    find.at = next;
                }
                cx.notify();
            }
        }
    }

    pub(super) fn step_match(&mut self, on: bool, cx: &mut Context<Self>) {
        let Some(find) = &self.find else { return };
        let Some(last) = find.matches.len().checked_sub(1) else {
            return;
        };
        let next = match find.at {
            Some(at) if on && at < last => at + 1,
            Some(_) if on => 0,
            Some(at) => at.checked_sub(1).unwrap_or(last),
            None => 0,
        };
        self.show_match(next, cx);
    }

    fn place_of(&self, key: Key) -> Option<usize> {
        self.sections.iter().position(|section| section.key == key)
    }

    /// Goes to a match, and opens the steps that it is in. Those that were
    /// opened for the last one close again.
    fn show_match(&mut self, next: usize, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        let Some(found) = find.matches.get(next).cloned() else {
            return;
        };
        find.at = Some(next);
        cx.notify();
        if find
            .opened
            .as_ref()
            .is_none_or(|(key, _)| *key != found.key)
        {
            if let Some((key, unfolded)) = find.opened.take() {
                self.fold_again(key, unfolded, cx);
            }
            self.unfold_for(found.key, cx);
        }
        let Some(section) = self.place_of(found.key).map(|ix| &self.sections[ix]) else {
            return;
        };
        let row = section.start + found.part.min(section.len().saturating_sub(1));
        self.jump = Some(Jump::Row {
            row,
            part: found.depth,
            below: 0.3,
        });
    }

    fn unfold_for(&mut self, key: Key, cx: &mut Context<Self>) {
        let Some(at) = self.place_of(key) else { return };
        let mut unfolded = Unfolded {
            steps: None,
            step: false,
        };
        if self.sections[at].folded
            && let Some(head) = self.sections[..at].iter().rposition(|s| s.steps.is_some())
        {
            unfolded.steps = Some(self.sections[head].key);
            self.toggle(head, cx);
        }
        let details = self.sections[at].details.as_ref();
        if details.is_some_and(|details| !details.expanded) {
            unfolded.step = true;
            self.toggle(at, cx);
        }
        if let Some(find) = &mut self.find
            && (unfolded.step || unfolded.steps.is_some())
        {
            find.opened = Some((key, unfolded));
        }
    }

    /// Leaves alone what the user has closed since.
    fn fold_again(&mut self, key: Key, unfolded: Unfolded, cx: &mut Context<Self>) {
        if unfolded.step
            && let Some(at) = self.place_of(key)
            && !self.sections[at].folded
            && let Some(details) = &self.sections[at].details
            && details.expanded
        {
            self.toggle(at, cx);
        }
        if let Some(head) = unfolded.steps.and_then(|head| self.place_of(head))
            && let Some(steps) = &self.sections[head].steps
            && !steps.folds()
        {
            self.toggle(head, cx);
        }
    }

    /// The places in a row to mark, and which of them the user is at.
    pub(super) fn marks(&self, section: &Section, part: usize) -> Vec<Found> {
        let Some(find) = self.find.as_ref().filter(|find| !find.query.is_empty()) else {
            return Vec::new();
        };
        let at = find.at.and_then(|at| find.matches.get(at));
        let at = at.filter(|at| at.key == section.key && at.part == part);
        let places = section.places(part, &find.query).into_iter();
        places
            .map(|place| {
                let here = at.is_some_and(|at| at.range == place);
                (place, here)
            })
            .collect()
    }

    /// The row of each match, for the map, and whether the user is at it. One in
    /// closed steps is at their line.
    pub(super) fn match_rows(&self) -> Vec<(usize, bool)> {
        let Some(find) = &self.find else {
            return Vec::new();
        };
        let mut rows = Vec::with_capacity(find.matches.len());
        // Both are in the order of the thread.
        let mut from = 0;
        for (i, found) in find.matches.iter().enumerate() {
            let rest = self.sections[from..].iter();
            // One that is gone since the search is left out.
            let Some(on) = rest.into_iter().position(|s| s.key == found.key) else {
                continue;
            };
            from += on;
            let section = &self.sections[from];
            let row = match section.folded {
                true => section.start.saturating_sub(1),
                false => section.start + found.part.min(section.len().saturating_sub(1)),
            };
            rows.push((row, find.at == Some(i)));
        }
        rows
    }

    pub(super) fn find_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let find = self.find.as_ref()?;
        let none = find.matches.is_empty();
        let count = match (find.at, find.matches.len()) {
            _ if find.query.is_empty() && find.looking.is_some() => "Searching…".to_owned(),
            _ if find.query.is_empty() => String::new(),
            (_, 0) => "No matches".to_owned(),
            (at, MOST) => format!("{} of {MOST}+", at.map_or(0, |at| at + 1)),
            (at, count) => format!("{} of {count}", at.map_or(0, |at| at + 1)),
        };
        let step = |id: &'static str, icon: Glyph, name: &'static str, on: bool| {
            button(id, name)
                .icon(icon)
                .small()
                .quiet()
                .when(none, |button| button.off("No matches"))
                .acts_on(Fixed)
                .on_click(cx.listener(move |live, _, _, cx| live.step_match(on, cx)))
        };
        Some(
            div()
                .debug_selector(|| "find-bar".into())
                .key_context("Conversation")
                .absolute()
                .top(px(8.))
                .left(px(8.))
                .right(px(MAP_WIDTH + 6.))
                .flex()
                .justify_end()
                .child(
                    div()
                        .id("find")
                        .role(Role::Search)
                        .occlude()
                        .on_key_down(cx.listener(|live, event: &KeyDownEvent, window, cx| {
                            if event.keystroke.key == "escape" {
                                cx.stop_propagation();
                                live.close_find(window, cx);
                            }
                        }))
                        .w(ui::pt(390.))
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .p(px(5.))
                        .rounded(px(12.))
                        .bg(ui::RAISED)
                        .border_1()
                        .border_color(ui::BORDER)
                        .shadow_lg()
                        .text_size(ui::pt(13.))
                        .child(
                            div().flex_1().min_w_0().child(
                                Input::new(&find.field)
                                    .appearance(false)
                                    .bordered(false)
                                    .aria_label("Find in the thread"),
                            ),
                        )
                        .child(
                            div()
                                .id("find-count")
                                .debug_selector(|| "find-count".into())
                                .role(Role::Status)
                                .aria_label(count.clone())
                                .flex_shrink_0()
                                .px(px(6.))
                                .text_size(ui::pt(12.))
                                .text_color(ui::MUTED)
                                .child(count),
                        )
                        .child(step("find-previous", glyph::UP, "Previous match", false))
                        .child(step("find-next", glyph::DOWN, "Next match", true))
                        .child(
                            button("find-close", "Close the search")
                                .icon(glyph::CLOSE)
                                .small()
                                .quiet()
                                .acts_on(Fixed)
                                .on_click(cx.listener(|live, _, w, cx| live.close_find(w, cx))),
                        ),
                ),
        )
    }

    #[cfg(test)]
    pub(crate) fn find_state(&self) -> (Option<usize>, usize) {
        let find = self.find.as_ref().expect("an open search");
        assert!(find.looking.is_none());
        (find.at, find.matches.len())
    }
}
