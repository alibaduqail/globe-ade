//! A two-color gradient and a reusable, ordered dither tile. The grain is
//! fixed to the window rather than regenerated while the transcript scrolls.
use gpui::{prelude::*, *};
use image::{Frame, RgbaImage};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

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
        Self(50)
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
    pub fn for_space(i: usize) -> Self {
        use Hue as H;
        let pairs = [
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

    pub fn backdrop(self, tile: &Arc<RenderImage>, sidebar_width: Option<Pixels>) -> Div {
        self.palette().backdrop(tile, sidebar_width)
    }
}

/// The active space's colours, for the controls of the chat it shows.
#[derive(Clone)]
pub(crate) struct Accent {
    pub palette: Palette,
    /// The [`dither`] tile that every surface shares.
    pub tile: Arc<RenderImage>,
}

/// Text and icons drawn on a palette's ink.
pub(crate) const ON_ACCENT: u32 = 0x17171c;

impl Global for Accent {}

impl Default for Accent {
    fn default() -> Self {
        Self {
            palette: Theme::for_space(0).palette(),
            tile: dither(),
        }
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

    /// The gradient and grain on a control, for white text. They span its whole height, but only
    /// the bottom `share` of them shows. A sidebar's shade would be too dim on so small an area.
    pub fn fill(self, tile: &Arc<RenderImage>, share: f32, radius: Pixels) -> Div {
        let shown = move |control: Bounds<Pixels>| {
            // Whole pixels keep the grain sharp.
            let height = (control.size.height * share).round();
            Bounds::new(
                point(control.left(), control.bottom() - height),
                size(control.size.width, height),
            )
        };
        let edge = self.top.blend(self.bottom.opacity(1. - share));
        let gradient = linear_gradient(
            163.,
            linear_color_stop(edge, 0.),
            linear_color_stop(self.bottom, 1.),
        );
        div()
            .absolute()
            .inset_0()
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        window.paint_quad(fill(shown(bounds), gradient).corner_radii(radius));
                    },
                )
                .absolute()
                .inset_0(),
            )
            .children(
                self.grain
                    .into_iter()
                    .filter(|(_, opacity)| *opacity > 0.)
                    .map(|(pitch, opacity)| {
                        let tile = tile.clone();
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, _| {
                                for (piece, corners) in pieces(shown(bounds), pitch, radius) {
                                    let side = px(TILE as f32 * pitch);
                                    let image = Bounds::new(piece.origin, size(side, side));
                                    let _ = window.paint_image(
                                        piece,
                                        image,
                                        corners,
                                        tile.clone(),
                                        0,
                                        false,
                                    );
                                }
                            },
                        )
                        .absolute()
                        .inset_0()
                        .opacity(opacity)
                    }),
            )
    }

    pub fn backdrop(self, tile: &Arc<RenderImage>, sidebar_width: Option<Pixels>) -> Div {
        div()
            .absolute()
            .size_full()
            .bg(linear_gradient(
                163.,
                linear_color_stop(self.top.opacity(0.81), 0.),
                linear_color_stop(self.bottom.opacity(0.81), 1.),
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

/// Cuts a rounded area into pieces that one tile each can cover. An image rounds only its own
/// corners, so the pieces are about equal and never too small to hold one.
fn pieces(
    area: Bounds<Pixels>,
    pitch: f32,
    radius: Pixels,
) -> Vec<(Bounds<Pixels>, Corners<Pixels>)> {
    let cut = |length: Pixels| {
        let count = (length / px(TILE as f32 * pitch)).ceil() as usize;
        // The pattern repeats every four cells, so it carries on across a cut.
        let step = px(4. * pitch);
        let each = step * (length / count as f32 / step).ceil();
        (0..count).map(move |i| {
            let start = each * i as f32;
            let end = if i + 1 == count { length } else { start + each };
            (start, end, i == 0, i + 1 == count)
        })
    };
    let round = |corner: bool| if corner { radius } else { Pixels::ZERO };
    cut(area.size.height)
        .flat_map(|(top, bottom, first, last)| {
            cut(area.size.width).map(move |(left, right, leftmost, rightmost)| {
                let piece = Bounds::from_corners(
                    area.origin + point(left, top),
                    area.origin + point(right, bottom),
                );
                let corners = Corners {
                    top_left: round(first && leftmost),
                    top_right: round(first && rightmost),
                    bottom_right: round(last && rightmost),
                    bottom_left: round(last && leftmost),
                };
                (piece, corners)
            })
        })
        .collect()
}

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
    use super::{Grain, HUES, ON_ACCENT, Theme, dither, pieces};
    use crate::effort::BELOW;
    use gpui::{Bounds, Pixels, Rgba, point, px, rgb, rgba, size};

    fn contrast(a: Rgba, b: Rgba) -> f32 {
        let light = |color: Rgba| {
            let part = |c: f32| {
                if c <= 0.04045 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * part(color.r) + 0.7152 * part(color.g) + 0.0722 * part(color.b) + 0.05
        };
        let (a, b) = (light(a), light(b));
        a.max(b) / a.min(b)
    }

    #[test]
    fn faded_white_text_is_readable_on_every_filled_control() {
        for hue in HUES {
            let color = rgb(hue.colors().0);
            let contrast = contrast(color.blend(rgba(BELOW)), color);
            assert!(contrast >= 4.5, "{hue:?}: {contrast}");
        }
    }

    #[test]
    fn grain_covers_a_control_and_rounds_only_its_corners() {
        let radius = px(14.);
        for (width, height) in [
            (33., 21.),
            (84., 41.),
            (84., 163.),
            (84., 366.),
            (330., 21.),
        ] {
            for pitch in [1., 2.] {
                let area = Bounds::new(point(px(5.), px(9.)), size(px(width), px(height)));
                let pieces = pieces(area, pitch, radius);
                let mut covered = 0.;
                for (piece, corners) in &pieces {
                    let (w, h) = (piece.size.width, piece.size.height);
                    assert!(w <= px(160. * pitch) && h <= px(160. * pitch));
                    // A smaller piece could not hold the corner, and grain would spill past it.
                    assert!(w >= radius.min(area.size.width) && h >= radius.min(area.size.height));
                    assert_eq!(piece.intersect(&area), *piece);
                    covered += f32::from(w) * f32::from(h);
                    for (rounded, corner, of) in [
                        (corners.top_left, piece.origin, area.origin),
                        (corners.top_right, piece.top_right(), area.top_right()),
                        (corners.bottom_left, piece.bottom_left(), area.bottom_left()),
                        (
                            corners.bottom_right,
                            piece.bottom_right(),
                            area.bottom_right(),
                        ),
                    ] {
                        let expected = if corner == of { radius } else { Pixels::ZERO };
                        assert_eq!(rounded, expected);
                    }
                }
                assert_eq!(covered, width * height);
            }
        }
        let empty = Bounds::new(point(px(5.), px(9.)), size(px(84.), px(0.)));
        assert!(pieces(empty, 1., radius).is_empty());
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
                let contrast = contrast(ink, rgb(ON_ACCENT));
                assert!(contrast >= 4.5, "{top:?} {bottom:?}: {contrast}");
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
