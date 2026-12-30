//! Scroll motion. Silk lets rows trail the scroll on springs, and Weave threads the visible rows
//! into a small map of the conversation in the gutter.

use gpui::{
    Bounds, Hsla, PathBuilder, Pixels, Window, fill, linear_color_stop, linear_gradient, point, px,
    rgb, size,
};
use std::cell::OnceCell;

/// The closest two rows may come while they move, unless the layout already has them closer.
const MIN_GAP: f32 = 3.;
/// The scroll speed, in pixels per millisecond, that pulls a row back as far as it goes.
const TOP_SPEED: f32 = 2.8;
/// How far fast scrolling pulls a row back.
const PULL: f32 = 58.;
/// The furthest a row gets from its place, with the overshoot of its spring.
pub(crate) const REACH: f32 = 64.;
/// Space above and below the map.
pub(crate) const MAP_INSET: f32 = 16.;

/// How much longer the lines of the part on screen are than the same lines elsewhere.
const GROWTH: f32 = 5.;

/// One row of the conversation in the map, in pixels from the top of the conversation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Band {
    pub top: f32,
    pub height: f32,
    /// Space between the row and the one above it.
    pub gap: f32,
    /// `0xRRGGBB`.
    pub color: u32,
    /// Length of the row's lines in the map, from 0 to 1. Rows at 1 stay brighter out of view,
    /// which suits prompts.
    pub density: f32,
}

impl Band {
    pub fn bottom(&self) -> f32 {
        self.top + self.height
    }
}

/// A line of the map, in pixels from the top of the gutter.
#[derive(Clone, Copy, Debug)]
struct Line {
    band: usize,
    y: f32,
    thickness: f32,
}

/// The lines of the map on a track of `track` pixels. They stay where they are as the conversation
/// scrolls.
fn lines(bands: &[Band], track: f32) -> Vec<Line> {
    crate::work::drew(crate::work::Part::MapLines);
    let total = bands.last().map_or(0., Band::bottom);
    let mut lines = Vec::new();
    // In a long conversation the lines would pile up into a solid bar. Prompts are the landmarks,
    // so other rows can't crowd them out.
    let (mut clear, mut prompts_clear) = (0., 0.);
    for (index, band) in bands.iter().enumerate() {
        let clear = if band.density >= 1. {
            &mut prompts_clear
        } else {
            &mut clear
        };
        let span = track * band.height / total;
        let top = MAP_INSET + track * band.top / total;
        if top + span < *clear {
            continue;
        }
        let count = (span / 3.25).floor().max(1.);
        for line in 0..count as usize {
            let y = top + line as f32 * span / count;
            if y < *clear {
                continue;
            }
            *clear = y + 2.;
            lines.push(Line {
                band: index,
                y,
                thickness: (span * 0.45).clamp(1., 1.8),
            });
        }
    }
    lines
}

/// The part of the map that is on screen. Its lines light up, which makes them the scroll bar.
#[derive(Clone, Copy, Debug)]
struct Lens {
    top: f32,
    bottom: f32,
}

impl Lens {
    /// How far beyond the lens a line fades out. A line is about this far from the next, so they
    /// light up one after the other.
    const FADE: f32 = 4.;
    /// Keeps a few lines lit in a conversation of any length.
    const LEAST: f32 = 12.;

    /// The lens for `height` pixels of a conversation of `total`, scrolled down by `offset`.
    fn new(offset: f32, height: f32, total: f32, track: f32) -> Self {
        let exact = track * height / total;
        let size = exact.max(Self::LEAST).min(track);
        let top = track * offset / total - (size - exact) / 2.;
        let top = MAP_INSET + top.clamp(0., track - size);
        Self {
            top,
            bottom: top + size,
        }
    }

    /// How brightly the line at `y` is lit, from 0 to 1.
    fn light(&self, y: f32) -> f32 {
        let beyond = (self.top - y).max(y - self.bottom).max(0.);
        1. - smooth(beyond / Self::FADE)
    }
}

/// Where a row on screen rests, in pixels from the top of the viewport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Row {
    pub top: f32,
    pub bottom: f32,
}

#[derive(Clone, Copy, Default)]
struct Spring {
    lag: f32,
    speed: f32,
    /// The lag after neighbouring rows have made room for each other.
    shift: f32,
}

/// The motion of the rows on screen, which follow each other from `first`.
#[derive(Default)]
pub(crate) struct Flow {
    /// Only the bands and the height of the track determine the map's lines.
    map: OnceCell<Vec<Line>>,
    first: usize,
    springs: Vec<Spring>,
    /// Smoothed scroll speed in pixels per millisecond.
    velocity: f32,
}

impl Flow {
    pub fn invalidate_map(&mut self) {
        self.map.take();
    }

    /// Puts every row in its place.
    pub fn rest(&mut self) {
        self.springs.clear();
        self.velocity = 0.;
    }

    /// Advances the motion by one frame in which the conversation scrolled down by `travel`, and
    /// returns whether it needs another. `rows` are the rows on screen, from index `first`.
    pub fn step(
        &mut self,
        first: usize,
        rows: &[Row],
        travel: f32,
        height: f32,
        focus_y: f32,
        dt_ms: f32,
    ) -> bool {
        if dt_ms <= 0. || height <= 0. || rows.is_empty() {
            self.rest();
            return false;
        }
        self.track(first, rows.len());

        let dt = dt_ms.clamp(1., 50.);
        let speed = travel / dt;
        let response = if travel == 0. { 94. } else { 52. };
        self.velocity += (speed - self.velocity) * (1. - (-dt / response).exp());
        if self.velocity.abs() < 0.004 {
            self.velocity = 0.;
        }

        let reach = (height * 0.09).min(PULL);
        let pull = (speed / TOP_SPEED).clamp(-1., 1.) * reach;
        let mut moving = self.velocity != 0.;
        let mut nearest = (f32::INFINITY, 0);
        for (index, (row, spring)) in rows.iter().zip(&mut self.springs).enumerate() {
            // Rows near the pointer follow closely. The rest catch up.
            let distance = ((row.top + row.bottom) / 2. - focus_y).abs();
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
        let room = |index: usize| (rows[index + 1].top - rows[index].bottom - MIN_GAP).max(0.);
        for index in nearest.1 + 1..rows.len() {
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

    /// Keeps the springs of rows that stay on screen. A row that enters moves like its neighbour.
    pub fn track(&mut self, first: usize, len: usize) {
        if first == self.first && len == self.springs.len() {
            return;
        }
        let old = self.first..self.first + self.springs.len();
        let overlaps = !old.is_empty() && first < old.end && old.start < first + len;
        let springs = (first..first + len)
            .map(|index| match overlaps {
                true => self.springs[index.clamp(old.start, old.end - 1) - old.start],
                false => Spring::default(),
            })
            .collect();
        self.springs = springs;
        self.first = first;
    }

    /// How far from its place to paint the row at `index`.
    pub fn shift(&self, index: usize) -> f32 {
        let spring = index.checked_sub(self.first);
        spring
            .and_then(|i| self.springs.get(i))
            .map_or(0., |spring| spring.shift)
    }

    /// Paints the map of `bands` with the part on screen lit, and the strands that tie the visible
    /// rows to it while scrolling fast or `hovered`. `rail` is the gutter, as tall as the viewport.
    /// `rows` are the rows on screen, from index `first`.
    pub fn paint(
        &self,
        bands: &[Band],
        (first, rows): (usize, &[Row]),
        rail: Bounds<Pixels>,
        hovered: bool,
        window: &mut Window,
    ) {
        let width = f32::from(rail.size.width);
        let height = f32::from(rail.size.height);
        let track = height - 2. * MAP_INSET;
        let (Some(last), Some(top)) = (bands.last(), rows.first()) else {
            return;
        };
        let offset = bands[first].top - top.top;
        let total = last.bottom();
        // A conversation that fits on screen needs no map.
        if track <= 0. || total <= height {
            return;
        }
        let map_y = |y: f32| MAP_INSET + track * y / total;
        let rect = |x: f32, y: f32, w: f32, h: f32| {
            Bounds::new(rail.origin + point(px(x), px(y)), size(px(w), px(h)))
        };

        let (margin, spread) = if width < 80. { (7., 10.) } else { (12., 18.) };
        let edge = width - margin;
        let tail = edge - spread - GROWTH - 1.;
        let pace = self.velocity.abs() * 1000. / height.clamp(360., 920.);
        let energy = smooth((pace - 0.32) / 1.35);
        let open = if hovered { energy.max(0.94) } else { energy };

        let lens = Lens::new(offset, height, total, track);
        let glow = if hovered { 1. } else { energy };
        let line_x =
            |band: &Band, light: f32| edge - spread * (0.28 + 0.72 * band.density) - GROWTH * light;
        for line in self.map.get_or_init(|| lines(bands, track)) {
            let band = &bands[line.band];
            let light = lens.light(line.y);
            let dim = if band.density >= 1. { 0.5 } else { 0.22 };
            let opacity = dim + (0.88 + 0.12 * glow - dim) * light;
            let x = line_x(band, light);
            window.paint_quad(fill(
                rect(x, line.y, edge - x, line.thickness),
                Hsla::from(rgb(band.color)).opacity(opacity),
            ));
        }

        if open > 0. {
            for (index, row) in rows.iter().enumerate() {
                let index = first + index;
                let Some(band) = bands.get(index) else { break };
                let shift = self.shift(index);
                let (top, bottom) = (row.top + shift, row.bottom + shift);
                if bottom <= 0. || top >= height {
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
                let line_x = line_x(band, 1.);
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
                    strands.line_to(at(line_x + 0.5, end + half));
                    strands.line_to(at(line_x + 0.5, end - half));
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
                let color = Hsla::from(rgb(band.color));
                let alpha = open * if tail < 60. { 0.38 } else { 0.49 };
                let fade = linear_gradient(
                    90.,
                    linear_color_stop(color.opacity(0.), 0.),
                    linear_color_stop(color.opacity(alpha), 0.65),
                );
                window.paint_path(strands, fade);
            }
        }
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
    use super::{Band, Flow, Lens, MAP_INSET, REACH, Row, lines};

    const HEIGHT: f32 = 800.;
    const FOCUS: f32 = 360.;
    const FRAME: f32 = 16.;

    /// A conversation that repeats `rows` of height and following gap, and the part of it on screen.
    struct Page {
        rows: Vec<Row>,
        offset: f32,
        flow: Flow,
    }

    impl Page {
        fn new(rows: &[(f32, f32)], offset: f32) -> Self {
            let mut top = 0.;
            let rows = (0..120)
                .map(|index| {
                    let (height, gap) = rows[index % rows.len()];
                    let row = Row {
                        top,
                        bottom: top + height,
                    };
                    top += height + gap;
                    row
                })
                .collect();
            Self {
                rows,
                offset,
                flow: Flow::default(),
            }
        }

        fn visible(&self) -> (usize, Vec<Row>) {
            let on_screen = |row: &&Row| {
                row.bottom > self.offset - REACH && row.top < self.offset + HEIGHT + REACH
            };
            let first = self.rows.iter().position(|row| on_screen(&row)).unwrap();
            let rows = self.rows[first..].iter().take_while(on_screen);
            let place = |row: &Row| Row {
                top: row.top - self.offset,
                bottom: row.bottom - self.offset,
            };
            (first, rows.map(place).collect())
        }

        fn scroll(&mut self, travel: f32, dt: f32) -> bool {
            self.offset += travel;
            let (first, rows) = self.visible();
            self.flow.step(first, &rows, travel, HEIGHT, FOCUS, dt)
        }

        fn shifts(&self) -> Vec<f32> {
            let (first, rows) = self.visible();
            (first..first + rows.len())
                .map(|i| self.flow.shift(i))
                .collect()
        }
    }

    #[test]
    fn rows_come_to_rest_where_they_belong() {
        let mut page = Page::new(&[(48., 26.), (210., 0.), (24., 2.)], 2000.);
        for _ in 0..20 {
            assert!(page.scroll(40., FRAME));
        }
        assert!(page.shifts().iter().any(|shift| *shift > 20.));

        let frames = (0..120).take_while(|_| page.scroll(0., FRAME)).count();
        assert!(frames < 60, "still moving after {frames} frames");
        assert!(page.shifts().iter().all(|shift| *shift == 0.));
    }

    #[test]
    fn rows_never_overlap_or_leave_the_overscan() {
        for rows in [
            [(48., 26.), (210., 14.), (24., 9.)],
            [(22., 0.), (22., 0.), (60., 20.)],
            [(30., 2.), (1400., 26.), (72., 38.)],
        ] {
            let mut page = Page::new(&rows, 3000.);
            // Flicks that reverse, stop dead and drop frames.
            for frame in 0..400 {
                let travel = [60., -90., 0., 25.][frame / 12 % 4];
                page.scroll(travel, if frame % 17 == 0 { 50. } else { FRAME });
                let (first, rows) = page.visible();
                for (index, pair) in rows.windows(2).enumerate() {
                    let above = pair[0].bottom + page.flow.shift(first + index);
                    let below = pair[1].top + page.flow.shift(first + index + 1);
                    assert!(
                        below - above > -0.01,
                        "rows {index} and {} overlap",
                        index + 1
                    );
                }
                // The list draws this much more than fits, so no gap can open at its ends.
                assert!(page.shifts().iter().all(|shift| shift.abs() <= REACH));
            }
        }
    }

    #[test]
    fn rows_that_enter_or_leave_do_not_jolt_the_others() {
        for travel in [45., -45.] {
            let rows = [(48., 26.), (1400., 26.), (72., 14.), (900., 38.)];
            let mut page = Page::new(&rows, 24_000.);
            for frame in 0..150 {
                let before = |index| page.flow.shift(index);
                let (first, rows) = page.visible();
                let old: Vec<_> = (first..first + rows.len())
                    .map(|i| (i, before(i)))
                    .collect();
                page.scroll(travel, FRAME);
                let (now, rows) = page.visible();
                for (index, shift) in old {
                    if (now..now + rows.len()).contains(&index) {
                        let jolt = (page.flow.shift(index) - shift).abs();
                        assert!(jolt < 15., "row {index} moved {jolt} in frame {frame}");
                    }
                }
            }
        }
    }

    #[test]
    fn rows_near_the_focus_follow_closest() {
        let mut page = Page::new(&[(30., 20.)], 1000.);
        for _ in 1..=10 {
            page.scroll(10., FRAME);
        }
        let row_at = |y: f32| ((1100. + y) / 50.) as usize;
        let near = page.flow.shift(row_at(FOCUS));
        assert!(near * 3. < page.flow.shift(row_at(20.)));
        assert!(near * 3. < page.flow.shift(row_at(780.)));
    }

    #[test]
    fn a_jump_starts_at_rest() {
        let mut page = Page::new(&[(48., 26.)], 1000.);
        assert_eq!(page.flow.shift(3), 0.);
        page.scroll(40., FRAME);
        assert!(page.shifts().iter().any(|shift| *shift != 0.));
        page.flow.rest();
        page.offset = 5000.;
        assert!(!page.scroll(0., FRAME));
        assert!(page.shifts().iter().all(|shift| *shift == 0.));
    }

    const TRACK: f32 = HEIGHT - 2. * MAP_INSET;

    /// A conversation of `turns`, each a prompt and a reply taller than the window.
    fn conversation(turns: usize) -> Vec<Band> {
        let mut top = 0.;
        let mut band = |height, density| {
            let band = Band {
                top,
                height,
                gap: 0.,
                color: 0,
                density,
            };
            top += height;
            band
        };
        (0..turns)
            .flat_map(|_| [band(60., 1.), band(1700., 0.9)])
            .collect()
    }

    /// The lit lines at `offset`, as places in the conversation.
    fn lit(bands: &[Band], offset: f32) -> Vec<f32> {
        let total = bands.last().unwrap().bottom();
        let lens = Lens::new(offset, HEIGHT, total, TRACK);
        let lines = lines(bands, TRACK).into_iter();
        lines
            .filter(|line| lens.light(line.y) == 1.)
            .map(|line| (line.y - MAP_INSET) / TRACK * total)
            .collect()
    }

    #[test]
    fn only_the_lines_of_the_part_on_screen_light_up() {
        let bands = conversation(4);
        let total = bands.last().unwrap().bottom();
        let line = total / TRACK * 4.;
        for step in 0..=20 {
            let offset = (total - HEIGHT) * step as f32 / 20.;
            let lit = lit(&bands, offset);
            // The reply on screen is much taller than the window. Its other lines stay dim.
            let (first, last) = (lit[0], *lit.last().unwrap());
            assert!(
                (-0.5..=line).contains(&(first - offset)),
                "{first} {offset}"
            );
            let left = offset + HEIGHT - last;
            assert!((-0.5..=line).contains(&left), "{left} left at {offset}");
        }
    }

    #[test]
    fn a_long_conversation_still_lights_some_lines() {
        let bands = conversation(600);
        let limit = bands.last().unwrap().bottom() - HEIGHT;
        for step in 0..=50 {
            let lit = lit(&bands, limit * step as f32 / 50.);
            assert!(lit.len() >= 3, "{} lines at step {step}", lit.len());
        }
    }

    #[test]
    fn lines_light_up_one_after_the_other() {
        let bands = conversation(4);
        let total = bands.last().unwrap().bottom();
        let lines = lines(&bands, TRACK);
        let lights = |offset| {
            let lens = Lens::new(offset, HEIGHT, total, TRACK);
            lines.iter().map(move |line| lens.light(line.y))
        };
        // Two pixels of scrolling never switch a line on or off at once.
        for step in 0..1000 {
            let offset = 2. * step as f32;
            for (before, after) in lights(offset).zip(lights(offset + 2.)) {
                assert!((before - after).abs() < 0.2, "{before} to {after}");
            }
        }
    }
}
