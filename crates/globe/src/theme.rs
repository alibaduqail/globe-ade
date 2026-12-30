//! A two-color gradient and a reusable, ordered dither tile. The grain is
//! fixed to the window rather than regenerated while the transcript scrolls.
use crate::ui;
use gpui::{prelude::*, *};
use image::{Frame, RgbaImage};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub(crate) mod appearance;
pub(crate) mod paint;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Hue {
    Rose,
    Coral,
    Honey,
    Moss,
    Lagoon,
    Ocean,
    Iris,
    Slate,
}

pub const HUES: [Hue; 8] = [
    Hue::Rose,
    Hue::Coral,
    Hue::Honey,
    Hue::Moss,
    Hue::Lagoon,
    Hue::Ocean,
    Hue::Iris,
    Hue::Slate,
];

impl Hue {
    pub fn name(self) -> &'static str {
        match self {
            Self::Rose => "Rose",
            Self::Coral => "Coral",
            Self::Honey => "Honey",
            Self::Moss => "Moss",
            Self::Lagoon => "Lagoon",
            Self::Ocean => "Ocean",
            Self::Iris => "Iris",
            Self::Slate => "Slate",
        }
    }

    pub fn colors(self) -> (u32, u32) {
        // The darker tone carries white type. The brighter one lights the nodes.
        match self {
            Self::Rose => (0x8c405f, 0xff98c5),
            Self::Coral => (0x995349, 0xffaf8c),
            Self::Honey => (0x896136, 0xffd787),
            Self::Moss => (0x456947, 0xb9eb91),
            Self::Lagoon => (0x236761, 0x7df2d5),
            Self::Ocean => (0x2a5086, 0x81caff),
            Self::Iris => (0x544495, 0xbba6ff),
            Self::Slate => (0x353746, 0xc6d0ef),
        }
    }
}

/// How strong the dither is, from 0 (none) to 100 percent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "SavedGrain")]
pub struct Grain(u8);

impl Grain {
    pub const MIDDLE: Self = Self(50);

    pub fn new(percent: u8) -> Self {
        Self(percent.min(100))
    }

    pub fn percent(self) -> u8 {
        self.0
    }

    /// The pixel pitch and opacity of the fine tile, then of the coarse one.
    /// Only opacity follows the dial, so the pattern never slides or rescales.
    fn layers(self) -> [(f32, f32); 2] {
        const FINE: f32 = 0.65;
        let dial = f32::from(self.0) / 50.;
        let (fine, coarse) = if dial <= 1. {
            (FINE * dial, 0.)
        } else {
            // Fading both in a straight line would weaken the texture past halfway.
            let coarse = dial - 1.;
            (FINE * (1. - coarse * coarse), coarse)
        };
        [(1., fine), (2., coarse)]
    }
}

impl Default for Grain {
    fn default() -> Self {
        Self::MIDDLE
    }
}

/// Settings written before the dial existed name one of three presets.
#[derive(Deserialize)]
#[serde(untagged)]
enum SavedGrain {
    Percent(i64),
    Preset(Preset),
}

#[derive(Deserialize)]
enum Preset {
    Smooth,
    Fine,
    Bold,
}

impl From<SavedGrain> for Grain {
    fn from(saved: SavedGrain) -> Self {
        match saved {
            // One out-of-range number must not cost the user every saved space.
            SavedGrain::Percent(percent) => Self(percent.clamp(0, 100) as u8),
            SavedGrain::Preset(Preset::Smooth) => Self(0),
            SavedGrain::Preset(Preset::Fine) => Self(50),
            SavedGrain::Preset(Preset::Bold) => Self(100),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Theme {
    pub top: Hue,
    pub bottom: Hue,
    pub grain: Grain,
}

impl Theme {
    /// How many different themes [`Theme::for_space`] has.
    pub const USUAL: usize = 6;

    pub fn for_space(i: usize) -> Self {
        use Hue as H;
        let pairs: [_; Self::USUAL] = [
            (H::Coral, H::Iris),
            (H::Lagoon, H::Ocean),
            (H::Rose, H::Slate),
            (H::Moss, H::Lagoon),
            (H::Iris, H::Rose),
            (H::Honey, H::Coral),
        ];
        let (top, bottom) = pairs[i % pairs.len()];
        Self {
            top,
            bottom,
            grain: Grain::default(),
        }
    }

    pub fn palette(self) -> Palette {
        let (top, warm) = self.top.colors();
        let (bottom, cool) = self.bottom.colors();
        Palette {
            top: rgb(top),
            bottom: rgb(bottom),
            ink: rgb(warm)
                .blend(rgb(cool).opacity(0.2))
                .blend(rgba(0xffffff40)),
            grain: self.grain.layers(),
        }
    }

    pub(crate) fn accent(self, tone: appearance::Tone) -> Rgba {
        match tone {
            appearance::Tone::Light => rgb(self.top.colors().0).blend(rgba(0x00000046)),
            appearance::Tone::Dark => self.palette().ink,
        }
    }

    pub fn backdrop(self, tile: &Arc<RenderImage>, sidebar_width: Option<Pixels>) -> Div {
        self.palette().backdrop(tile, sidebar_width)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    top: Rgba,
    bottom: Rgba,
    pub ink: Rgba,
    grain: [(f32, f32); 2],
}

impl Palette {
    pub fn blend(mut self, other: Self, fraction: f32) -> Self {
        let t = fraction.clamp(0., 1.);
        self.top = self.top.blend(other.top.opacity(t));
        self.bottom = self.bottom.blend(other.bottom.opacity(t));
        self.ink = self.ink.blend(other.ink.opacity(t));
        for ((_, opacity), (_, target)) in self.grain.iter_mut().zip(other.grain) {
            *opacity = *opacity * (1. - t) + target * t;
        }
        self
    }

    pub fn backdrop(self, tile: &Arc<RenderImage>, sidebar_width: Option<Pixels>) -> Div {
        // What is behind the window shows through, unless that makes it hard to read.
        let sight = ui::sight();
        let clear = if sight.opaque || sight.contrast {
            1.
        } else {
            SOLID
        };
        div()
            .absolute()
            .size_full()
            .bg(linear_gradient(
                163.,
                linear_color_stop(self.top.opacity(clear), 0.),
                linear_color_stop(self.bottom.opacity(clear), 1.),
            ))
            .child(div().size_full().bg(linear_gradient(
                198.,
                linear_color_stop(rgba(0x261b3e06), 0.),
                linear_color_stop(rgba(0x130d2d6a), 0.77),
            )))
            .children(
                self.grain
                    .into_iter()
                    .filter(|(_, opacity)| *opacity > 0.)
                    .map(|(pitch, opacity)| {
                        let texture = tile.clone();
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, _| {
                                let side = px(TILE as f32 * pitch);
                                let exposed = sidebar_width.unwrap_or(bounds.size.width);
                                let mut y = bounds.top();
                                while y < bounds.bottom() {
                                    let mut x = bounds.left();
                                    while x < bounds.right() {
                                        // The content card covers the interior of the window.
                                        if x < bounds.left() + exposed
                                            || x + side > bounds.right() - px(8.)
                                            || y == bounds.top()
                                            || y + side > bounds.bottom() - px(8.)
                                        {
                                            let image = Bounds::new(point(x, y), size(side, side));
                                            let _ = window.paint_image(
                                                bounds,
                                                image,
                                                Corners::default(),
                                                texture.clone(),
                                                0,
                                                false,
                                            );
                                        }
                                        x += side;
                                    }
                                    y += side;
                                }
                            },
                        )
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .opacity(opacity)
                    }),
            )
    }
}

/// How much of the backdrop is its own colour.
const SOLID: f32 = 0.81;
const TILE: u32 = 160;
pub fn dither() -> Arc<RenderImage> {
    const BAYER: [[i32; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
    let mut state = 7_u32;
    let pixels = RgbaImage::from_fn(TILE, TILE, |x, y| {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        let noise = (state >> 27) as i32 - 16;
        let value = 4 * BAYER[y as usize % 4][x as usize % 4] - 30 + noise;
        let shade = if value > 0 { 255 } else { 0 };
        image::Rgba([shade, shade, shade, value.unsigned_abs() as u8])
    });
    Arc::new(RenderImage::new([Frame::new(pixels)]))
}

#[cfg(test)]
mod tests {
    use super::appearance::{BUILT_INS, Tone};
    use super::{Grain, HUES, SOLID, Theme, dither};
    use crate::ui::{self, tests::contrast};
    use gpui::{Rgba, rgba, white};

    #[test]
    fn each_appearance_paints_its_canvas_and_keeps_text_and_actions_readable() {
        let project = Theme::for_space(0);
        ui::enter(project);
        for (name, light, dark) in BUILT_INS {
            for (tone, colors) in [(Tone::Light, light), (Tone::Dark, dark)] {
                ui::set_palette(tone, colors);
                assert_eq!(
                    Rgba::from(ui::CARD),
                    gpui::rgb(colors.canvas.0),
                    "{name} {tone:?}"
                );
                for background in [ui::CARD, ui::RAISED, ui::SUNKEN, ui::SIDEBAR] {
                    for text in [
                        ui::TEXT,
                        ui::MUTED,
                        ui::STRONG,
                        ui::ACCENT,
                        ui::CODE_WORD,
                        ui::DANGER,
                    ] {
                        let ratio = contrast(text.into(), background.into());
                        assert!(
                            ratio >= 4.5,
                            "{name} {tone:?} {text:?} on {background:?} = {ratio}"
                        );
                    }
                }
                assert!(contrast(ui::ON_ACCENT.into(), ui::ACCENT.into()) >= 4.5);
            }
        }
        ui::set_palette(Tone::Dark, BUILT_INS[0].2);
        assert_eq!(Rgba::from(ui::ACCENT), project.palette().ink);
    }

    #[test]
    fn a_dim_custom_theme_keeps_controls_and_code_readable() {
        use super::appearance::{Color, Colors, Syntax};
        for (tone, canvas) in [(Tone::Light, 0x878787), (Tone::Dark, 0x686868)] {
            let same = Some(Color(canvas));
            let colors = Colors {
                canvas: Color(canvas),
                accent: same,
                text: same,
                text_muted: same,
                syntax: Syntax {
                    keyword: same,
                    ..Default::default()
                },
                ..Default::default()
            };
            for accent in [same, None] {
                ui::set_palette(tone, Colors { accent, ..colors });
                for surface in [ui::CARD, ui::RAISED, ui::SUNKEN, ui::SIDE_SELECTED] {
                    for layer in [ui::NONE, ui::HOVER, ui::SELECTED] {
                        let ground = Rgba::from(surface).blend(layer.into());
                        for text in [ui::TEXT, ui::ACCENT, ui::MUTED, ui::CODE_WORD] {
                            let ratio = contrast(text.into(), ground);
                            assert!(
                                ratio >= 4.5,
                                "{tone:?} {text:?} on {surface:?} + {layer:?} = {ratio}"
                            );
                        }
                    }
                }
                assert!(contrast(ui::ON_ACCENT.into(), ui::ACCENT.into()) >= 4.5);
            }
        }
        ui::set_palette(Tone::Dark, BUILT_INS[0].2);
    }

    #[test]
    fn dark_text_is_readable_on_every_space_colour() {
        for top in HUES {
            for bottom in HUES {
                let theme = Theme {
                    top,
                    bottom,
                    grain: Grain::default(),
                };
                let ink = theme.palette().ink;
                assert_eq!(ink.a, 1.);
                let contrast = contrast(ui::ON_ACCENT.into(), ink);
                assert!(contrast >= 4.5, "{top:?} {bottom:?}: {contrast}");
            }
        }
    }

    /// The branch under the selected thread, the smallest text that is always there, over a
    /// white window behind Globe, the worst there is. Both ends of the gradient are lighter
    /// than what lies between them, and its shadow only darkens them.
    #[test]
    fn the_selected_thread_is_readable_in_every_theme() {
        for theme in (0..6).map(Theme::for_space) {
            let palette = theme.palette();
            for end in [palette.top, palette.bottom] {
                let backdrop = Rgba::from(white()).blend(end.opacity(SOLID));
                for group in [rgba(0), rgba(0xffffff15)] {
                    let row = backdrop.blend(group).blend(ui::SIDE_SELECTED.into());
                    let contrast = contrast(ui::SIDE_MUTED.into(), row);
                    assert!(contrast >= 4.5, "{theme:?}: {contrast}");
                }
            }
        }
    }

    #[test]
    fn both_gradient_stops_title_ink_and_grain_blend_together() {
        let a = Theme::for_space(0).palette();
        let b = Theme {
            grain: Grain::new(100),
            ..Theme::for_space(1)
        }
        .palette();
        assert_eq!(a.blend(b, 0.), a);
        assert_eq!(a.blend(b, 1.), b);
        let mid = a.blend(b, 0.5);
        for (start, middle, end) in [
            (a.top, mid.top, b.top),
            (a.bottom, mid.bottom, b.bottom),
            (a.ink, mid.ink, b.ink),
        ] {
            assert_eq!(middle.r, (start.r + end.r) / 2.);
            assert_eq!(middle.g, (start.g + end.g) / 2.);
            assert_eq!(middle.b, (start.b + end.b) / 2.);
            assert_eq!(middle.a, 1.);
        }
        assert_eq!(mid.grain, [(1., 0.325), (2., 0.5)]);
    }

    #[test]
    fn the_dial_stays_between_0_and_100() {
        assert_eq!(Grain::default().percent(), 50);
        for (asked, kept) in [(0, 0), (37, 37), (100, 100), (101, 100), (u8::MAX, 100)] {
            assert_eq!(Grain::new(asked).percent(), kept);
        }
    }

    #[test]
    fn saved_presets_become_dial_positions_and_save_as_numbers() {
        for (saved, percent) in [
            (r#""Smooth""#, 0),
            (r#""Fine""#, 50),
            (r#""Bold""#, 100),
            ("0", 0),
            ("73", 73),
            ("100", 100),
            ("101", 100),
            ("4000", 100),
            ("-1", 0),
        ] {
            let json = format!(r#"{{"top":"Rose","bottom":"Slate","grain":{saved}}}"#);
            let theme: Theme = serde_json::from_str(&json).expect(saved);
            assert_eq!(theme.grain, Grain::new(percent), "{saved}");
            assert_eq!(
                serde_json::to_value(theme).expect(saved)["grain"],
                serde_json::json!(percent),
            );
        }
        assert!(serde_json::from_str::<Grain>(r#""Coarse""#).is_err());
    }

    #[test]
    fn the_old_presets_keep_their_exact_tiles() {
        for (percent, fine, coarse) in [(0, 0., 0.), (50, 0.65, 0.), (100, 0., 1.)] {
            assert_eq!(Grain::new(percent).layers(), [(1., fine), (2., coarse)]);
        }
    }

    #[test]
    fn turning_the_dial_up_always_adds_texture_and_never_jumps() {
        let tile = dither();
        let pixel = |x: usize, y: usize| {
            let bytes = &tile.as_bytes(0).expect("one frame")[4 * (y * 160 + x)..];
            (f32::from(bytes[0]) / 255., f32::from(bytes[3]) / 255.)
        };
        // The spread of brightness the tiles leave on flat mid-gray.
        let contrast = |percent| {
            let [(_, fine), (_, coarse)] = Grain::new(percent).layers();
            let (mut sum, mut squares) = (0., 0.);
            for (x, y) in (0..160).flat_map(|y| (0..160).map(move |x| (x, y))) {
                let mut light = 0.5;
                for ((shade, alpha), opacity) in
                    [(pixel(x, y), fine), (pixel(x / 2, y / 2), coarse)]
                {
                    light += (shade - light) * alpha * opacity;
                }
                sum += f64::from(light);
                squares += f64::from(light * light);
            }
            let mean = sum / 25_600.;
            (squares / 25_600. - mean * mean).max(0.).sqrt()
        };
        let levels: Vec<_> = (0..=100).map(contrast).collect();
        for (percent, pair) in levels.windows(2).enumerate() {
            let step = (pair[1] - pair[0]) / levels[100];
            assert!(step > 0. && step < 0.03, "{percent}: {step}");
        }
    }
}
