//! Draws the blocks of [`globe_core::readable`], the same way on a permission
//! request and in the transcript.

use crate::ui;
use globe_core::readable::{Block, Tone};
use gpui::{prelude::*, *};

/// One block, or the part of a long one that fits a transcript row.
pub(crate) struct Piece {
    pub tone: Tone,
    /// Only the first piece of a block has it.
    pub name: Option<SharedString>,
    pub text: SharedString,
}

impl Piece {
    pub fn view(&self, cx: &App) -> Div {
        let caption = |name: &SharedString| {
            div()
                .flex_shrink_0()
                .font_family(".SystemUIFont")
                .text_size(px(12.))
                .text_color(ui::MUTED)
                .child(name.clone())
        };
        let value = div()
            .min_w_0()
            .font_family(ui::code(cx))
            .text_size(px(12.))
            .child(self.text.clone());
        let row = div().flex().flex_shrink_0().w_full();
        match (self.tone, &self.name) {
            (Tone::File, name) => row
                .debug_selector(|| "readable-file".into())
                .items_baseline()
                .gap(px(8.))
                .child(value.font_weight(FontWeight::SEMIBOLD))
                .children(name.as_ref().map(caption)),
            // A short field fits beside its name. A long one goes under it.
            (Tone::Field, Some(name)) if !self.text.contains('\n') && self.text.len() <= 80 => row
                .items_baseline()
                .gap(px(8.))
                .child(caption(name))
                .child(value.flex_1()),
            (Tone::Field | Tone::Same, name) => row
                .flex_col()
                .children(name.as_ref().map(caption))
                .child(value),
            (Tone::Removed, _) => row
                .debug_selector(|| "readable-removed".into())
                .bg(rgba(0xff5c7a26))
                .text_color(ui::DANGER)
                .child(value),
            (Tone::Added, _) => row
                .debug_selector(|| "readable-added".into())
                .bg(rgba(0x40d69a1f))
                .text_color(ui::GOOD)
                .child(value),
        }
    }
}

/// Every block in order, for a request that the user has yet to answer.
pub(crate) fn all(blocks: Vec<Block>, cx: &App) -> Div {
    let pieces = blocks.into_iter().map(|block| Piece {
        tone: block.tone,
        name: block.name.map(Into::into),
        text: block.text.into(),
    });
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .gap(px(4.))
        .children(pieces.map(|piece| piece.view(cx)))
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
                    .text_size(px(12.))
                    .text_color(ui::WARNING)
                    .child("↓ More below · scroll to read it all"),
            )
        })
}
