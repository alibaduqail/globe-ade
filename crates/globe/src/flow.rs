//! Scroll motion. Silk lets rows trail the scroll on springs, and Weave threads the visible rows
//! into a small map of the document in the gutter.

use gpui::{
    Bounds, Hsla, PathBuilder, Pixels, Window, fill, linear_color_stop, linear_gradient, point, px,
    rgb, rgba, size,
};

/// The closest two rows may come while they move, unless the layout already has them closer.
const MIN_GAP: f32 = 3.;
/// The scroll speed, in pixels per millisecond, that pulls a row back as far as it goes.
const TOP_SPEED: f32 = 2.8;
/// Space above and below the map.
pub(crate) const MAP_INSET: f32 = 16.;
/// One row of the document. Positions are document pixels and leave out the gaps between rows.
#[derive(Clone, Copy)]
pub struct Band {
    pub top: f32,
    pub height: f32,
    /// `0xRRGGBB`.
    pub color: u32,
    /// Length of the row's ticks in the map, from 0 to 1. Rows at 1 stay bright out of view, which
    /// suits prompts.
    pub density: f32,
}

impl Band {
    fn bottom(&self) -> f32 {
        self.top + self.height
    }
}

#[derive(Clone, Copy, Default)]
struct Spring {
    lag: f32,
    speed: f32,
    /// The lag after neighbouring rows have made room for each other.
    shift: f32,
}

#[derive(Default)]
pub struct Flow {
    springs: Vec<Spring>,
    offset: f32,
    height: f32,
    /// Smoothed scroll speed in pixels per millisecond.
    velocity: f32,
}

impl Flow {
    /// Advances the motion to `offset` and returns whether it needs another frame.
    ///
    /// Motion starts over, at rest, when `dt_ms` is not positive or when the viewport height or the
    /// number of rows has changed.
    pub fn step(
        &mut self,
        bands: &[Band],
        offset: f32,
        height: f32,
        focus_y: f32,
        dt_ms: f32,
    ) -> bool {
        let delta = offset - self.offset;
        self.offset = offset;
        if dt_ms <= 0. || height <= 0. || height != self.height || bands.len() != self.springs.len()
        {
            self.springs.clear();
            self.springs.resize(bands.len(), Spring::default());
            self.height = height;
            self.velocity = 0.;
            return false;
        }

        let dt = dt_ms.clamp(1., 50.);
        let speed = delta / dt;
        let response = if delta == 0. { 94. } else { 52. };
        self.velocity += (speed - self.velocity) * (1. - (-dt / response).exp());
        if self.velocity.abs() < 0.004 {
            self.velocity = 0.;
        }

        let reach = (height * 0.09).min(58.);
        let pull = (speed / TOP_SPEED).clamp(-1., 1.) * reach;
        let mut moving = self.velocity != 0.;
        let mut nearest = (f32::INFINITY, 0);
        for (index, (band, spring)) in bands.iter().zip(&mut self.springs).enumerate() {
            let top = band.top - offset;
            let bottom = band.bottom() - offset;
            if top > height + reach || bottom < -reach {
                *spring = Spring::default();
                continue;
            }
            // Rows near the pointer follow closely. The rest catch up.
            let distance = ((top + bottom) / 2. - focus_y).abs();
            if distance < nearest.0 {
                nearest = (distance, index);
            }
            let looseness = smooth(distance / (height * 0.58));
            spring.advance(pull * (0.06 + 0.94 * looseness), 36. - 13. * looseness, dt);
            spring.shift = snap(spring.lag);
            moving |= spring.lag != 0. || spring.speed != 0.;
        }

        // Rows make room outward from the one being read. Working down from the top instead would let
        // a row that leaves the viewport drop its push on the rows below it all at once.
        let room = |index: usize| {
            let gap = bands[index + 1].top - bands[index].bottom();
            (gap - MIN_GAP).max(0.)
        };
        for index in nearest.1 + 1..bands.len() {
            let least = self.springs[index - 1].shift - room(index - 1);
            let shift = &mut self.springs[index].shift;
            *shift = snap(shift.max(least));
        }
        for index in (0..nearest.1).rev() {
            let most = self.springs[index + 1].shift + room(index);
            let shift = &mut self.springs[index].shift;
            *shift = snap(shift.min(most));
        }
        moving
    }

    /// How far from its place to paint the row at `index`.
    pub fn shift(&self, index: usize) -> f32 {
        self.springs.get(index).map_or(0., |spring| spring.shift)
    }

    /// Paints the map, and the strands that tie the visible rows to it while scrolling fast or
    /// `hovered`. `rail` is the gutter, as tall as the viewport.
    pub fn paint(
        &self,
        bands: &[Band],
        rail: Bounds<Pixels>,
        offset: f32,
        total: f32,
        hovered: bool,
        window: &mut Window,
    ) {
        let width = f32::from(rail.size.width);
        let height = f32::from(rail.size.height);
        let track = height - 2. * MAP_INSET;
        if track <= 0. {
            return;
        }
        let total = total.max(height);
        let map_y = |y: f32| MAP_INSET + track * y / total;
        let rect = |x: f32, y: f32, w: f32, h: f32| {
            Bounds::new(rail.origin + point(px(x), px(y)), size(px(w), px(h)))
        };

        let (margin, spread) = if width < 80. { (7., 10.) } else { (12., 18.) };
        let edge = width - margin;
        let tail = edge - spread - 6.;
        let pace = self.velocity.abs() * 1000. / height.clamp(360., 920.);
        let energy = smooth((pace - 0.32) / 1.35);
        let open = if hovered { energy.max(0.94) } else { energy };

        let head = map_y(offset);
        let thumb = track * height / total;
        window.paint_quad(
            fill(
                rect(tail - 4., head - 3., spread + 9., thumb + 6.),
                rgba(0xc4b3ff0e),
            )
            .corner_radii(px(5.)),
        );

        let mut clear = 0.;
        for (index, band) in bands.iter().enumerate() {
            let top = band.top - offset + self.shift(index);
            let bottom = top + band.height;
            let visible = bottom > 0. && top < height;
            let color = Hsla::from(rgb(band.color));
            let length = spread * (0.28 + 0.72 * band.density);
            let tick_x = edge - 5. - length;

            let span = track * band.height / total;
            let ticks = (span / 3.25).floor().max(1.);
            let opacity = match (visible, band.density >= 1.) {
                (true, _) => 0.87,
                (false, true) => 0.58,
                (false, false) => 0.24,
            };
            for tick in 0..ticks as usize {
                let y = map_y(band.top) + tick as f32 * span / ticks;
                // In a long document the ticks would pile up into a solid bar.
                if !visible && y < clear {
                    continue;
                }
                clear = y + 2.;
                let thickness = (span * 0.45).clamp(1., 1.8);
                window.paint_quad(fill(
                    rect(tick_x, y, length, thickness),
                    color.opacity(opacity),
                ));
            }
            if !visible || open <= 0. {
                continue;
            }

            // Strands leave from the moving row and arrive at its fixed place in the map.
            let spacing = match tail {
                ..40. => 15.,
                ..70. => 10.,
                _ => 7.,
            };
            let lead = 0.08 * (self.velocity * 0.55).tanh();
            let at = |x: f32, y: f32| rail.origin + point(px(x), px(y));
            let mut strands = PathBuilder::fill();
            let hidden = (-top / spacing - 0.5).ceil().max(0.);
            let mut y = top + (hidden + 0.5) * spacing;
            while y < bottom.min(height) {
                let end = map_y(band.top + y - top);
                let bow = tail * (0.65 - 0.2 * y / height + lead);
                // Fill narrow contours directly. Stroking each long curve and
                // clipping it repeatedly for the fade is costly during a flick.
                let half = 0.44;
                let side = 0.58 * (end - y).signum();
                strands.move_to(at(0., y + half));
                strands.cubic_bezier_to(
                    at(tail, end + half),
                    at(bow - side, y + half),
                    at(bow - side, end + half),
                );
                strands.line_to(at(tick_x + 0.5, end + half));
                strands.line_to(at(tick_x + 0.5, end - half));
                strands.line_to(at(tail, end - half));
                strands.cubic_bezier_to(
                    at(0., y - half),
                    at(bow + side, end - half),
                    at(bow + side, y - half),
                );
                strands.close();
                y += spacing;
            }
            let Ok(strands) = strands.build() else {
                continue;
            };
            let alpha = open * if tail < 60. { 0.38 } else { 0.49 };
            let fade = linear_gradient(
                90.,
                linear_color_stop(color.opacity(0.), 0.),
                linear_color_stop(color.opacity(alpha), 0.65),
            );
            window.paint_path(strands, fade);
        }

        let glow = if hovered { 1. } else { energy };
        window.paint_quad(
            fill(
                rect(edge, head, 3., thumb),
                Hsla::from(rgb(0xddd2ff)).opacity(0.62 + 0.38 * glow),
            )
            .corner_radii(px(1.5)),
        );
    }
}

impl Spring {
    fn advance(&mut self, target: f32, frequency: f32, dt_ms: f32) {
        // Short steps keep the spring stable after a missed frame.
        let steps = (dt_ms / 6.).ceil();
        let dt = dt_ms / 1000. / steps;
        for _ in 0..steps as usize {
            let force = (target - self.lag) * frequency * frequency;
            self.speed += (force - 1.34 * frequency * self.speed) * dt;
            self.lag += self.speed * dt;
        }
        if self.lag.abs() < 0.08 && self.speed.abs() < 2. {
            self.lag = 0.;
            self.speed = 0.;
        }
    }
}

/// Half pixels land on whole device pixels of a Retina display.
fn snap(shift: f32) -> f32 {
    (shift * 2.).round() / 2.
}

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

#[cfg(test)]
mod tests {
    use super::{Band, Flow};

    const HEIGHT: f32 = 800.;
    const FOCUS: f32 = 360.;
    const FRAME: f32 = 16.;

    /// Repeats `rows` of height and following gap.
    fn layout(rows: &[(f32, f32)]) -> Vec<Band> {
        let mut top = 0.;
        (0..120)
            .map(|index| {
                let (height, gap) = rows[index % rows.len()];
                let band = Band {
                    top,
                    height,
                    color: 0,
                    density: 0.,
                };
                top += height + gap;
                band
            })
            .collect()
    }

    fn at_rest(bands: &[Band], offset: f32) -> Flow {
        let mut flow = Flow::default();
        assert!(!flow.step(bands, offset, HEIGHT, FOCUS, 0.));
        flow
    }

    fn shifts(flow: &Flow, bands: &[Band]) -> Vec<f32> {
        (0..bands.len()).map(|index| flow.shift(index)).collect()
    }

    #[test]
    fn rows_come_to_rest_where_they_belong() {
        let bands = layout(&[(48., 26.), (210., 0.), (24., 2.)]);
        let mut flow = at_rest(&bands, 2000.);
        let mut offset = 2000.;
        for _ in 0..20 {
            offset += 40.;
            assert!(flow.step(&bands, offset, HEIGHT, FOCUS, FRAME));
        }
        assert!(shifts(&flow, &bands).iter().any(|shift| *shift > 20.));

        let frames = (0..120)
            .take_while(|_| flow.step(&bands, offset, HEIGHT, FOCUS, FRAME))
            .count();
        assert!(frames < 60, "still moving after {frames} frames");
        assert!(shifts(&flow, &bands).iter().all(|shift| *shift == 0.));
    }

    #[test]
    fn rows_never_overlap() {
        for rows in [
            [(48., 26.), (210., 14.), (24., 9.)],
            [(22., 0.), (22., 0.), (60., 20.)],
            [(30., 2.), (1400., 26.), (72., 38.)],
        ] {
            let bands = layout(&rows);
            let mut offset = 3000.;
            let mut flow = at_rest(&bands, offset);
            // Flicks that reverse, stop dead and drop frames.
            for frame in 0..400 {
                offset += [60., -90., 0., 25.][frame / 12 % 4];
                let dt = if frame % 17 == 0 { 50. } else { FRAME };
                flow.step(&bands, offset, HEIGHT, FOCUS, dt);
                for (index, pair) in bands.windows(2).enumerate() {
                    let above = pair[0].bottom() + flow.shift(index);
                    let below = pair[1].top + flow.shift(index + 1);
                    assert!(
                        below - above > -0.01,
                        "rows {index} and {} overlap",
                        index + 1
                    );
                }
            }
        }
    }

    #[test]
    fn a_row_leaving_the_viewport_does_not_jolt_the_next() {
        let bands = layout(&[(48., 26.), (1400., 26.), (72., 14.), (900., 38.)]);
        let mut offset = 500.;
        let mut flow = at_rest(&bands, offset);
        for frame in 0..150 {
            let before = shifts(&flow, &bands);
            offset += 45.;
            flow.step(&bands, offset, HEIGHT, FOCUS, FRAME);
            for (index, band) in bands.iter().enumerate() {
                let shift = flow.shift(index);
                let top = band.top - offset + shift;
                if top < HEIGHT && top + band.height > 0. {
                    let jolt = (shift - before[index]).abs();
                    assert!(jolt < 15., "row {index} moved {jolt} in frame {frame}");
                }
            }
        }
    }

    #[test]
    fn rows_near_the_focus_follow_closest() {
        let bands = layout(&[(30., 20.)]);
        let mut flow = at_rest(&bands, 1000.);
        for frame in 1..=10 {
            flow.step(&bands, 1000. + 10. * frame as f32, HEIGHT, FOCUS, FRAME);
        }
        let row_at = |y: f32| ((1100. + y) / 50.) as usize;
        let near = flow.shift(row_at(FOCUS));
        assert!(near * 3. < flow.shift(row_at(20.)));
        assert!(near * 3. < flow.shift(row_at(780.)));
    }

    #[test]
    fn a_new_layout_starts_at_rest() {
        let bands = layout(&[(48., 26.)]);
        assert_eq!(Flow::default().shift(3), 0.);
        for (count, height, dt) in [(120, HEIGHT, 0.), (119, HEIGHT, FRAME), (120, 600., FRAME)] {
            let mut flow = at_rest(&bands, 1000.);
            assert!(flow.step(&bands, 1040., HEIGHT, FOCUS, FRAME));
            assert!(shifts(&flow, &bands).iter().any(|shift| *shift != 0.));

            let bands = &bands[..count];
            assert!(!flow.step(bands, 3000., height, FOCUS, dt));
            assert!(shifts(&flow, bands).iter().all(|shift| *shift == 0.));
            // The jump itself left no speed behind.
            assert!(!flow.step(bands, 3000., height, FOCUS, FRAME));
        }
    }
}
