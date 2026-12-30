//! Draws the blocks of [`globe_core::readable`], the same way on a permission
//! request and in the transcript, and the lines of a diff for them and Changes.

use crate::{
    plan,
    ui::{self, Shade},
};
use globe_core::readable::{Block, Tone, changed_words};
use gpui::{prelude::*, *};
use std::ops::Range;

/// Whether a line of a diff was there before, is there after, or both.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Side {
    Same,
    Removed,
    Added,
}

/// The room for the sign of a line, which is never part of its text. Beside
/// Arabic or Hebrew it would move to the other end.
pub(crate) const SIGN: f32 = 18.;

impl Side {
    fn of(tone: Tone) -> Option<Self> {
        match tone {
            Tone::Same => Some(Self::Same),
            Tone::Removed => Some(Self::Removed),
            Tone::Added => Some(Self::Added),
            Tone::File | Tone::Field | Tone::Question | Tone::Answer => None,
        }
    }

    pub fn sign(self) -> &'static str {
        match self {
            Self::Same => "",
            Self::Removed => "−",
            Self::Added => "+",
        }
    }

    /// The colour of the sign.
    pub fn ink(self) -> Shade {
        match self {
            Self::Same => ui::MUTED,
            Self::Removed => ui::REMOVED,
            Self::Added => ui::ADDED,
        }
    }

    pub fn ground(self) -> Shade {
        match self {
            Self::Same => ui::NONE,
            Self::Removed => ui::REMOVED_LINE,
            Self::Added => ui::ADDED_LINE,
        }
    }

    /// The text of lines on this side, with the words that differ from the other
    /// one, the characters that were written out and the colours of the code.
    pub fn text(
        self,
        text: SharedString,
        words: &[Range<usize>],
        odd: &[Range<usize>],
        code: Vec<(Range<usize>, HighlightStyle)>,
        found: &[Found],
    ) -> StyledText {
        let behind = match self {
            Self::Same => ui::NONE,
            Self::Removed => ui::REMOVED_WORDS,
            Self::Added => ui::ADDED_WORDS,
        };
        let behind = HighlightStyle {
            background_color: Some(behind.into()),
            ..Default::default()
        };
        let odd_style = HighlightStyle {
            background_color: Some(ui::ODD.into()),
            color: Some(ui::ON_ACCENT.into()),
            ..Default::default()
        };
        let words = words.iter().map(|range| (range.clone(), behind));
        let odd = odd.iter().map(|range| (range.clone(), odd_style));
        // The text of an odd character is on a light ground, so it goes last.
        let marks = combine_highlights(combine_highlights(code, words), odd);
        StyledText::new(text).with_highlights(with_search(marks, found))
    }
}

/// GPUI splits runs at every style boundary, but doesn't guarantee the
/// precedence of overlapping backgrounds. A match inside an edited word
/// must still be distinguishable from the rest of that word.
fn with_search(
    marks: impl IntoIterator<Item = (Range<usize>, HighlightStyle)>,
    found: &[Found],
) -> impl Iterator<Item = (Range<usize>, HighlightStyle)> {
    let mut at = 0;
    combine_highlights(marks, highlights(found)).map(move |(range, mut style)| {
        while found
            .get(at)
            .is_some_and(|(span, _)| span.end <= range.start)
        {
            at += 1;
        }
        if let Some((span, here)) = found.get(at)
            && span.contains(&range.start)
        {
            style.background_color = Some(found_ground(*here).into());
            if *here {
                style.color = Some(ui::STRONG.into());
            }
        }
        (range, style)
    })
}

/// A place that a search found, and whether it is the one the user is at.
pub(crate) type Found = (Range<usize>, bool);

/// What is behind a place that a search found.
pub(crate) fn found_ground(here: bool) -> Shade {
    if here { ui::FOUND_HERE } else { ui::FOUND }
}

pub(crate) fn highlights(found: &[Found]) -> impl Iterator<Item = (Range<usize>, HighlightStyle)> {
    found.iter().map(|(range, here)| {
        let style = HighlightStyle {
            background_color: Some(found_ground(*here).into()),
            ..Default::default()
        };
        (range.clone(), style)
    })
}

/// Text with the places marked that a search found.
pub(crate) fn marked(text: SharedString, found: &[Found]) -> AnyElement {
    if found.is_empty() {
        return text.into_any_element();
    }
    let text = StyledText::new(text).with_highlights(highlights(found));
    text.into_any_element()
}

/// The part of `ranges` that lies in `part`, counted from its start.
pub(crate) fn inside(ranges: &[Range<usize>], part: Range<usize>) -> Vec<Range<usize>> {
    let cut = ranges.iter().map(|range| {
        let (start, end) = (range.start.max(part.start), range.end.min(part.end));
        start.saturating_sub(part.start)..end.saturating_sub(part.start)
    });
    cut.filter(|range| range.start < range.end).collect()
}

/// Finds the words that an edit changed: a removed block and the added one after
/// it. The places count the signs in the text of the blocks.
pub(crate) fn with_words(blocks: Vec<Block>) -> Vec<(Block, Vec<Range<usize>>)> {
    let bare = |block: &Block| -> String {
        let lines = block
            .text
            .split('\n')
            .map(|line| line.get(1..).unwrap_or(""));
        lines.collect::<Vec<_>>().join("\n")
    };
    // Each line before a place had one more character.
    let place = |bare: &str, at: usize| at + 1 + bare[..at].matches('\n').count();
    let mut words = vec![Vec::new(); blocks.len()];
    for i in 1..blocks.len() {
        let [old, new] = [&blocks[i - 1], &blocks[i]];
        if (old.tone, new.tone) != (Tone::Removed, Tone::Added) {
            continue;
        }
        let sides = [bare(old), bare(new)];
        for (side, marks) in changed_words(&sides[0], &sides[1])
            .into_iter()
            .flatten()
            .enumerate()
        {
            let text = &sides[side];
            let marks = marks.into_iter();
            let marks = marks.map(|r| place(text, r.start)..place(text, r.end));
            words[i - 1 + side] = marks.collect();
        }
    }
    blocks.into_iter().zip(words).collect()
}

/// Where a display cut falls in a tool input. Only a new field ends a search passage.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PieceStart {
    Field,
    Line,
    /// The sign of a diff line is on the previous piece.
    Continuation,
}

/// One block, or the part of a long one that fits a transcript row.
pub(crate) struct Piece {
    pub tone: Tone,
    /// Only the first piece of a block has it.
    pub name: Option<SharedString>,
    /// Without the signs that lines of a diff start with.
    pub text: SharedString,
    words: Vec<Range<usize>>,
    pub start: PieceStart,
    /// The text is this line of a plan.
    pub plan: Option<plan::Line>,
}

impl Piece {
    pub fn of_plan(index: usize, line: plan::Line) -> Self {
        Self {
            tone: Tone::Field,
            name: None,
            text: line.source.clone(),
            words: Vec::new(),
            start: if index == 0 {
                PieceStart::Field
            } else if line.goes_on {
                PieceStart::Continuation
            } else {
                PieceStart::Line
            },
            plan: Some(line),
        }
    }

    /// The part of `block` at `place`. `words` are the ones that changed in all of it.
    pub fn new(
        block: &Block,
        words: &[Range<usize>],
        place: Range<usize>,
        name: Option<SharedString>,
    ) -> Self {
        let start = if place.start == 0 {
            PieceStart::Field
        } else if block.text[..place.start].ends_with('\n') {
            PieceStart::Line
        } else {
            PieceStart::Continuation
        };
        let part = &block.text[place.clone()];
        let part = part.strip_suffix('\n').unwrap_or(part);
        let mut words = inside(words, place.start..place.start + part.len());
        let mut text = part.to_owned();
        if Side::of(block.tone).is_some() {
            text.clear();
            for (i, line) in part.split('\n').enumerate() {
                // The range of lines that Codex says has no sign.
                let signed = (i > 0 || start != PieceStart::Continuation)
                    && line.starts_with(['+', '-', ' ']);
                if i > 0 {
                    text.push('\n');
                }
                if signed {
                    let gone = text.len();
                    for word in &mut words {
                        word.start -= usize::from(word.start > gone);
                        word.end -= usize::from(word.end > gone);
                    }
                }
                text.push_str(&line[usize::from(signed)..]);
            }
        }
        Self {
            tone: block.tone,
            name,
            text: text.into(),
            words,
            start,
            plan: None,
        }
    }

    /// `found` are the places in [`Self::text`] that a search is at.
    pub fn view(&self, found: &[Found], cx: &App) -> Div {
        let text = || marked(self.text.clone(), found);
        let caption = |name: &SharedString| {
            div()
                .flex_shrink_0()
                .font_family(".SystemUIFont")
                .text_size(ui::pt(12.))
                .text_color(ui::MUTED)
                .child(name.clone())
        };
        let value = div()
            .min_w_0()
            .font_family(ui::code(cx))
            .text_size(ui::pt(12.));
        let row = div().flex().flex_shrink_0().w_full();
        if let Some(side) = Side::of(self.tone) {
            let text = side.text(self.text.clone(), &self.words, &[], Vec::new(), found);
            let signs = signs(
                side,
                text.layout().clone(),
                self.start == PieceStart::Continuation,
            );
            return row
                .relative()
                .bg(side.ground())
                .text_color(ui::TEXT)
                .when(side != Side::Same, |row| {
                    let selector = match side {
                        Side::Removed => "readable-removed",
                        _ => "readable-added",
                    };
                    row.debug_selector(move || selector.into())
                })
                .child(value.pl(ui::pt(SIGN)).child(text).child(signs));
        }
        let value = value.child(text());
        match (self.tone, &self.name) {
            (Tone::File, name) => row
                .debug_selector(|| "readable-file".into())
                .items_baseline()
                .gap(px(8.))
                .child(value.font_weight(FontWeight::SEMIBOLD))
                .children(name.as_ref().map(caption)),
            (Tone::Question, _) => row
                .debug_selector(|| "readable-question".into())
                .child(div().text_color(ui::MUTED).child(text())),
            (Tone::Answer, _) => row
                .debug_selector(|| "readable-answer".into())
                .text_color(ui::STRONG)
                .font_weight(FontWeight::SEMIBOLD)
                .child(text()),
            // A short field fits beside its name. A long one goes under it.
            (_, Some(name)) if !self.text.contains('\n') && self.text.len() <= 80 => row
                .items_baseline()
                .gap(px(8.))
                .child(caption(name))
                .child(value.flex_1()),
            (_, name) => row
                .flex_col()
                .children(name.as_ref().map(caption))
                .child(value),
        }
    }
}

/// Draws the sign of each line at its start, however often the line wraps.
fn signs(side: Side, text: TextLayout, goes_on: bool) -> impl IntoElement {
    let paint = move |bounds: Bounds<Pixels>, _, window: &mut Window, cx: &mut App| {
        if side == Side::Same {
            return;
        }
        let style = window.text_style();
        let size = style.font_size.to_pixels(window.rem_size());
        let mut run = style.to_run(side.sign().len());
        (run.color, run.font.weight) = (side.ink().into(), FontWeight::BOLD);
        let shaped = window
            .text_system()
            .shape_line(side.sign().into(), size, &[run], None);
        let height = text.line_height();
        let mut at = point(bounds.left() + px(5.), text.bounds().top());
        for (i, line) in text.line_layouts().iter().enumerate() {
            if at.y > window.content_mask().bounds.bottom() {
                break;
            }
            if i > 0 || !goes_on {
                let _ = shaped.paint(at, height, TextAlign::Left, None, window, cx);
            }
            at.y += line.size(height).height;
        }
    };
    canvas(|_, _, _| (), paint).absolute().inset_0()
}

/// The scroll position that [`with_more_below`] keeps under `key`.
pub(crate) fn scroll_handle(key: SharedString, window: &mut Window, cx: &mut App) -> ScrollHandle {
    let handle = window.use_keyed_state(key, cx, |_, _| ScrollHandle::new());
    handle.read(cx).clone()
}

/// Whether some of the content is still out of view below.
pub(crate) fn more_below(handle: &ScrollHandle) -> bool {
    handle.max_offset().y + handle.offset().y > px(1.)
}

/// `content` in its scrolling box, with a line under it while some of it is
/// still out of view below.
pub(crate) fn with_more_below(
    key: SharedString,
    content: Stateful<Div>,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let handle = scroll_handle(key, window, cx);
    let more = more_below(&handle);
    let laid_out = handle.clone();
    div()
        .flex()
        .flex_col()
        .min_h_0()
        .child(content.track_scroll(&handle))
        // Painted after the content has its size, which the line above didn't know.
        .child(canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                if more_below(&laid_out) != more {
                    window.request_animation_frame();
                }
            },
        ))
        .when(more, |el| {
            el.child(
                div()
                    .debug_selector(|| "more-below".into())
                    .flex_shrink_0()
                    .pt(px(4.))
                    .text_center()
                    .text_size(ui::pt(12.))
                    .text_color(ui::WARNING)
                    .child("↓ More below · scroll to read it all"),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::{Piece, ui, with_search, with_words};
    use globe_core::readable::blocks;
    use gpui::HighlightStyle;
    use serde_json::json;
    use std::path::Path;

    #[test]
    fn search_highlights_stay_visible_on_edited_words() {
        let edited = HighlightStyle {
            background_color: Some(ui::ADDED_WORDS.into()),
            color: Some(ui::CODE_TEXT.into()),
            ..Default::default()
        };
        let marks = [(1..6, edited), (6..12, edited)];
        let found = [(0..2, false), (4..8, true)];
        let runs: Vec<_> = with_search(marks, &found).collect();
        for byte in 0..12 {
            let (_, style) = runs.iter().find(|(r, _)| r.contains(&byte)).unwrap();
            let expected = match byte {
                0..2 => ui::FOUND,
                4..8 => ui::FOUND_HERE,
                _ => ui::ADDED_WORDS,
            };
            assert_eq!(style.background_color, Some(expected.into()));
            if (4..8).contains(&byte) {
                assert_eq!(style.color, Some(ui::STRONG.into()));
            }
        }
    }

    /// The text of each piece with brackets around the words that changed.
    fn shown(old: &str, new: &str, cut: usize) -> Vec<String> {
        let input = json!({ "file_path": "/a", "old_string": old, "new_string": new });
        let blocks = with_words(blocks(&input, &[Path::new("/")]));
        let pieces = blocks.iter().skip(1).flat_map(|(block, words)| {
            let cuts = (0..block.text.len()).step_by(cut);
            cuts.map(move |at| {
                let end = (at + cut).min(block.text.len());
                Piece::new(block, words, at..end, None)
            })
        });
        let marked = pieces.map(|piece| {
            let mut text = piece.text.to_string();
            for word in piece.words.iter().rev() {
                text.insert(word.end, ']');
                text.insert(word.start, '[');
            }
            text
        });
        marked.collect()
    }

    #[test]
    fn the_changed_words_of_a_request_are_marked_and_the_signs_are_not_text() {
        assert_eq!(
            shown("start\nrye bread\n- list", "start\nrye buns\n- list", 1000),
            [" start", " rye [bread]", " rye [buns]", " - list"]
        );
        assert_eq!(
            shown("one two\nthree four", "one 2\nthree 4", 1000),
            [" one [two]\n three [four]", " one [2]\n three [4]"]
        );
    }

    #[test]
    fn a_piece_that_starts_inside_a_line_keeps_all_of_it() {
        // Cut before a dash and before a space, which are no signs here.
        let pieces = shown("", "abcde-f ghi- jkl", 7);
        assert_eq!(pieces, [" abcde", "-f ghi-", " jkl"]);
        let all: String = pieces.concat();
        assert_eq!(all, " abcde-f ghi- jkl");
    }
}
