//! Moves through the conversation in steps, for the keyboard and the search.
//!
//! The list knows the height of the rows it has drawn, and only guesses the
//! others. So a jump waits for the next frame, which measures the rows between
//! where it starts and where the top of the page will be. That way no line goes
//! by unseen, and nothing is drawn in the wrong place first.
use super::{Key, Live, OVERSCAN};
use gpui::{prelude::*, *};

/// Where to go in a conversation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Way {
    /// Almost a screen, down if true.
    Page(bool),
    Start,
    End,
    /// The next prompt, or the one before.
    Prompt(bool),
    /// The next place that the search found, or the one before.
    Match(bool),
}

/// A jump that the next frame carries out.
#[derive(Clone, Copy)]
pub(super) enum Jump {
    Turn(usize),
    /// Up by this many pixels.
    Up(f32),
    /// To this part of a row, from 0 at its top to 1, which comes this far
    /// below the top of the page. Both the row and the page count as 1.
    Row {
        row: usize,
        part: f32,
        below: f32,
    },
}

impl Live {
    pub(crate) fn show_turn(&mut self, number: usize, cx: &mut Context<Self>) {
        self.jump = number.checked_sub(1).map(Jump::Turn);
        cx.notify();
    }

    pub(crate) fn go(&mut self, way: Way, cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        {
            let owner = cx.entity_id();
            cx.defer(move |cx| super::read_aloud::scroll_away(owner, cx));
        }
        let (offset, limit, height) = {
            let drift = self.drift.borrow();
            let offset = drift.offset_of(self.list.logical_scroll_top());
            (
                offset,
                drift.limit(),
                f32::from(drift.viewport().size.height),
            )
        };
        // The last lines of a page are the first of the next.
        let page = (height - 48. * self.scale).max(height / 2.);
        match way {
            Way::Page(true) => {
                self.list.scroll_by(px(page));
                self.paged = true;
            }
            Way::Page(false) => self.jump = Some(Jump::Up(page)),
            Way::Start => self.list.scroll_to(ListOffset::default()),
            Way::End => return self.follow(cx),
            Way::Prompt(on) => {
                let drift = self.drift.borrow();
                let prompts = self.sections.iter();
                let mut prompts = prompts.filter(|s| matches!(s.key, Key::Prompt(_)));
                // One that is at the top already is neither before nor after it.
                let next = match on {
                    true => prompts.find(|s| drift.start_of(s.start) > offset + 2.),
                    false => prompts.rfind(|s| drift.start_of(s.start) < offset - 2.),
                };
                let next = next.map(|section| section.start);
                drop(drift);
                match next {
                    Some(row) if !on || self.drift.borrow().start_of(row) < limit => {
                        let (part, below) = (0., 0.);
                        self.jump = Some(Jump::Row { row, part, below });
                    }
                    _ if on => return self.follow(cx),
                    _ => self.list.scroll_to(ListOffset::default()),
                }
            }
            Way::Match(on) => return self.step_match(on, cx),
        }
        cx.notify();
    }

    /// Carries out a jump, before the list lays its rows out. Returns whether
    /// the page moved.
    pub(super) fn land(
        &mut self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(jump) = self.jump.take() else {
            return false;
        };
        let count = self.list.item_count();
        let room = size(
            AvailableSpace::Definite(bounds.size.width),
            AvailableSpace::MinContent,
        );
        let mut measure = |live: &mut Self, row: usize| {
            let mut row = live.row(row, window, cx);
            f32::from(row.layout_as_root(room, window, cx).height)
        };
        let (mut row, mut inside) = match jump {
            Jump::Turn(index) => {
                // A saved transcript may still be loading. Resolve the row after sync.
                if self.sections.is_empty() {
                    self.jump = Some(jump);
                    return false;
                }
                let Some(section) = self.sections.iter().find(|s| {
                    matches!(s.key, Key::Prompt((turn, _)) | Key::Pictures((turn, _))
                        | Key::Author(turn) | Key::Notice(turn) if turn == index)
                }) else {
                    return false;
                };
                (
                    section.start,
                    -f32::from(bounds.size.height) * 0.15 - OVERSCAN,
                )
            }
            Jump::Up(by) => {
                let top = self.list.logical_scroll_top();
                (top.item_ix, f32::from(top.offset_in_item) - by)
            }
            Jump::Row { row, .. } if row >= count => return false,
            Jump::Row { row, part, below } => {
                let down = measure(self, row) * part;
                let below = f32::from(bounds.size.height) * below;
                (row, down - below - OVERSCAN)
            }
        };
        while inside < 0. && row > 0 {
            row -= 1;
            inside += measure(self, row);
        }
        // Those rows were not drawn, so nothing can be painted over them.
        self.reveal.forget_rows();
        self.list.scroll_to(ListOffset {
            item_ix: row,
            offset_in_item: px(inside.max(0.)),
        });
        // What this frame says about the place, such as the way to the end, is from before.
        let live = cx.entity();
        cx.defer(move |cx| live.update(cx, |_, cx| cx.notify()));
        true
    }

    /// Once a page down has reached the end, the end is followed again.
    pub(super) fn settle_page(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.paged) && !self.more_below() {
            self.follow(cx);
        }
    }
}
