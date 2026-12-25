//! The project globe as an icon, for thinking: a few linked points that turn
//! while the agent is at it. The real globe has too many files for this size.

use gpui::{prelude::*, *};
use std::sync::LazyLock;

const SIZE: f32 = 16.;
const RADIUS: f32 = 6.7;
const POINTS: usize = 18;
/// How far the globe leans towards the reader, so that its turning shows.
const LEAN: f32 = 0.42;
/// Radians in a second.
const SPEED: f32 = 1.5;

type Place = [f32; 3];

/// Points spread evenly over a ball, and the pairs of them that are linked.
static BALL: LazyLock<([Place; POINTS], Vec<[usize; 2]>)> = LazyLock::new(|| {
    let golden = std::f32::consts::PI * (3. - 5_f32.sqrt());
    let points: [Place; POINTS] = std::array::from_fn(|i| {
        let y = 1. - 2. * (i as f32 + 0.5) / POINTS as f32;
        let (sin, cos) = (golden * i as f32).sin_cos();
        let ring = (1. - y * y).sqrt();
        [ring * cos, y, ring * sin]
    });
    let apart = |a: Place, b: Place| -> f32 { (0..3).map(|i| (a[i] - b[i]).powi(2)).sum() };
    let mut links = Vec::new();
    for i in 0..POINTS {
        let mut near: Vec<_> = (0..POINTS).filter(|&j| j != i).collect();
        near.sort_by(|&a, &b| apart(points[i], points[a]).total_cmp(&apart(points[i], points[b])));
        for &j in &near[..4] {
            let link = [i.min(j), i.max(j)];
            if !links.contains(&link) {
                links.push(link);
            }
        }
    }
    (points, links)
});

/// How far the globe has turned after `seconds`.
pub(super) fn turned(seconds: f32) -> f32 {
    (seconds * SPEED) % std::f32::consts::TAU
}

pub(super) fn icon(turn: f32, color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| paint(bounds, turn, color, window),
    )
    .size(crate::ui::pt(SIZE))
    .flex_shrink_0()
}

fn paint(bounds: Bounds<Pixels>, turn: f32, color: Hsla, window: &mut Window) {
    let center = bounds.center();
    let scale = f32::from(bounds.size.width) / SIZE;
    let (points, links) = &*BALL;
    let (sin, cos) = turn.sin_cos();
    let (lean_sin, lean_cos) = LEAN.sin_cos();
    // Where each point is on screen, and how near it is, from -1 to 1.
    let seen = points.map(|[x, y, z]| {
        let (x, z) = (x * cos + z * sin, z * cos - x * sin);
        let (y, z) = (y * lean_cos - z * lean_sin, z * lean_cos + y * lean_sin);
        (
            center + point(px(x * RADIUS * scale), px(y * RADIUS * scale)),
            z,
        )
    });
    // What is behind is drawn first and faintly, which makes it a ball.
    for front in [false, true] {
        let mut path = PathBuilder::stroke(px(0.7 * scale));
        for &[a, b] in links {
            let ((from, near), (to, other)) = (seen[a], seen[b]);
            if (near + other > 0.) == front {
                path.move_to(from);
                path.line_to(to);
            }
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, color.opacity(if front { 0.42 } else { 0.14 }));
        }
        for (at, near) in seen.into_iter().filter(|(_, near)| (*near > 0.) == front) {
            let radius = (0.65 + 0.4 * (near + 1.) / 2.) * scale;
            let dot = Bounds::centered_at(at, size(px(2. * radius), px(2. * radius)));
            let strength = if front { 1. } else { 0.3 };
            window.paint_quad(fill(dot, color.opacity(strength)).corner_radii(px(radius)));
        }
    }
}
