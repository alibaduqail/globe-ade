//! Finds what was said in any thread.
//!
//! The words are read from the saved threads when it opens and go when it closes,
//! so no index can be out of date and nothing is kept for a search nobody makes.
use super::{Shell, status};
use crate::{
    chat::Chat,
    glyph,
    history::millis,
    live::{Passage, Place, said},
    press::{Fixed, Press, Subject},
    search::{self, Key},
    ui::{self, button},
};
use globe_engine::thread::Transcript;
use gpui::{prelude::*, *};
use gpui_component::input::{
    Enter, Escape, IndentInline, Input, InputEvent, InputState, MoveDown, MoveUp, OutdentInline,
};
use std::{
    collections::{HashMap, VecDeque},
    ops::Range,
    sync::Arc,
    time::{Duration, SystemTime},
};

/// Threads that are read side by side.
const LANES: usize = 4;
/// How long what was read meanwhile waits to be searched too.
const REST: Duration = Duration::from_millis(120);
/// The threads that are listed, and the places of each.
const THREADS: usize = 200;
const PLACES: usize = 3;
/// What comes before the words in the line that shows them, in characters, and
/// how long that line is.
const BEFORE: usize = 32;
const LINE: usize = 220;

/// A thread to look through, the one used last first.
#[derive(Clone)]
struct Source {
    chat: WeakEntity<Chat>,
    title: SharedString,
    name: Key,
    /// Its space and when it was used.
    around: SharedString,
}

struct Said {
    passage: Passage,
    key: Key,
}

#[derive(Clone)]
enum Words {
    Unread,
    Read(Arc<Vec<Said>>),
    Unreadable,
}

/// A line that has the words.
#[derive(Clone, Debug)]
struct Line {
    place: Place,
    yours: bool,
    text: SharedString,
    marks: Vec<Range<usize>>,
    /// What to look for in the thread, because that finds only whole phrases.
    find: String,
}

struct Hit {
    source: Source,
    lines: Vec<Line>,
    /// How many places there are, also those that are not listed.
    places: usize,
}

/// A [`Hit`] with the place of its thread among those that were searched.
struct Found {
    source: usize,
    lines: Vec<Line>,
    places: usize,
}

/// A row that stays chosen while the results change.
#[derive(Clone)]
struct Chosen {
    target: Target,
    /// It is the row of the thread, which leads to its first place as the row of that
    /// place does.
    named: bool,
}

#[derive(Clone, Copy)]
enum Row {
    Thread(usize),
    Line(usize, usize),
}

/// A thread, and the place in it with the words to find there.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(super) struct Target {
    thread: EntityId,
    at: Option<(Place, String)>,
}

impl Subject for Target {}

pub(super) enum Answer {
    Cancel,
    Go(Target),
}

pub(super) struct Recall {
    field: Entity<InputState>,
    sources: Vec<Source>,
    words: Vec<Words>,
    /// Threads that are still to be read.
    left: usize,
    query: Key,
    hits: Vec<Hit>,
    rows: Vec<Row>,
    cursor: usize,
    /// What the user chose, now or in the last search. Without it, the first row is.
    chosen: Option<Chosen>,
    scroll: UniformListScrollHandle,
    /// More was read while a search ran.
    behind: bool,
    looking: Option<Task<()>>,
    /// What is still to be read, and by whom.
    waiting: VecDeque<(EntityId, Transcript)>,
    lanes: Vec<Task<()>>,
}

impl EventEmitter<Answer> for Recall {}

/// A reply as somebody reads it, without the signs for bold text, code and headings. What
/// is code stays as it is, and so does everything if the query has such a sign.
fn without_signs(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut rest = text;
    // Where a pair of stars ends, counted from the end of the text.
    let mut closes = None;
    while let Some(next) = rest.chars().next() {
        let begins = plain.is_empty() || plain.ends_with('\n');
        let ticks = rest.len() - rest.trim_start_matches('`').len();
        if ticks > 0 {
            let sign = &rest[..ticks];
            rest = &rest[ticks..];
            // The first line of a block names its language.
            if begins && ticks >= 3 {
                rest = rest.split_once('\n').map_or("", |(_, code)| code);
            }
            let end = rest.find(sign).unwrap_or(rest.len());
            plain.push_str(&rest[..end]);
            rest = rest[end..].strip_prefix(sign).unwrap_or("");
            continue;
        }
        let marks = rest.len() - rest.trim_start_matches('#').len();
        if begins && (1..=6).contains(&marks) && rest[marks..].starts_with(' ') {
            rest = &rest[marks + 1..];
            continue;
        }
        if let Some(after) = rest.strip_prefix("**") {
            if closes == Some(rest.len()) {
                closes = None;
                rest = after;
                continue;
            }
            // It ends in the same paragraph, right after a word.
            let paragraph = after.split("\n\n").next().unwrap_or(after);
            let end = |(at, _): &(usize, &str)| {
                let before = paragraph[..*at].chars().next_back();
                before.is_some_and(|c| !c.is_whitespace())
            };
            let opens = after.chars().next().is_some_and(|c| !c.is_whitespace());
            let end = paragraph.match_indices("**").find(end).filter(|_| opens);
            if closes.is_none()
                && let Some((at, _)) = end
            {
                closes = Some(after.len() - at);
                rest = after;
                continue;
            }
            plain.push_str("**");
            rest = after;
            continue;
        }
        plain.push(next);
        rest = &rest[next.len_utf8()..];
    }
    plain
}

/// A line of `text` around the words that it is listed for, and where they are in it.
fn line(said: &Said, query: &Key, words: &[Key]) -> Line {
    let markdown = said.passage.markdown;
    // The thread is searched as it was written, and the line reads as it is drawn.
    let there = !search::places(query, &said.passage.text, markdown).is_empty();
    let signs = query.to_string().contains(['*', '`', '#']);
    let plain = match markdown && !signs {
        true => Some(without_signs(&said.passage.text)),
        false => None,
    };
    let markdown = markdown && signs;
    let text = plain.as_deref().unwrap_or(&said.passage.text);
    let whole = search::places(query, text, markdown).into_iter();
    let whole = whole.map(|place| place.start).next();
    // Other words can be in the name or in another message. A long one is the least
    // likely to be everywhere.
    let here = words.iter().filter(|word| said.key.holds(word));
    let longest = here
        .max_by_key(|word| word.len())
        .cloned()
        .unwrap_or_default();
    let at = whole.or_else(|| {
        let places = search::places(&longest, text, markdown);
        places.first().map(|place| place.start)
    });
    let at = at.unwrap_or(0);
    let before = text[..at].char_indices().rev();
    let mut start = before.take(BEFORE).last().map_or(at, |(start, _)| start);
    if start > 0 {
        // It begins with a whole word, if there is one.
        let mut letters = text[start..at].char_indices();
        let gap = letters.find(|(_, c)| c.is_whitespace());
        start += gap.map_or(0, |(gap, space)| gap + space.len_utf8());
    }
    let shown = text[start..].chars().take(LINE);
    let shown: String = shown
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .collect();
    let cut = if start > 0 { "…" } else { "" };
    let shown = globe_core::readable::visible(shown.trim()).into_owned();
    let text = format!("{cut}{shown}");
    let mut marks: Vec<_> = match whole {
        Some(_) => search::places(query, &text, false),
        None => Vec::new(),
    };
    if marks.is_empty() {
        let each = words.iter();
        marks = each
            .flat_map(|word| search::places(word, &text, false))
            .collect();
        marks.sort_unstable_by_key(|mark| (mark.start, mark.end));
        // Words that share letters are marked as one.
        marks.dedup_by(|next, mark| {
            let joined = next.start < mark.end;
            if joined {
                mark.end = mark.end.max(next.end);
            }
            joined
        });
    }
    Line {
        place: said.passage.place,
        yours: said.passage.yours,
        text: text.into(),
        marks,
        find: if there { query } else { &longest }.to_string(),
    }
}

/// How well a thread fits, the best first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Fit {
    /// The query as it is typed.
    Whole,
    /// All its words, in one message or in the name.
    Together,
    /// Each word somewhere, in a message or in the name.
    Spread,
}

/// The first of these and the last ones, because what was decided comes at the end.
fn ends(all: &[usize], room: usize) -> impl Iterator<Item = usize> {
    let first = all.first().copied().filter(|_| room > 0);
    let last = all.len().saturating_sub(room.saturating_sub(1)).max(1);
    first.into_iter().chain(all.iter().skip(last).copied())
}

/// The messages to list for a thread, each with the words that it is there for.
struct Fitting {
    fit: Fit,
    listed: Vec<(usize, Vec<Key>)>,
    /// How many have the words.
    places: usize,
}

fn fit(name: &Key, said: &[Said], query: &Key, words: &[Key]) -> Option<Fitting> {
    let has = |i: &usize| search::matches(query, &[&said[*i].key]);
    let has: Vec<usize> = (0..said.len()).filter(has).collect();
    if !has.is_empty() || search::matches(query, &[name]) {
        let places = has.len();
        // Also across the end of a line, or with a word of it in bold.
        let whole = |i: &usize| {
            let Said { passage, key } = &said[*i];
            key.holds(query) || !search::places(query, &passage.text, passage.markdown).is_empty()
        };
        let (whole, apart): (Vec<_>, Vec<_>) = has.into_iter().partition(whole);
        let mut listed: Vec<_> = ends(&whole, PLACES).collect();
        listed.extend(ends(&apart, PLACES - listed.len()));
        listed.sort_unstable();
        let fit = match whole.is_empty() && !name.holds(query) {
            true => Fit::Together,
            false => Fit::Whole,
        };
        let listed = listed.into_iter().map(|i| (i, words.to_vec()));
        return Some(Fitting {
            fit,
            listed: listed.collect(),
            places,
        });
    }
    let mut missing: Vec<&Key> = words.iter().filter(|word| !name.holds(word)).collect();
    let somewhere = |word: &&Key| said.iter().any(|said| said.key.holds(word));
    if !missing.iter().all(somewhere) {
        return None;
    }
    // The message with the most of the words that are still to be shown, and the last
    // of those that have as many.
    let mut listed = Vec::new();
    while !missing.is_empty() && listed.len() < PLACES {
        let count = |i: &usize| {
            missing
                .iter()
                .filter(|word| said[*i].key.holds(word))
                .count()
        };
        let best = (0..said.len()).max_by_key(count)?;
        let (there, rest) = missing
            .into_iter()
            .partition(|word| said[best].key.holds(word));
        missing = rest;
        let there: Vec<&Key> = there;
        listed.push((best, there.into_iter().cloned().collect()));
    }
    listed.sort_unstable_by_key(|(i, _)| *i);
    Some(Fitting {
        fit: Fit::Spread,
        places: listed.len(),
        listed,
    })
}

/// The threads that have every word of the query. Those that fit as well as each
/// other stay in the order they come in.
fn look(names: &[Key], read: &[Words], query: &Key) -> Vec<Found> {
    let words = query.words();
    let said = |source: usize| -> &[Said] {
        match &read[source] {
            Words::Read(said) => said,
            Words::Unread | Words::Unreadable => &[],
        }
    };
    let names = names.iter().enumerate();
    let mut fits: Vec<_> = names
        .filter_map(|(source, name)| Some((source, fit(name, said(source), query, &words)?)))
        .collect();
    fits.sort_by_key(|(_, fitting)| fitting.fit);
    fits.truncate(THREADS);
    let found = fits.into_iter().map(|(source, fitting)| {
        let listed = fitting.listed.iter();
        Found {
            source,
            lines: listed
                .map(|(i, aim)| line(&said(source)[*i], query, aim))
                .collect(),
            places: fitting.places,
        }
    });
    found.collect()
}

/// Reads what was said in one thread. Slow for a long one.
fn read(transcript: Transcript) -> Words {
    let Ok(session) = transcript.read() else {
        return Words::Unreadable;
    };
    let said = said(&session).into_iter().map(|passage| Said {
        key: Key::new(&passage.text),
        passage,
    });
    Words::Read(Arc::new(said.collect()))
}

impl Recall {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| InputState::new(window, cx).placeholder("Find in all threads"));
        cx.subscribe(&field, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.chosen = None;
                // Other words don't wait for the search for the last ones.
                this.looking = None;
                this.look(cx);
            }
        })
        .detach();
        Self {
            field,
            words: Vec::new(),
            sources: Vec::new(),
            left: 0,
            query: Key::default(),
            hits: Vec::new(),
            rows: Vec::new(),
            cursor: 0,
            chosen: None,
            scroll: UniformListScrollHandle::new(),
            behind: false,
            looking: None,
            waiting: VecDeque::new(),
            lanes: Vec::new(),
        }
    }

    /// Takes the threads there are now, and reads the ones it hasn't.
    fn cover(&mut self, sources: Vec<(Source, Transcript)>, cx: &mut Context<Self>) {
        let old = self.sources.iter().map(|source| source.chat.entity_id());
        let mut known: HashMap<_, _> = old.zip(std::mem::take(&mut self.words)).collect();
        self.sources.clear();
        self.waiting.clear();
        for (source, transcript) in sources {
            let id = source.chat.entity_id();
            let words = known.remove(&id).unwrap_or(Words::Unread);
            if matches!(words, Words::Unread) {
                self.waiting.push_back((id, transcript));
            }
            self.sources.push(source);
            self.words.push(words);
        }
        self.left = self.waiting.len();
        // One transcript at a time in each, so that other work gets its turn.
        let cores = std::thread::available_parallelism().map_or(1, usize::from);
        let lanes = LANES.min(cores / 2).max(1);
        self.lanes = (0..lanes).map(|_| self.lane(cx)).collect();
        self.look(cx);
    }

    fn lane(&self, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            while let Ok(Some((id, transcript))) =
                this.update(cx, |this, _| this.waiting.pop_front())
            {
                let words = cx.background_spawn(async move { read(transcript) }).await;
                let _ = this.update(cx, |this, cx| {
                    let mut sources = this.sources.iter();
                    if let Some(i) = sources.position(|s| s.chat.entity_id() == id) {
                        this.words[i] = words;
                        this.left -= 1;
                    }
                    this.read_more(cx);
                });
            }
        })
    }

    fn read_more(&mut self, cx: &mut Context<Self>) {
        if self.looking.is_some() {
            self.behind = true;
        } else {
            self.look(cx);
        }
        cx.notify();
    }

    /// Searches what has been read so far. The last answer stays on screen until
    /// the new one is there.
    fn look(&mut self, cx: &mut Context<Self>) {
        self.behind = false;
        let query = Key::new(self.field.read(cx).value().trim());
        if query.is_empty() {
            self.looking = None;
            self.found(query, Vec::new(), cx);
            return;
        }
        let names: Vec<Key> = self.sources.iter().map(|s| s.name.clone()).collect();
        let read = self.words.clone();
        self.looking = Some(cx.spawn(async move |this, cx| {
            let search = cx.background_spawn(async move {
                let hits = look(&names, &read, &query);
                (query, hits)
            });
            let (query, hits) = search.await;
            let told = this.update(cx, |this, cx| this.found(query, hits, cx));
            if told.is_err() {
                return;
            }
            cx.background_executor().timer(REST).await;
            let _ = this.update(cx, |this, cx| {
                this.looking = None;
                if this.behind {
                    this.look(cx);
                }
            });
        }));
    }

    fn found(&mut self, query: Key, found: Vec<Found>, cx: &mut Context<Self>) {
        self.query = query;
        let hits = found.into_iter().map(|found| Hit {
            source: self.sources[found.source].clone(),
            lines: found.lines,
            places: found.places,
        });
        self.hits = hits.collect();
        self.rows.clear();
        for (i, hit) in self.hits.iter().enumerate() {
            self.rows.push(Row::Thread(i));
            let lines = 0..hit.lines.len();
            self.rows.extend(lines.map(|line| Row::Line(i, line)));
        }
        let kept = self.chosen.as_ref().and_then(|chosen| self.row_of(chosen));
        // The first place of the first thread, because its name is no place.
        let first = usize::from(matches!(self.rows.get(1), Some(Row::Line(..))));
        self.cursor = kept.unwrap_or(first);
        match kept {
            Some(row) => self.scroll.scroll_to_item(row, ScrollStrategy::Nearest),
            None => self.scroll.scroll_to_item(0, ScrollStrategy::Top),
        }
        cx.notify();
    }

    /// Where the chosen row is now. While threads are still read, the place in one can
    /// be missing or be another one, and then its thread is what the user chose.
    fn row_of(&self, chosen: &Chosen) -> Option<usize> {
        let rows = |same: &dyn Fn(&Target) -> bool| -> Vec<usize> {
            let rows = 0..self.rows.len();
            rows.filter(|row| self.target(*row).as_ref().is_some_and(same))
                .collect()
        };
        let place = |target: &Target| target.at.as_ref().map(|(place, _)| *place);
        let exact = rows(&|target| *target == chosen.target);
        if let [first, .., last] | [first @ last] = exact[..] {
            return Some(if chosen.named { first } else { last });
        }
        let thread = rows(&|target| target.thread == chosen.target.thread);
        let same = |row: &&usize| {
            let there = self.target(**row);
            !chosen.named && there.is_some_and(|there| place(&there) == place(&chosen.target))
        };
        thread.iter().rev().find(same).or(thread.first()).copied()
    }

    fn target(&self, row: usize) -> Option<Target> {
        let (hit, line) = match *self.rows.get(row)? {
            Row::Thread(hit) => (&self.hits[hit], self.hits[hit].lines.first()),
            Row::Line(hit, line) => (&self.hits[hit], self.hits[hit].lines.get(line)),
        };
        Some(Target {
            thread: hit.source.chat.entity_id(),
            at: line.map(|line| (line.place, line.find.clone())),
        })
    }

    /// What the next search starts with.
    fn end(&self, cx: &App) -> Option<Last> {
        let words = self.field.read(cx).value();
        let here = || {
            let named = matches!(self.rows.get(self.cursor), Some(Row::Thread(_)));
            let target = self.target(self.cursor)?;
            Some(Chosen { target, named })
        };
        (!words.trim().is_empty()).then(|| Last {
            words,
            // It may not be found again yet.
            chosen: self.chosen.clone().or_else(here),
        })
    }

    fn step(&mut self, on: bool, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let Some(last) = self.rows.len().checked_sub(1) else {
            return;
        };
        self.cursor = match on {
            true if self.cursor == last => 0,
            true => self.cursor + 1,
            false => self.cursor.checked_sub(1).unwrap_or(last),
        };
        let named = matches!(self.rows[self.cursor], Row::Thread(_));
        let target = self.target(self.cursor);
        self.chosen = target.map(|target| Chosen { target, named });
        self.scroll
            .scroll_to_item(self.cursor, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// What the search covers, or how far it is.
    fn status(&self) -> String {
        let all = self.sources.len();
        let threads = |count: usize| match count {
            1 => "1 thread".to_owned(),
            _ => format!("{count} threads"),
        };
        if self.left > 0 {
            return format!("Reading {} of {}…", all - self.left, threads(all));
        }
        let unreadable = self.words.iter();
        let unreadable = unreadable
            .filter(|words| matches!(words, Words::Unreadable))
            .count();
        let mut status = format!(
            "Searches messages and replies in {}, not commands or their output",
            threads(all)
        );
        if self.hits.len() == THREADS {
            status = format!("Shows the first {THREADS}. {status}");
        }
        if unreadable > 0 {
            status = format!("{} couldn’t be read. {status}", threads(unreadable));
        }
        status
    }

    fn row(&self, row: usize, this: Entity<Self>) -> Stateful<Div> {
        let target = self.target(row).expect("a row that is drawn");
        let chosen = row == self.cursor;
        let line = div()
            .id(("recall-row", row))
            .debug_selector(move || format!("recall-{row}"))
            .role(Role::ListBoxOption)
            .aria_selected(chosen)
            .w_full()
            .h(px(30.))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .rounded(px(7.))
            .cursor_pointer()
            .map(|el| match chosen {
                true => el.bg(ui::SELECTED),
                false => el.hover(|el| el.bg(ui::HOVER)),
            });
        let line = match self.rows[row] {
            Row::Thread(hit) => {
                let hit = &self.hits[hit];
                let source = &hit.source;
                let more = hit.places.saturating_sub(hit.lines.len());
                let more = (more > 0).then(|| format!("{more} more · "));
                let around = format!("{}{}", more.unwrap_or_default(), source.around);
                line.aria_label(format!("{} · {around}", source.title))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .child(source.title.clone()),
                    )
                    .child(
                        div()
                            .max_w(relative(0.5))
                            .truncate()
                            .text_size(px(12.))
                            .text_color(ui::MUTED)
                            .child(around),
                    )
            }
            Row::Line(hit, line_ix) => {
                let found = &self.hits[hit].lines[line_ix];
                let who = if found.yours { "You" } else { "Agent" };
                let mark = HighlightStyle {
                    background_color: Some(ui::FOUND.into()),
                    color: Some(ui::STRONG.into()),
                    ..HighlightStyle::default()
                };
                let marks = found.marks.iter().map(|place| (place.clone(), mark));
                line.aria_label(format!("{who}: {}", found.text))
                    .pl(px(20.))
                    .child(
                        div()
                            .w(px(40.))
                            .flex_shrink_0()
                            .text_size(px(12.))
                            .text_color(ui::MUTED)
                            .child(who),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(ui::TEXT)
                            .child(StyledText::new(found.text.clone()).with_highlights(marks)),
                    )
            }
        };
        line.acts_on(target).on_click(move |target, _, cx| {
            this.update(cx, |_, cx| cx.emit(Answer::Go(target.clone())));
        })
    }
}

impl Render for Recall {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity();
        let rows = uniform_list("recall-rows", self.rows.len(), move |range, _, cx| {
            let recall = this.read(cx);
            range.map(|row| recall.row(row, this.clone())).collect()
        })
        .track_scroll(&self.scroll)
        .size_full();
        let empty = match () {
            () if self.query.is_empty() => Some("Type a few words of what was said."),
            () if !self.rows.is_empty() => None,
            () if self.left > 0 || self.behind => Some("Nothing yet"),
            () => Some("No thread has all these words. Try fewer, or other ones."),
        };
        div()
            .id("recall")
            .debug_selector(|| "recall".into())
            .role(Role::Search)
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
            // The page behind must not get the focus, and what is typed next.
            .capture_action(cx.listener(|this, _: &IndentInline, _, cx| this.step(true, cx)))
            .capture_action(cx.listener(|this, _: &OutdentInline, _, cx| this.step(false, cx)))
            .capture_action(cx.listener(|_, _: &Escape, _, cx| {
                cx.stop_propagation();
                cx.emit(Answer::Cancel);
            }))
            .capture_action(cx.listener(|this, _: &Enter, _, cx| {
                cx.stop_propagation();
                if let Some(target) = this.target(this.cursor) {
                    cx.emit(Answer::Go(target));
                }
            }))
            .on_key_down(|event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "escape") {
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
                            .debug_selector(|| "recall-search".into())
                            .flex_1()
                            .min_w_0()
                            .child(
                                Input::new(&self.field)
                                    .cleanable(true)
                                    .prefix(glyph::SEARCH.draw(px(14.), ui::MUTED))
                                    .aria_label("Find in all threads"),
                            ),
                    )
                    .child(
                        button("recall-cancel", "Cancel")
                            .name("Close the search")
                            .quiet()
                            .acts_on(Fixed)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Answer::Cancel))),
                    ),
            )
            .child(
                div()
                    .id("recall-results")
                    .debug_selector(|| "recall-results".into())
                    .role(Role::ListBox)
                    .aria_label("Results")
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(match empty {
                        Some(why) => div()
                            .debug_selector(|| "recall-empty".into())
                            .p(px(10.))
                            .text_color(ui::MUTED)
                            .child(why)
                            .into_any_element(),
                        None => rows.into_any_element(),
                    }),
            )
            .child(
                div()
                    .id("recall-status")
                    .role(Role::Status)
                    .px(px(10.))
                    .truncate()
                    .text_size(px(12.))
                    .text_color(ui::MUTED)
                    .child(self.status()),
            )
    }
}

/// What the last search was for, so that the next one can go on from there.
pub(super) struct Last {
    words: SharedString,
    chosen: Option<Chosen>,
}

/// The open search, and what had the focus before, with the chat it was in.
pub(super) struct Open {
    view: Entity<Recall>,
    chat: Entity<Chat>,
    previous: Option<FocusHandle>,
}

impl Shell {
    pub(super) fn toggle_recall(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.recall_for("", window, cx);
    }

    /// Opens the search on these words, or on the last ones. Closes it if it is open.
    pub(super) fn recall_for(&mut self, words: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.recall.is_some() {
            return self.close_recall(window, cx);
        }
        self.close_finder(window, cx);
        let chat = self.focused_chat(window, cx);
        let previous = window.focused(cx);
        let view = cx.new(|cx| Recall::new(window, cx));
        cx.subscribe_in(&view, window, |shell, source, answer: &Answer, w, cx| {
            let open = shell.recall.as_ref();
            if open.is_none_or(|open| &open.view != source) {
                return;
            }
            match answer {
                Answer::Cancel => shell.close_recall(w, cx),
                Answer::Go(target) => shell.recalled(target, w, cx),
            }
        })
        .detach();
        let field = view.read(cx).field.clone();
        let last = self.recalled.take().filter(|_| words.is_empty());
        let words = match &last {
            Some(last) => last.words.clone(),
            None => words.to_owned().into(),
        };
        if !words.is_empty() {
            field.update(cx, |field, cx| {
                let all = 0..words.len();
                field.set_value(words, window, cx);
                // Typing replaces what was looked for last time.
                if last.is_some() {
                    field.set_selected_range(all, cx);
                }
            });
        }
        view.update(cx, |view, _| {
            view.chosen = last.and_then(|last| last.chosen)
        });
        field.focus_handle(cx).focus(window, cx);
        self.recall = Some(Open {
            view,
            chat,
            previous,
        });
        self.cover_all(cx);
        self.swipe = Default::default();
        cx.notify();
    }

    /// Gives an open search the threads there are now. At launch, the projects
    /// are read one after another.
    pub(super) fn cover_all(&self, cx: &mut Context<Self>) {
        let Some(open) = &self.recall else { return };
        let now = millis(SystemTime::now());
        let mut sources = Vec::new();
        for space in &self.spaces {
            let space_name = space.project.name();
            for thread in &space.threads {
                let chat = thread.read(cx);
                let summary = chat.summary();
                if summary.vacant
                    || summary.drafted
                    || summary.visibility == crate::history::Visibility::Archived
                {
                    continue;
                }
                let mut around = vec![space_name.clone()];
                around.extend(summary.settled.then(|| "Settled".to_owned()));
                around.extend(summary.visibility.snoozed().then(|| "Snoozed".to_owned()));
                around.extend(status::age(summary.used_ms, now));
                let title: SharedString = summary.title.into_owned().into();
                let source = Source {
                    chat: thread.downgrade(),
                    name: Key::new(&title),
                    title,
                    around: around.join(" · ").into(),
                };
                sources.push((summary.used_ms, (source, chat.transcript())));
            }
        }
        sources.sort_by_key(|(used, _)| std::cmp::Reverse(*used));
        let sources = sources.into_iter().map(|(_, source)| source).collect();
        open.view.update(cx, |view, cx| view.cover(sources, cx));
    }

    /// Takes the search off the screen. The next one goes on from there.
    pub(super) fn forget_recall(&mut self, cx: &App) -> Option<Open> {
        let open = self.recall.take()?;
        self.recalled = open.view.read(cx).end(cx);
        Some(open)
    }

    pub(super) fn close_recall(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.forget_recall(cx) else {
            return;
        };
        // Loading saved threads can replace the chat that had focus.
        let present = self.spaces[self.active].threads.contains(&open.chat);
        match open.previous.filter(|_| present) {
            Some(focus) => focus.focus(window, cx),
            None => self.focus_page(window, cx),
        }
        cx.notify();
    }

    fn recalled(&mut self, target: &Target, window: &mut Window, cx: &mut Context<Self>) {
        let mut threads = self.spaces.iter().flat_map(|space| &space.threads);
        let thread = threads.find(|thread| thread.entity_id() == target.thread);
        let Some(thread) = thread.cloned() else {
            return;
        };
        self.close_recall(window, cx);
        // A click opens another row than the one the keys are at.
        if let Some(last) = &mut self.recalled {
            let target = target.clone();
            let named = false;
            last.chosen = Some(Chosen { target, named });
        }
        self.open_thread(&thread, window, cx);
        if let Some((place, words)) = &target.at {
            thread.update(cx, |chat, cx| chat.find_at(*place, words, window, cx));
        }
    }

    pub(super) fn recall_overlay(&self, cx: &mut Context<Self>) -> Option<Div> {
        let open = self.recall.as_ref()?;
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .id("dismiss-recall")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .bg(rgba(0x07070c88))
                        .acts_on(Fixed)
                        .on_click(cx.listener(|this, _, w, cx| this.close_recall(w, cx))),
                )
                .child(
                    div()
                        .occlude()
                        .w(px(720.))
                        .max_w(relative(0.94))
                        .h(px(480.))
                        .max_h(relative(0.9))
                        .shadow_lg()
                        .child(open.view.clone()),
                ),
        )
    }
}

#[cfg(test)]
impl Shell {
    /// What each row of the search says.
    pub(super) fn recalled_rows(&self, cx: &App) -> Vec<String> {
        let Some(open) = &self.recall else {
            return Vec::new();
        };
        let recall = open.view.read(cx);
        let row = |row: &Row| match *row {
            Row::Thread(hit) => recall.hits[hit].source.title.to_string(),
            Row::Line(hit, line) => {
                let line = &recall.hits[hit].lines[line];
                let who = if line.yours { "You" } else { "Agent" };
                format!("{who}: {}", line.text)
            }
        };
        recall.rows.iter().map(row).collect()
    }

    pub(super) fn recall_status(&self, cx: &App) -> String {
        let open = self.recall.as_ref().expect("an open search");
        open.view.read(cx).status()
    }
}

#[cfg(test)]
mod tests {
    use super::{Key, Said, line, said};

    fn shown(text: &str, query: &str) -> (String, Vec<String>, String) {
        let session: globe_core::session::Session = {
            let mut session = globe_core::session::Session::new();
            let prompt = globe_core::session::Command::Prompt(text.into());
            session.apply(globe_core::session::Event::Sent(prompt));
            session
        };
        let passage = said(&session).remove(0);
        let key = Key::new(&passage.text);
        let query = Key::new(query);
        let line = line(&Said { passage, key }, &query, &query.words());
        let marks = line.marks.iter().map(|mark| line.text[mark.clone()].into());
        (line.text.to_string(), marks.collect(), line.find)
    }

    /// What waits for the user is part of the conversation, also while it is closed.
    #[test]
    fn a_question_and_a_plan_that_wait_are_said_too() {
        use globe_core::session::{BlockContent, Command, Event, Session, ToolCallId};
        let mut session = Session::new();
        session.apply(Event::Sent(Command::Prompt("Bake".into())));
        let question = serde_json::json!({"questions":[{"question":"Which flour?","header":"Flour",
            "multiSelect":false,"options":[{"label":"Rye","description":"Dark"},
            {"label":"Spelt","description":"Mild"}]}]});
        let plan =
            serde_json::json!({"plan":"# Bake\n\nEdit `oven.rs` first","planFilePath":"/a.md"});
        for (block, name, input) in [(0, "AskUserQuestion", question), (1, "ExitPlanMode", plan)] {
            session.apply(Event::BlockCompleted {
                block: serde_json::from_value(block.into()).unwrap(),
                content: BlockContent::ToolCall {
                    call: ToolCallId::new(format!("call-{block}")),
                    name: name.into(),
                    input,
                },
                aborted: false,
            });
        }
        let said = said(&session);
        assert_eq!(said.len(), 3);
        for word in ["Which flour?", "Spelt"] {
            assert!(said[1].text.contains(word), "{}", said[1].text);
        }
        assert!(said[2].text.contains("Edit `oven.rs` first"));
        // The thread's own search takes the signs in it for text, so this one does.
        let passage = said.into_iter().nth(2).unwrap();
        let key = Key::new(&passage.text);
        let query = Key::new("oven.rs first");
        let line = line(&Said { passage, key }, &query, &query.words());
        assert_eq!(line.find, "oven.rs");
    }

    #[test]
    fn a_reply_is_listed_without_the_signs_of_its_markdown() {
        let reply = |text: &str, query: &str| {
            let mut session = globe_core::session::Session::new();
            session.import_exchange("Which?".into(), text.into());
            let passage = said(&session).pop().unwrap();
            assert!(passage.markdown);
            let key = Key::new(&passage.text);
            let query = Key::new(query);
            let line = line(&Said { passage, key }, &query, &query.words());
            let marks = line
                .marks
                .iter()
                .map(|mark| line.text[mark.clone()].to_owned());
            (line.text.to_string(), marks.collect::<Vec<_>>())
        };
        let text = "## Result\n\nAll pass, and **one fails** in `hours.ts`.";
        assert_eq!(
            reply(text, "one fails"),
            (
                "Result  All pass, and one fails in hours.ts.".into(),
                vec!["one fails".into()]
            )
        );
        for (written, read) in [
            ("**Powers:** 2**3 and a ** b", "Powers: 2**3 and a ** b"),
            (
                "Look in `src/**/*.rs`, **not** here",
                "Look in src/**/*.rs, not here",
            ),
            (
                "```sh\nmake # never twice\n```\nDone",
                "make # never twice  Done",
            ),
            ("Issue #7, and # alone", "Issue #7, and # alone"),
            ("日本**語**と 日本**語", "日本語と 日本**語"),
            ("**open\n\nand **bold**", "**open  and bold"),
            ("****", "****"),
            ("`", ""),
        ] {
            let plain = super::without_signs(written);
            assert_eq!(plain.replace('\n', " "), read, "{written}");
        }
        // Whoever looks for the signs sees them.
        let (shown, marks) = reply(text, "**one");
        assert!(shown.contains("**one fails**"), "{shown}");
        assert_eq!(marks, ["**one"]);
    }

    /// What an agent writes can be any text, and a mistake here would end the whole app.
    #[test]
    fn any_text_can_be_listed() {
        let signs = [
            "a", "é", "語", " ", "\u{a0}", "\u{3000}", "**", "*", "`", "```", "#", "\n", "\n\n",
            "🥐", "\u{202e}", "\r",
        ];
        let mut seed = 7u32;
        let mut next = |most: usize| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) as usize % most
        };
        for _ in 0..4_000 {
            let count = next(90);
            let text: String = (0..count).map(|_| signs[next(signs.len())]).collect();
            let text = format!("{text}oven{}", signs[next(signs.len())]);
            let mut session = globe_core::session::Session::new();
            session.import_exchange("Which?".into(), text.clone());
            for query in ["oven", "a", "** o", "語 oven"] {
                for passage in said(&session) {
                    let key = Key::new(&passage.text);
                    let query = Key::new(query);
                    let line = line(&Said { passage, key }, &query, &query.words());
                    for mark in &line.marks {
                        assert!(line.text.get(mark.clone()).is_some(), "{text:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_line_shows_the_words_it_was_found_for() {
        let (text, marks, find) = shown("Rye bread", "RYE");
        assert_eq!((&*text, &*find), ("Rye bread", "rye"));
        assert_eq!(marks, ["Rye"]);

        // A long message is cut before the words, at a word, and on one line.
        let long = format!(
            "{}\nthe Rye\nbread\n{}",
            "word ".repeat(300),
            "x".repeat(900)
        );
        let (text, marks, _) = shown(&long, "rye bread");
        assert!(text.starts_with("…word"), "{text}");
        assert!(text.contains("the Rye bread"), "{text}");
        assert!(text.chars().count() < 260);
        assert_eq!(marks, ["Rye bread"]);

        // Words that are apart are marked one by one, and no letter twice.
        let (_, marks, find) = shown("Bread, then more bread and rye", "rye bread");
        assert_eq!(marks, ["Bread", "bread", "rye"]);
        assert_eq!(find, "bread");
        let (_, marks, _) = shown("overrun", "over overrun");
        assert_eq!(marks, ["overrun"]);

        // A space can have more than one byte, before a colon in French or in Japanese.
        for (text, query) in [
            (
                "Regarde dans le dossier internationalisation\u{a0}: puis lance recall.rs",
                "recall.rs",
            ),
            (
                "テストは全部通りました。\u{3000}次に時間の計算を直して、もう一度確認しました。最後に報告します",
                "報告",
            ),
        ] {
            let (_, marks, _) = shown(text, query);
            assert_eq!(marks, [query]);
        }

        // Letters of more than one byte, and none that change the direction.
        let (text, marks, _) = shown("Süß\u{202e} wie ガ und 🥐 Brot", "brot");
        assert!(!text.contains('\u{202e}'));
        assert_eq!(marks, ["Brot"]);
    }
}
