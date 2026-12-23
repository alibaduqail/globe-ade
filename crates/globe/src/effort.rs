//! Effort drawn as an upright slider. It has one step per level and fills from the bottom up, in
//! the active space's colour. The top of the fill breaks up into pixels.
use crate::{
    models::{Catalog, Model},
    theme::{Accent, ON_ACCENT},
};
use gpui::{prelude::*, *};
use std::time::Duration;

const CORNER: Pixels = px(8.);
/// One pixel of the fill's upper edge, and how many rows of them there are.
const CELL: Pixels = px(2.);
const ROWS: usize = 6;

pub(crate) fn name(level: &str) -> String {
    if level == "xhigh" {
        return "Extra high".into();
    }
    let mut letters = level.chars();
    letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default()
}

/// The levels a model offers, and how many of them are lit when it runs at `level`.
pub(crate) struct Gauge {
    pub levels: Vec<String>,
    pub level: Option<String>,
}

impl Gauge {
    pub fn read(model: &Model, chosen: Option<&str>, cx: &App) -> Result<Self, String> {
        let catalog = cx.global::<Catalog>();
        Ok(Self {
            levels: catalog.efforts(model)?,
            level: catalog.level(model, chosen),
        })
    }

    pub fn lit(&self) -> usize {
        self.levels
            .iter()
            .position(|level| Some(level) == self.level.as_ref())
            .map_or(0, |i| i + 1)
    }
}

/// A small copy of the slider for the button beside a level's name.
pub(crate) fn glyph(gauge: &Gauge, cx: &App) -> Div {
    let (count, lit) = (gauge.levels.len(), gauge.lit());
    div()
        .relative()
        .flex_shrink_0()
        .w(px(7.))
        .h(px(14.))
        .rounded(px(2.))
        .bg(rgba(0xffffff2b))
        .when(lit > 0, |el| {
            el.child(
                div()
                    .absolute()
                    .bottom_0()
                    .w_full()
                    .h(relative(lit as f32 / count as f32))
                    // The lowest of many levels would be too thin to see.
                    .min_h(px(3.))
                    .rounded_b(px(2.))
                    .when(lit == count, |el| el.rounded(px(2.)))
                    .bg(cx.global::<Accent>().0),
            )
        })
}

/// Whether a cell of the fill's upper edge is drawn. Ordered dithering thins the rows out upwards.
fn drawn(row: usize, column: usize) -> bool {
    // Each bit of the position picks one of four cells, and the lowest bit weighs the most.
    let place = (0..3).fold(0, |place, bit| {
        let (x, y) = (column >> bit & 1, row >> bit & 1);
        place << 2 | (x ^ y) << 1 | y
    });
    let density = 0.08 + 0.88 * row as f32 / ROWS as f32;
    (place as f32 + 0.5) / 64. < density
}

/// Fills the bottom `share` of a track with one colour that breaks up into pixels at the top.
fn paint_fill(track: Bounds<Pixels>, share: f32, color: Rgba, window: &mut Window) {
    let above = track.size.height * (1. - share);
    // The pixels straddle the boundary between two levels. A full track has no edge.
    let top = track.top() + (above + above.min(px(5.))).round();
    let round = (CORNER - (top - track.top())).max(Pixels::ZERO);
    window.paint_quad(
        fill(
            Bounds::from_corners(point(track.left(), top), track.bottom_right()),
            color,
        )
        .corner_radii(Corners {
            top_left: round,
            top_right: round,
            bottom_left: CORNER,
            bottom_right: CORNER,
        }),
    );
    let columns = (track.size.width / CELL).ceil() as usize;
    for row in 0..ROWS {
        let y = top - CELL * (ROWS - row) as f32;
        if y < track.top() {
            continue;
        }
        for column in (0..columns).filter(|column| drawn(row, *column)) {
            let cell = Bounds::new(
                point(track.left() + CELL * column as f32, y),
                size(CELL, CELL),
            );
            window.paint_quad(fill(cell.intersect(&track), color));
        }
    }
}

/// A change from one number of lit levels to another, numbered so that each one plays once.
#[derive(Clone, Copy)]
pub(crate) struct Fade {
    pub from: usize,
    pub number: usize,
}

/// The slider's track, with a name for each level. Its fill rises to the current one, and `fade`
/// starts it from the level that was lit before.
pub(crate) fn track(gauge: &Gauge, fade: Option<Fade>, cx: &App) -> Div {
    let (levels, lit) = (gauge.levels.clone(), gauge.lit());
    let count = levels.len() as f32;
    let accent = cx.global::<Accent>().0;
    let filled = move |el: Div, share: f32| {
        let names = levels.iter().enumerate().rev().map(|(i, level)| {
            let current = i + 1 == lit;
            // A moving fill passes the names one by one.
            let covered = share * count > i as f32 + 0.5;
            let selector = format!("effort-{level}");
            div()
                .debug_selector(move || selector)
                .flex_1()
                .min_h_0()
                .px(px(4.))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.5))
                .when(current, |el| {
                    el.text_size(px(13.)).font_weight(FontWeight::SEMIBOLD)
                })
                .map(|el| match (covered, current) {
                    (true, true) => el.text_color(rgb(ON_ACCENT)),
                    (true, false) => el.text_color(rgb(ON_ACCENT).opacity(0.8)),
                    (false, _) => el
                        .text_color(rgb(0xa9a5b5))
                        .hover(|el| el.text_color(rgb(0xf0edf7))),
                })
                .child(div().min_w_0().truncate().child(name(level)))
        });
        el.when(share > 0., |el| {
            el.child(
                div()
                    .debug_selector(|| "effort-fill".into())
                    .absolute()
                    .inset_0()
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, _| paint_fill(bounds, share, accent, window),
                        )
                        .size_full(),
                    ),
            )
        })
        .child(
            div()
                .relative()
                .size_full()
                .flex()
                .flex_col()
                .children(names),
        )
    };
    let track = div().absolute().inset_0();
    let now = lit as f32 / count;
    let track = match fade {
        // Without a known level the slider is empty at once, and has no edge to lower.
        Some(fade) if lit > 0 && fade.from != lit => {
            let before = fade.from as f32 / count;
            track
                .with_animation(
                    ElementId::named_usize("rise", fade.number),
                    Animation::new(Duration::from_millis(190)).with_easing(ease_out_quint()),
                    move |el, t| filled(el, before + (now - before) * t),
                )
                .into_any_element()
        }
        _ => filled(track, now).into_any_element(),
    };
    div()
        .relative()
        .rounded(CORNER)
        .bg(rgba(0xffffff0f))
        .child(track)
}

#[cfg(test)]
mod tests {
    use super::{ROWS, drawn, name};

    #[test]
    fn levels_have_plain_names() {
        for (level, shown) in [
            ("low", "Low"),
            ("xhigh", "Extra high"),
            ("persistent", "Persistent"),
            ("ångström", "Ångström"),
            ("", ""),
        ] {
            assert_eq!(name(level), shown);
        }
    }
    #[test]
    fn the_edge_thins_out_upwards() {
        let cells = |row| (0..8).filter(|column| drawn(row, *column)).count();
        // Two rows together, because the order alternates between them.
        let pairs: Vec<_> = (0..ROWS / 2)
            .map(|i| cells(2 * i) + cells(2 * i + 1))
            .collect();
        assert!(
            pairs.is_sorted_by(|above, below| above < below),
            "{pairs:?}"
        );
        assert!(pairs[0] > 0 && pairs[pairs.len() - 1] < 16, "{pairs:?}");
    }
}
