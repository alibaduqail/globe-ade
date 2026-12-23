//! Effort drawn as a globe. It has one band per level, lit from the bottom up, cut along the same
//! curves as the app's mark.
use crate::{
    models::{Catalog, Model},
    theme::Accent,
};
use gpui::{prelude::*, *};
use std::time::Duration;

/// The box the globe is drawn in, and the disc inside it.
const BOX: f32 = 84.;
const DISC: f32 = 78.;
const UNLIT: f32 = 0.17;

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

/// The part of a globe with `count` bands that lies between two of its cuts, counted from the
/// bottom. Every shape it can return is one of a few, because each stays in GPUI's image cache.
fn bands(count: usize, from: usize, to: usize, gap: f32) -> Svg {
    let curve = |cut: usize| {
        let y = 50. + DISC / 2. - cut as f32 * DISC / count as f32;
        format!("M0 {:.2}Q50 {:.2} 100 {:.2}", y - 3., y + 13., y - 9.)
    };
    let mut mask = if to == count {
        r#"<path d="M0 0H100V100H0Z" fill="white"/>"#.to_owned()
    } else {
        format!(r#"<path d="{}V100H0Z" fill="white"/>"#, curve(to))
    };
    if from > 0 {
        mask += &format!(r#"<path d="{}V100H0Z" fill="black"/>"#, curve(from));
    }
    for cut in from.max(1)..=to.min(count - 1) {
        mask += &format!(
            r#"<path d="{}" fill="none" stroke="black" stroke-width="{gap}"/>"#,
            curve(cut)
        );
    }
    let edge = (100. - BOX) / 2.;
    let radius = DISC / 2.;
    svg()
        .data(
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="{BOX}" height="{BOX}" viewBox="{edge} {edge} {BOX} {BOX}"><mask id="m" maskUnits="userSpaceOnUse" x="0" y="0" width="100" height="100">{mask}</mask><circle cx="50" cy="50" r="{radius}" mask="url(#m)"/></svg>"#
            )
            .as_bytes(),
        )
        .absolute()
        .inset_0()
        .size_full()
}

/// A small globe for the button beside a level's name.
pub(crate) fn glyph(gauge: &Gauge, size: Pixels, cx: &App) -> Div {
    let (count, lit) = (gauge.levels.len(), gauge.lit());
    let accent = cx.global::<Accent>().0;
    let gap = if count > 5 { 4. } else { 5. };
    div()
        .relative()
        .flex_shrink_0()
        .size(size)
        .when(lit < count, |el| {
            el.child(bands(count, lit, count, gap).text_color(accent.opacity(UNLIT * 1.6)))
        })
        .when(lit > 0, |el| {
            el.child(bands(count, 0, lit, gap).text_color(accent))
        })
}

/// A change from one number of lit bands to another, numbered so that each one plays once.
#[derive(Clone, Copy)]
pub(crate) struct Fade {
    pub from: usize,
    pub number: usize,
}

/// The large globe. `fade` crosses over from the bands that were lit before.
pub(crate) fn globe(gauge: &Gauge, size: Pixels, fade: Option<Fade>, cx: &App) -> Div {
    let (count, lit) = (gauge.levels.len(), gauge.lit());
    let accent = cx.global::<Accent>().0;
    let strength = |on: bool| if on { 1. } else { UNLIT };
    div()
        .relative()
        .flex_shrink_0()
        .size(size)
        .children((0..count).map(|band| {
            let shape = bands(count, band, band + 1, 2.2);
            let (before, now) = match fade {
                Some(fade) => (strength(band < fade.from), strength(band < lit)),
                None => (0., strength(band < lit)),
            };
            match fade {
                Some(fade) if before != now => shape
                    .with_animation(
                        ElementId::named_usize("band", fade.number * 100 + band),
                        Animation::new(Duration::from_millis(190)).with_easing(ease_out_quint()),
                        move |shape, t| {
                            shape.text_color(accent.opacity(before + (now - before) * t))
                        },
                    )
                    .into_any_element(),
                _ => shape.text_color(accent.opacity(now)).into_any_element(),
            }
        }))
}

/// Where the disc starts inside a globe of this size, and how tall it is.
pub(crate) fn disc(size: Pixels) -> (Pixels, Pixels) {
    (size * ((BOX - DISC) / 2. / BOX), size * (DISC / BOX))
}

#[cfg(test)]
mod tests {
    use super::name;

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
}
