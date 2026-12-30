use super::{Document, State};
use gpui::{App, Context, Entity, Focusable, Window, px};
use gpui_component::input::{EditorState, Rope, RopeExt};
use std::ops::Range;

pub(crate) struct Difference {
    pub line: usize,
    mine: Range<usize>,
    pub disk: Range<usize>,
}

/// Skip identical chunks without copying the draft. Two unequal characters
/// can share some leading bytes. Select from the start of that character and
/// leave the common suffix of this line alone.
pub(crate) fn first(mine: &Rope, disk: &str) -> Option<Difference> {
    let mut at = 0;
    for chunk in mine.chunks() {
        let rest = &disk.as_bytes()[at..];
        if !rest.starts_with(chunk.as_bytes()) {
            at += chunk
                .bytes()
                .zip(rest.iter().copied())
                .take_while(|(a, b)| a == b)
                .count();
            break;
        }
        at += chunk.len();
    }
    if at == mine.len() && at == disk.len() {
        return None;
    }
    let at = mine.floor_char_boundary(at);
    let row = mine.offset_to_point(at).row;
    let ours = mine.slice(at..mine.line_end_offset(row)).to_string();
    let theirs = disk[at..].split('\n').next().unwrap_or_default();
    let suffix = ours
        .chars()
        .rev()
        .zip(theirs.chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(ch, _)| ch.len_utf8())
        .sum::<usize>();
    // When only a final line break differs, mark the break on the longer side.
    let end = |length: usize, total: usize| {
        if ours.is_empty() && theirs.is_empty() {
            (at + 1).min(total)
        } else {
            at + length - suffix
        }
    };
    Some(Difference {
        line: row + 1,
        mine: at..end(ours.len(), mine.len()),
        disk: at..end(theirs.len(), disk.len()),
    })
}

impl Difference {
    /// Select the differing characters and reveal the same row in both panes.
    pub fn select(
        self,
        mine: &Entity<EditorState>,
        theirs: &Entity<EditorState>,
        window: &mut Window,
        cx: &mut App,
    ) {
        for (editor, range) in [(mine, self.mine), (theirs, self.disk)] {
            editor.update(cx, |editor, cx| {
                let at = range.start;
                editor.set_selected_range_with_direction(range, true, cx);
                if let Some(height) = editor.line_height() {
                    let row = editor.display_map().offset_to_display_row(at, false);
                    let mut offset = editor.scroll_offset();
                    offset.y =
                        (editor.input_bounds().size.height * 0.3 - height * row as f32).min(px(0.));
                    editor.set_scroll_offset(offset, cx);
                }
            });
        }
        mine.focus_handle(cx).focus(window, cx);
    }
}

impl Document {
    pub(crate) fn jump(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let State::Conflict {
            disk,
            other,
            first_line,
            reveal,
        } = &mut self.state
        else {
            return;
        };
        let editor = self.editor.read(cx);
        if editor.is_composing() {
            return;
        }
        let Some(change) = first(editor.text(), disk.text()) else {
            return;
        };
        *first_line = Some(change.line);
        *reveal = Some(change.mine.start);
        change.select(&self.editor, other, window, cx);
        cx.notify();
    }

    /// A previously offscreen line has no measured columns until layout.
    /// Adjust only the scroll offset, only once, and only for this selection.
    pub(super) fn reveal_columns(&mut self, window: &Window, cx: &mut Context<Self>) {
        let State::Conflict { reveal, .. } = &mut self.state else {
            return;
        };
        let Some(at) = reveal.take() else { return };
        let version = (self.edits, self.version);
        cx.defer_in(window, move |this, _, cx| {
            if let State::Conflict { other, .. } = &this.state
                && version == (this.edits, this.version)
            {
                center_column(&this.editor, at, cx);
                center_column(other, at, cx);
            }
        });
    }
}

fn center_column(editor: &Entity<EditorState>, at: usize, cx: &mut App) {
    editor.update(cx, |editor, cx| {
        if editor.is_composing() || editor.cursor() != at {
            return;
        }
        let Some(caret) = editor.range_to_bounds(&(at..at)) else {
            return;
        };
        let bounds = editor.input_bounds();
        let left = bounds.left() + editor.line_number_width();
        let mut offset = editor.scroll_offset();
        // Preserve the beginning of the line when the change already fits.
        // Off screen, leave a few words of context before the caret.
        let natural = caret.left() - offset.x;
        offset.x = if natural + px(32.) <= bounds.right() {
            px(0.)
        } else {
            (left + (bounds.right() - left) * 0.3 - natural).min(px(0.))
        };
        editor.set_scroll_offset(offset, cx);
    });
}
