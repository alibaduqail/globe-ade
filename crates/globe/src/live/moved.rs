//! A thread on another computer can get turns in front of the others, or a new
//! copy of them all. The transcript is made again then, and what the reader
//! looks at stays where it is.
use super::{Key, Live, drift::OVERSCAN};
use globe_core::session::Session;
use gpui::{Context, FollowMode, ListOffset, Pixels, px};
use std::collections::HashSet;

/// What the reader sees, in terms that still hold afterwards.
pub(super) struct Place {
    /// How many turns came in front. `None` for a new copy, whose blocks have
    /// new names. Its end is the same, so there everything is counted from it.
    by: Option<usize>,
    following: bool,
    /// The section at the top, by its key and by its place from the end.
    top: Option<(Key, usize)>,
    row: usize,
    offset: Pixels,
    /// The first row has more room above it than the others.
    first: bool,
    /// The sections that are unfolded, in the same two ways.
    unfolded: Vec<(Key, usize)>,
}

impl Key {
    /// The key of the same thing once `by` turns came in front.
    fn after(self, by: usize) -> Self {
        match self {
            Self::Pictures(turn) => Self::Pictures(turn + by),
            Self::Prompt(turn) => Self::Prompt(turn + by),
            Self::Author(turn) => Self::Author(turn + by),
            Self::Notice(turn) => Self::Notice(turn + by),
            Self::Item(_) | Self::Steps(_) | Self::Wait => self,
        }
    }
}

impl Live {
    /// Whether the turns shown now stand elsewhere in the session, and how many
    /// came in front. `Some(None)` when they are not in it. The usual answer
    /// takes one look at the first block.
    pub(super) fn moved(&self, session: &Session) -> Option<Option<usize>> {
        self.sections.first()?;
        let turns = session.turns();
        let (mut turn, mut told) = (0, false);
        for section in &self.sections {
            match section.key {
                // Before the first reply, only the words can tell.
                Key::Prompt(at) if section.body.len() > 0 => {
                    let prompt = turns.get(at).and_then(|turn| turn.prompt.as_ref());
                    let start = section.body.part(0);
                    told |= prompt.is_some_and(|prompt| prompt.starts_with(&*start));
                }
                Key::Author(at) => turn = at,
                Key::Item(block) => {
                    let has = |at: &usize| turns[*at].items.iter().any(|item| item.block == block);
                    if turns.get(turn).is_some() && has(&turn) {
                        return None;
                    }
                    let now = (0..turns.len()).find(has);
                    return Some(now.and_then(|now| now.checked_sub(turn)));
                }
                _ => {}
            }
        }
        (self.computer.is_some() && !told).then_some(None)
    }

    /// Forgets every row, and returns what [`Self::return_to`] needs.
    pub(super) fn start_over(&mut self, by: Option<usize>) -> Place {
        let top = self.list.logical_scroll_top();
        let count = self.sections.len();
        let at = self.sections.partition_point(|s| s.end() <= top.item_ix);
        let named = |at: usize| Some((self.sections.get(at)?.key, count - at));
        let unfolded = self.sections.iter().enumerate().filter_map(|(at, s)| {
            let details = s.details.as_ref()?;
            details.expanded.then(|| named(at)).flatten()
        });
        let place = Place {
            by,
            following: self.list.is_following_tail(),
            top: named(at),
            row: top.item_ix - self.sections.get(at).map_or(top.item_ix, |s| s.start),
            offset: top.offset_in_item,
            first: top.item_ix == 0,
            unfolded: unfolded.collect(),
        };
        let rows = self.list.item_count();
        self.sections.clear();
        (self.finished_turns, self.finished_sections) = (0, 0);
        self.ended = None;
        self.selection = None;
        self.list.splice(0..rows, 0);
        self.map_rows(0..rows, 0);
        self.drift.borrow_mut().forget();
        place
    }

    pub(super) fn return_to(&mut self, place: Place, cx: &mut Context<Self>) {
        let find = |live: &Self, (key, from_end): (Key, usize)| match place.by {
            Some(by) => live.sections.iter().position(|s| s.key == key.after(by)),
            None => live.sections.len().checked_sub(from_end),
        };
        let unfolded: HashSet<_> = place.unfolded.iter().map(|one| find(self, *one)).collect();
        for at in unfolded.into_iter().flatten() {
            let folds = self.sections[at].details.as_ref();
            if folds.is_some_and(|details| !details.expanded) {
                self.toggle(at, cx);
            }
        }
        if place.following {
            self.list.set_follow_mode(FollowMode::Tail);
            return;
        }
        let section = place.top.and_then(|top| find(self, top));
        let (item_ix, offset) = match section.map(|at| &self.sections[at]) {
            Some(section) if place.row < section.len() => (section.start + place.row, place.offset),
            Some(section) => (section.start, px(0.)),
            // The new copy begins later. What comes before is read next.
            None => (0, px(0.)),
        };
        let room = match (place.first, item_ix == 0) {
            (true, false) => px(-OVERSCAN),
            (false, true) => px(OVERSCAN),
            _ => px(0.),
        };
        self.list.scroll_to(ListOffset {
            item_ix,
            offset_in_item: (offset + room).max(px(0.)),
        });
    }
}

#[cfg(test)]
impl Live {
    fn text_of(section: &super::Section) -> String {
        let parts = (0..section.body.len()).map(|part| section.body.part(part).to_string());
        parts.collect()
    }

    pub(crate) fn text(&self) -> String {
        let texts = self.sections.iter().map(Self::text_of);
        texts.map(|text| text + "\n").collect()
    }

    pub(crate) fn reading_now(&self) -> (String, Pixels) {
        let top = self.list.logical_scroll_top();
        let at = self.sections.partition_point(|s| s.end() <= top.item_ix);
        let above = if top.item_ix == 0 { OVERSCAN } else { 0. };
        (
            Self::text_of(&self.sections[at]),
            top.offset_in_item - px(above),
        )
    }
}
