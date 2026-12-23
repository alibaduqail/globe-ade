//! Effort drawn as an upright slider. It has one step per level and fills from the bottom up, in
//! the colours of the active space.
use crate::{
    models::{Catalog, Model},
    theme::Accent,
};
use gpui::{prelude::*, *};
use std::{cmp::Ordering, time::Duration};

const CORNER: Pixels = px(14.);
/// The names of the levels under the current one, on the fill.
pub(crate) const BELOW: u32 = 0xffffffe0;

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
    let top = 14. * (1. - gauge.lit() as f32 / gauge.levels.len() as f32);
    div()
        .relative()
        .flex_shrink_0()
        .w(px(7.))
        .h(px(14.))
        .rounded(px(3.5))
        .bg(rgba(0xffffff2b))
        .child(
            // A short fill has to follow the pill's round end, which clipping in GPUI cannot do.
            svg()
                .data(
                    format!(
                        r#"<svg xmlns="http://www.w3.org/2000/svg" width="7" height="14" viewBox="0 0 7 14"><clipPath id="c"><rect width="7" height="14" rx="3.5"/></clipPath><rect y="{top:.2}" width="7" height="14" clip-path="url(#c)"/></svg>"#
                    )
                    .as_bytes(),
                )
                .absolute()
                .inset_0()
                .size_full()
                .text_color(cx.global::<Accent>().palette.ink),
        )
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
    let (count, lit) = (gauge.levels.len(), gauge.lit());
    let Accent { palette, tile } = cx.global::<Accent>().clone();
    let rise = move |el: Div, share: f32| {
        el.child(palette.fill(&tile, share, CORNER)).child(
            div()
                .absolute()
                .bottom_0()
                .w_full()
                .h(relative(share))
                .pt(px(5.))
                .flex()
                .justify_center()
                .child(
                    div()
                        .debug_selector(|| "effort-handle".into())
                        .w(px(22.))
                        .h(px(3.))
                        .rounded(px(1.5))
                        .bg(rgba(0xffffff80)),
                ),
        )
    };
    let level = div().absolute().inset_0();
    let now = lit as f32 / count as f32;
    let level = match fade {
        // Without a known level the slider is empty, and has no handle to lower.
        Some(fade) if lit > 0 && fade.from != lit => {
            let before = fade.from as f32 / count as f32;
            level
                .with_animation(
                    ElementId::named_usize("rise", fade.number),
                    Animation::new(Duration::from_millis(190)).with_easing(ease_out_quint()),
                    move |el, t| rise(el, before + (now - before) * t),
                )
                .into_any_element()
        }
        _ if lit > 0 => rise(level, now).into_any_element(),
        _ => level.into_any_element(),
    };
    let names = gauge.levels.iter().enumerate().rev().map(|(i, level)| {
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
            .map(|el| match (i + 1).cmp(&lit) {
                Ordering::Less => el.text_color(rgba(BELOW)),
                // The handle is above this one.
                Ordering::Equal => el
                    .pt(px(4.))
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(0xffffff)),
                Ordering::Greater => el
                    .text_color(rgb(0xa9a5b5))
                    .hover(|el| el.text_color(rgb(0xf0edf7))),
            })
            .child(div().min_w_0().truncate().child(name(level)))
    });
    div()
        .relative()
        .rounded(CORNER)
        .bg(rgba(0xffffff0f))
        .child(level)
        .child(
            div()
                .relative()
                .size_full()
                .flex()
                .flex_col()
                .children(names),
        )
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
