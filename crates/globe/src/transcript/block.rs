use gpui::{prelude::*, *};
use std::ops::Range;

use crate::flow::Band;

pub struct Block {
    kind: Kind,
    pub(super) body: SharedString,
}

enum Kind {
    Prompt(SharedString),
    Reply(SharedString),
    Text,
    Code(SharedString),
    Result,
}

impl Block {
    pub fn prompt(title: impl Into<SharedString>, text: impl Into<SharedString>) -> Self {
        Self {
            kind: Kind::Prompt(title.into()),
            body: text.into(),
        }
    }

    pub fn reply(author: impl Into<SharedString>, text: impl Into<SharedString>) -> Self {
        Self {
            kind: Kind::Reply(author.into()),
            body: text.into(),
        }
    }

    pub fn text(text: impl Into<SharedString>) -> Self {
        Self {
            kind: Kind::Text,
            body: text.into(),
        }
    }

    pub fn code(file: impl Into<SharedString>, text: impl Into<SharedString>) -> Self {
        Self {
            kind: Kind::Code(file.into()),
            body: text.into(),
        }
    }

    pub fn result(text: impl Into<SharedString>) -> Self {
        Self {
            kind: Kind::Result,
            body: text.into(),
        }
    }

    pub(super) fn prompt_title(&self) -> Option<&SharedString> {
        match &self.kind {
            Kind::Prompt(title) => Some(title),
            _ => None,
        }
    }

    pub(super) fn band(&self, previous_bottom: f32, height: f32) -> Band {
        let (gap, color) = match self.kind {
            Kind::Prompt(_) => (super::TOP, 0xcbabff),
            Kind::Reply(_) => (25., 0xffab80),
            Kind::Text => (15., 0xe4cee1),
            Kind::Code(_) => (18., 0x9aaeff),
            Kind::Result => (13., 0x87dcbd),
        };
        let density = if self.prompt_title().is_some() {
            1.
        } else {
            (self.body.len() as f32 / 180.).min(0.9)
        };
        Band {
            top: previous_bottom + gap,
            height,
            color,
            density,
        }
    }

    // Each block is one measured layout. A code panel, including its heading,
    // stays together when adjacent messages move at different speeds.
    pub(super) fn element(
        &self,
        width: Pixels,
        selection: Range<usize>,
    ) -> (AnyElement, TextLayout) {
        let mut text = StyledText::new(self.body.clone());
        if !selection.is_empty() {
            text = text.with_highlights([(
                selection,
                HighlightStyle {
                    background_color: Some(rgb(0x584779).into()),
                    ..Default::default()
                },
            )]);
        } else if matches!(self.kind, Kind::Code(_)) {
            let mut start = 0;
            text = text.with_highlights(self.body.split_inclusive('\n').filter_map(|line| {
                let range = start..start + line.len();
                start = range.end;
                let color = match line.as_bytes().first() {
                    Some(b'+') => 0x8adebe,
                    Some(b'-') => 0xf7a4b4,
                    _ if line.starts_with("ok ") => 0x8adebe,
                    _ if line.contains('"') => 0xffc699,
                    _ if line.trim_start().starts_with("pub ") => 0xc8afff,
                    _ => return None,
                };
                Some((
                    range,
                    HighlightStyle {
                        color: Some(rgb(color).into()),
                        ..Default::default()
                    },
                ))
            }));
        }
        let layout = text.layout().clone();
        let row = div()
            .w(width)
            .flex()
            .flex_col()
            .text_size(px(15.))
            .line_height(px(24.))
            .text_color(rgb(0xe8e6f0));
        let element = match &self.kind {
            Kind::Prompt(_) => row.items_end().child(
                div()
                    .max_w(width * 0.9)
                    .px(px(18.))
                    .py(px(12.))
                    .rounded(px(17.))
                    .rounded_br(px(5.))
                    .text_color(rgb(0xf7f5fd))
                    .bg(rgb(0x393547))
                    .child(text),
            ),
            Kind::Reply(author) => row
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(
                            div()
                                .text_size(px(20.))
                                .text_color(rgb(0xffa678))
                                .child("✳"),
                        )
                        .child(author.clone()),
                )
                .child(text),
            Kind::Text => row.child(text),
            Kind::Code(file) => row
                .rounded(px(12.))
                .border_1()
                .border_color(rgb(0x33333b))
                .bg(rgb(0x141419))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .h(px(39.))
                        .px(px(16.))
                        .rounded_t(px(11.))
                        .bg(rgb(0x26262d))
                        .text_size(px(13.))
                        .text_color(rgb(0xd4d2db))
                        .child(
                            div()
                                .font_family("Menlo")
                                .text_color(rgb(0xbab1f8))
                                .child("‹/›"),
                        )
                        .child(file.clone()),
                )
                .child(
                    div()
                        .w_full()
                        .px(px(16.))
                        .py(px(13.))
                        .font_family("Menlo")
                        .text_size(px(13.))
                        .line_height(px(22.))
                        .child(text),
                ),
            Kind::Result => row
                .flex_row()
                .gap(px(8.))
                .items_center()
                .text_size(px(13.))
                .text_color(rgb(0xb2b1bf))
                .child(div().text_color(rgb(0x85d7b4)).child("✓"))
                .child(div().flex_1().min_w_0().child(text)),
        };
        (element.into_any_element(), layout)
    }
}
