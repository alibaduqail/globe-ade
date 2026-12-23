//! The dither pattern of the globe and of words that sharpen. Its cells follow the grain of the
//! space, and its pictures are drawn once at the resolution of the screen.
use crate::{graph::small::RIM, theme::Theme};
use gpui::{
    Bounds, Corners, Hsla, PaintQuad, Pixels, Point, RenderImage, Rgba, Window, fill, point, px,
    rgb, size,
};
use image::{Frame, RgbaImage};
use std::{collections::HashMap, sync::Arc};

const BAYER: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

fn threshold(x: u32, y: u32) -> f32 {
    (f32::from(BAYER[y as usize % 4][x as usize % 4]) + 0.5) / 16.
}

/// Cells in a picture of holes, which repeats across a line of text.
const TILE: [u32; 2] = [64, 16];

/// The steps in which holes open.
const LEVELS: f32 = 16.;

/// What the pictures were drawn for.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Look {
    pub theme: Theme,
    pub scale: f32,
    /// The radius of the globe.
    pub radius: f32,
}

impl Look {
    /// The side of one cell, a whole number of pixels on the screen.
    pub fn cell(&self) -> f32 {
        let grain = f32::from(self.theme.grain.percent());
        ((1. + grain * 0.02) * self.scale).round().max(1.) / self.scale
    }

    /// How much of the pattern shows. Without any, words fade in and the globe is smooth.
    pub fn strength(&self) -> f32 {
        (f32::from(self.theme.grain.percent()) / 25.).min(1.)
    }

    pub fn warm(&self) -> Hsla {
        rgb(self.theme.top.colors().1).into()
    }

    pub fn cool(&self) -> Hsla {
        rgb(self.theme.bottom.colors().1).into()
    }

    pub fn ink(&self) -> Hsla {
        self.theme.palette().ink.into()
    }

    /// Moves a place to the edge of the nearest pixel.
    pub fn snap(&self, at: Pixels) -> Pixels {
        px((f32::from(at) * self.scale).round() / self.scale)
    }
}

#[derive(Default)]
pub(super) struct Pictures {
    look: Option<Look>,
    /// By how far the holes are open, and the colour around them.
    holes: HashMap<(u8, u32), Arc<RenderImage>>,
    body: Option<Arc<RenderImage>>,
}

impl Pictures {
    /// Drops the pictures that were drawn for another look.
    pub fn keep(&mut self, look: Option<Look>, window: &mut Window) {
        if self.look != look {
            for picture in self
                .holes
                .drain()
                .map(|(_, picture)| picture)
                .chain(self.body.take())
            {
                let _ = window.drop_image(picture);
            }
            self.look = look;
        }
    }

    /// Covers `area` in `color`, except for the holes that are `open` already. The pattern starts
    /// at `origin`.
    pub fn cover(
        &mut self,
        area: Bounds<Pixels>,
        origin: Point<Pixels>,
        open: f32,
        color: Rgba,
        window: &mut Window,
    ) {
        let Some(look) = self.look else { return };
        let level = (open.clamp(0., 1.) * LEVELS).round();
        let picture = self
            .holes
            .entry((level as u8, color.into()))
            .or_insert_with(|| {
                let strength = look.strength();
                draw(TILE, (look.cell() * look.scale) as u32, |x, y| {
                    let closed = if threshold(x, y) < level / LEVELS {
                        0.
                    } else {
                        strength
                    };
                    (color, closed)
                })
            });
        let tile = size(
            px(TILE[0] as f32 * look.cell()),
            px(TILE[1] as f32 * look.cell()),
        );
        let skipped = |at: Pixels, from: Pixels, side: Pixels| ((at - from) / side).floor() * side;
        let mut y = origin.y + skipped(area.top(), origin.y, tile.height);
        while y < area.bottom() {
            let mut x = origin.x + skipped(area.left(), origin.x, tile.width);
            while x < area.right() {
                let place = Bounds::new(point(x, y), tile);
                let _ =
                    window.paint_image(area, place, Corners::default(), picture.clone(), 0, false);
                x += tile.width;
            }
            y += tile.height;
        }
    }

    /// The shaded body of the globe.
    pub fn body(&mut self, center: Point<Pixels>, window: &mut Window) {
        let Some(look) = self.look else { return };
        let strength = look.strength();
        let cell = if strength > 0. {
            look.cell()
        } else {
            1. / look.scale
        };
        let half = (look.radius * RIM / cell).ceil();
        let picture = self.body.get_or_insert_with(|| {
            let (warm, cool) = (look.warm().into(), look.cool().into());
            let side = half as u32 * 2;
            draw([side, side], (cell * look.scale).round() as u32, |x, y| {
                let across = |i: u32| (i as f32 + 0.5 - half) / half;
                let (u, v) = (across(x), across(y));
                let rest = 1. - u * u - v * v;
                if rest <= 0. {
                    return (warm, 0.);
                }
                let light = (0.5 * rest.sqrt() - 0.5 * u - 0.55 * v + 0.05).clamp(0., 1.);
                let light = 0.1 + 0.8 * light;
                let dot = if light > threshold(x, y) {
                    strength
                } else {
                    0.
                };
                let shade = (u + v) * 0.5 + 0.5;
                let color = if strength > 0. {
                    if shade > threshold(x + 1, y + 2) {
                        cool
                    } else {
                        warm
                    }
                } else {
                    let mix = shade.clamp(0., 1.);
                    Rgba {
                        r: warm.r + (cool.r - warm.r) * mix,
                        g: warm.g + (cool.g - warm.g) * mix,
                        b: warm.b + (cool.b - warm.b) * mix,
                        a: 1.,
                    }
                };
                (color, (light * (1. - strength) + dot) * 0.34)
            })
        });
        let corner = center - point(px(half * cell), px(half * cell));
        let corner = point(look.snap(corner.x), look.snap(corner.y));
        let place = Bounds::new(corner, size(px(2. * half * cell), px(2. * half * cell)));
        let _ = window.paint_image(place, place, Corners::default(), picture.clone(), 0, false);
    }
}

/// A picture of `cells`, each `side` pixels wide.
fn draw(cells: [u32; 2], side: u32, color: impl Fn(u32, u32) -> (Rgba, f32)) -> Arc<RenderImage> {
    let side = side.max(1);
    let byte = |v: f32| (v * 255.).round() as u8;
    let small = RgbaImage::from_fn(cells[0], cells[1], |x, y| {
        let (color, alpha) = color(x, y);
        // GPUI takes blue first.
        image::Rgba([byte(color.b), byte(color.g), byte(color.r), byte(alpha)])
    });
    let pixels = RgbaImage::from_fn(cells[0] * side, cells[1] * side, |x, y| {
        *small.get_pixel(x / side, y / side)
    });
    Arc::new(RenderImage::new([Frame::new(pixels)]))
}

/// Roughly how much ink a letter puts above the height of an x, up to that height, and below the
/// baseline, and how wide it is. GPUI does not give out the pixels of its letters.
fn ink(c: char) -> ([f32; 3], f32) {
    match c {
        _ if c.is_whitespace() => ([0.; 3], 1.),
        'i' | 'l' | 'j' | '|' | '!' | 'I' => ([0.35, 0.45, 0.], 0.5),
        'f' | 't' | 'r' => ([if c == 'r' { 0. } else { 0.3 }, 0.4, 0.], 0.65),
        'm' | 'w' => ([0., 0.5, 0.], 1.5),
        'g' | 'p' | 'q' | 'y' => ([0., 0.42, 0.3], 1.),
        'b' | 'd' | 'h' | 'k' => ([0.24, 0.42, 0.], 1.),
        '.' | ',' | ':' | ';' => ([0., 0.14, 0.], 0.5),
        '\'' | '"' | '^' | '*' => ([0.3, 0., 0.], 0.6),
        '-' | '=' | '~' | '+' | '<' | '>' => ([0., 0.24, 0.], 1.),
        '_' => ([0., 0., 0.25], 1.),
        _ if c.is_ascii_lowercase() => ([0., 0.42, 0.], 1.),
        'M' | 'W' | '@' | '%' => ([0.45, 0.45, 0.], 1.5),
        _ if c.is_ascii() => ([0.34, 0.34, 0.], 1.15),
        // Ideographs, emoji and accents fill their place.
        _ => (
            [0.4, 0.45, 0.1],
            if c.is_alphabetic() && c < '\u{2e80}' {
                1.
            } else {
                1.8
            },
        ),
    }
}

/// Where the ink of one word is, for blocks that stand in for it.
pub(super) struct Letters {
    line: Bounds<Pixels>,
    /// The left and right edge of each letter, and its ink.
    letters: Vec<(f32, f32, [f32; 3])>,
}

impl Letters {
    /// `line` is as wide as the word and as high as its line.
    pub fn new(text: &str, line: Bounds<Pixels>, mono: bool) -> Self {
        let inks: Vec<_> = text
            .chars()
            .map(|c| {
                let (ink, width) = ink(c);
                (ink, if mono { 1. } else { width })
            })
            .collect();
        let total: f32 = inks.iter().map(|(_, width)| width).sum();
        let unit = f32::from(line.size.width) / total.max(0.1);
        let mut x = f32::from(line.left());
        let letters = inks.into_iter().map(|(ink, width)| {
            let from = x;
            x += width * unit;
            (from, x, ink)
        });
        Self {
            line,
            letters: letters.collect(),
        }
    }

    /// The part of `block` that is ink, from 0 to 1.
    pub fn ink(&self, block: Bounds<Pixels>) -> f32 {
        let (left, right) = (f32::from(block.left()), f32::from(block.right()));
        let mut bands = [0.; 3];
        for (from, to, ink) in &self.letters {
            let across = (right.min(*to) - left.max(*from)).max(0.) / (right - left);
            for (band, ink) in bands.iter_mut().zip(ink) {
                *band += ink * across;
            }
        }
        // The top of tall letters, of an x, the baseline, and the bottom of a g.
        let height = f32::from(self.line.size.height);
        let edges = [0.27, 0.4, 0.725, 0.86].map(|e| f32::from(self.line.top()) + height * e);
        let (top, bottom) = (f32::from(block.top()), f32::from(block.bottom()));
        let down = edges.windows(2).zip(bands).map(|(band, ink)| {
            (bottom.min(band[1]) - top.max(band[0])).max(0.) / (bottom - top) * ink
        });
        down.sum()
    }
}

/// How sharp the blocks of a word are.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Focus {
    Coarse,
    Fine,
    /// What is left of the blocks over the real text, in sixteenths.
    Glow(u8),
}

/// Adds the blocks that stand in for `letters` within `area`, on the lattice that starts at `origin`.
pub(super) fn blocks(
    letters: &Letters,
    area: Bounds<Pixels>,
    origin: Point<Pixels>,
    focus: Focus,
    look: &Look,
    quads: &mut Vec<PaintQuad>,
) {
    let (cells, gain, color) = match focus {
        Focus::Coarse => (4., 2.4, look.warm()),
        Focus::Fine => (2., 2.2, look.cool()),
        Focus::Glow(left) => (2., 2.2, look.ink().opacity(f32::from(left) / 32.)),
    };
    let side = px(cells * look.cell());
    let index = |at: Pixels, from: Pixels| ((at - from) / side).floor() as i32;
    let end = |at: Pixels, from: Pixels| ((at - from) / side).ceil() as i32;
    for row in index(area.top(), origin.y)..end(area.bottom(), origin.y) {
        for column in index(area.left(), origin.x)..end(area.right(), origin.x) {
            let corner = origin + point(side * column as f32, side * row as f32);
            let block = Bounds::new(corner, size(side, side));
            let threshold = threshold(column.rem_euclid(4) as u32, row.rem_euclid(4) as u32);
            let ink = (letters.ink(block) * gain).min(1.);
            let shade = (ink * 4. + threshold).floor() / 4.;
            if shade > 0. {
                let color = color.opacity(shade.min(1.) * look.strength());
                quads.push(fill(block.intersect(&area), color));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Focus, Letters, Look, blocks};
    use crate::theme::{Grain, Theme};
    use gpui::{Bounds, point, px, size};

    fn look(grain: u8, scale: f32) -> Look {
        let theme = Theme {
            grain: Grain::new(grain),
            ..Theme::for_space(0)
        };
        Look {
            theme,
            scale,
            radius: 56.,
        }
    }

    #[test]
    fn cells_grow_with_the_grain_and_fill_whole_pixels() {
        let cells = [0, 50, 100].map(|grain| look(grain, 2.).cell());
        assert_eq!(cells, [1., 2., 3.]);
        for scale in [1., 1.25, 1.5, 2., 3.] {
            for grain in 0..=100 {
                let pixels = look(grain, scale).cell() * scale;
                assert!((pixels - pixels.round()).abs() < 0.001 && pixels >= 1.);
            }
        }
        let strengths = [0, 10, 25, 80].map(|grain| look(grain, 2.).strength());
        assert_eq!(strengths, [0., 0.4, 1., 1.]);
    }

    #[test]
    fn blocks_stay_within_their_word_and_show_its_shape() {
        let line = Bounds::new(point(px(100.), px(40.)), size(px(80.), px(24.)));
        let origin = point(px(96.), px(40.));
        let look = look(50, 2.);
        let shape = |text: &str, focus| {
            let mut quads = Vec::new();
            blocks(
                &Letters::new(text, line, false),
                line,
                origin,
                focus,
                &look,
                &mut quads,
            );
            quads
        };
        for focus in [Focus::Coarse, Focus::Fine] {
            let quads = shape("measures", focus);
            assert!(quads.len() > 8);
            assert!(
                quads
                    .iter()
                    .all(|quad| line.intersect(&quad.bounds) == quad.bounds)
            );
        }
        // Tall letters reach higher than short ones, and a g reaches lower.
        let top = |text| {
            shape(text, Focus::Fine)
                .iter()
                .map(|q| q.bounds.top())
                .min_by(|a, b| a.partial_cmp(b).unwrap())
        };
        assert!(top("dull") < top("sums"));
        assert!(shape("   ", Focus::Fine).is_empty());
        assert!(shape("", Focus::Coarse).is_empty());
    }
}
