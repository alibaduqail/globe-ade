//! A small copy of the project globe. It has a camera of its own, and whoever draws it says where
//! each file goes, so files can leave the globe.
use super::{
    Atlas, DRAWN_LINKS, Graph, Orbit, Position, bowed, dot, graticule, paint_dots, paint_lines,
    ribbon, toward, visible_edges,
};
use crate::theme::Theme;
use euclid::default::{Rotation3D, Vector3D};
use gpui::{
    BorderStyle, Bounds, Hsla, PathBuilder, Pixels, Point, SharedString, Window, outline, point,
    px, rgb, size, white,
};
use std::{path::Path, sync::Arc};

/// How far the rim reaches, as a part of the radius.
pub(crate) const RIM: f32 = 0.95;

#[derive(Clone)]
pub(crate) struct Small {
    atlas: Arc<Atlas>,
}

/// Yaw and pitch, in radians.
pub(crate) type Camera = [f32; 2];

/// A globe on screen.
#[derive(Clone, Copy, Debug)]
pub(crate) struct View {
    pub center: Point<Pixels>,
    pub radius: f32,
    pub camera: Camera,
}

/// How one file or folder is drawn.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Spot {
    pub at: Point<Pixels>,
    /// From -1 at the back of the globe to 1 at the front.
    pub depth: f32,
    pub scale: f32,
    pub opacity: f32,
    /// How brightly an opened file shines, from 0 to 1.
    pub lit: f32,
}

impl Graph {
    pub(crate) fn small(&self) -> Small {
        Small {
            atlas: self.atlas.clone(),
        }
    }
}

impl View {
    fn orientation(&self) -> Rotation3D<f32> {
        let [yaw, pitch] = self.camera;
        Orbit::facing(yaw, pitch).orientation
    }

    fn project(&self, orientation: &Rotation3D<f32>, p: Position) -> (Point<Pixels>, f32) {
        let v = orientation.transform_vector3d(Vector3D::from(p));
        let scale = self.radius * (RIM + v.z * 0.07);
        (self.center + point(px(v.x * scale), px(v.y * scale)), v.z)
    }
}

impl Small {
    /// Whether both show the same files.
    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.atlas, &other.atlas)
    }

    /// The number of files and folders.
    pub fn len(&self) -> usize {
        self.atlas.points.len()
    }

    /// The file at a path relative to the project.
    pub fn find(&self, path: &Path) -> Option<usize> {
        self.atlas.data.files.iter().position(|file| file == path)
    }

    pub fn name(&self, i: usize) -> Option<SharedString> {
        self.atlas.name(i)
    }

    /// Whether `word`, as it stands in a reply, is the name of a file or the end of its path.
    pub fn is_named(&self, i: usize, word: &str) -> bool {
        let edge = |c: char| c.is_ascii_punctuation() && c != '_';
        let word = word.trim_matches(edge);
        // A name can come with a line number.
        let name = word.split(':').next().unwrap_or(word);
        !name.is_empty() && self.atlas.paths[i].ends_with(name)
    }

    /// The camera that looks at a file.
    pub fn facing(&self, i: usize) -> Camera {
        toward(self.atlas.points[i])
    }

    /// Every file and folder in its place on the globe.
    pub fn spots(&self, view: &View) -> Vec<Spot> {
        let orientation = view.orientation();
        let points = self.atlas.points.iter();
        points
            .map(|p| {
                let (at, depth) = view.project(&orientation, *p);
                Spot {
                    at,
                    depth,
                    scale: 1.,
                    opacity: 1.,
                    lit: 0.,
                }
            })
            .collect()
    }

    /// Draws the files at their `spots`. `shell` is the opacity of the rim and the grid, and
    /// `links` that of the lines between files.
    pub fn paint(
        &self,
        view: &View,
        spots: &[Spot],
        theme: Theme,
        [shell, links]: [f32; 2],
        window: &mut Window,
    ) {
        let world = &self.atlas;
        let warm = Hsla::from(rgb(theme.top.colors().1));
        let cool = Hsla::from(rgb(theme.bottom.colors().1));
        if shell > 0. {
            let rim = px(view.radius * RIM);
            let sphere = Bounds::new(view.center - point(rim, rim), size(rim * 2., rim * 2.));
            let edge = outline(sphere, white().opacity(0.17 * shell), BorderStyle::Solid);
            window.paint_quad(edge.corner_radii(rim));
            let orientation = view.orientation();
            let latitudes = (-2..=2).map(|i| i as f32 * 0.55);
            let grid = graticule(latitudes, 5, 0.5, |p| view.project(&orientation, p).0);
            paint_lines(window, grid, white().opacity(0.1 * shell));
        }
        if links > 0. {
            for (edges, files, budget) in [
                (&world.folders, false, 1500),
                (&world.data.links, true, DRAWN_LINKS),
            ] {
                let mut lines = PathBuilder::fill();
                for (i, j, _) in visible_edges(edges, budget, None) {
                    let (p, q) = (spots[i].at, spots[j].at);
                    if files {
                        let via = bowed(p, q, view.center, view.radius);
                        ribbon(&mut lines, p, via, q, 0.7);
                    } else {
                        ribbon(&mut lines, p, (p + q) * 0.5, q, 0.45);
                    }
                }
                let color = if files {
                    cool.opacity(0.62 * links)
                } else {
                    white().opacity(0.2 * links)
                };
                paint_lines(window, lines, color);
            }
        }
        let mut order: Vec<_> = (0..spots.len())
            .filter(|&i| spots[i].opacity > 0.)
            .collect();
        order.sort_by(|&a, &b| spots[a].depth.total_cmp(&spots[b].depth));
        let mut dots = Vec::with_capacity(order.len() * 3);
        for i in order {
            let spot = &spots[i];
            let front = (1. + spot.depth) / 2.;
            let strength = (0.35 + 0.65 * front) * spot.opacity;
            let tint = world.tint(i, warm, cool);
            let folder = i >= world.data.files.len();
            let hub = world.degree[i] > 1;
            let r = 2. + front * 1.9 + (world.degree[i] as f32).sqrt() * 1.4;
            let r = (r * view.radius / 137.).max(0.7) * spot.scale;
            if hub {
                dots.push(dot(spot.at, r * 1.8, tint.opacity(0.09 * strength)));
            }
            dots.push(dot(spot.at, r, tint.opacity(strength)));
            if hub && r > 1.5 {
                dots.push(dot(spot.at, r * 0.36, white().opacity(0.85 * strength)));
            }
            if folder && r > 1.2 {
                let hole = Hsla::from(rgb(0x262231)).opacity(spot.opacity);
                dots.push(dot(spot.at, r * 0.55, hole));
            }
            if spot.lit > 0. {
                let lit = spot.lit * spot.opacity;
                dots.push(dot(spot.at, 6.5, warm.opacity(0.28 * lit)));
                dots.push(dot(spot.at, 2.9, white().opacity(lit)));
            }
        }
        paint_dots(window, &mut dots);
    }
}
