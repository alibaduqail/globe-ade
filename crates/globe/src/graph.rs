//! A project is a globe of files. Real imports and folder membership are
//! separate kinds of edges. It follows its folder only while it is on screen.
mod orbit;
pub(crate) mod small;
#[cfg(test)]
mod turn_tests;
use crate::{
    files::{Edited, Folder, Listing, Need, count},
    index::{Index, Snapshot, map_path_allowed},
    motion::reduce_motion,
    theme::Theme,
    ui,
};
use euclid::default::{Vector2D, Vector3D};
use gpui::{prelude::*, *};
use orbit::Orbit;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    sync::Arc,
    time::Instant,
};

type Position = [f32; 3];

#[derive(Default)]
struct Atlas {
    data: Snapshot,
    paths: Vec<PathBuf>,
    folders: Vec<(usize, usize)>,
    points: Vec<Position>,
    degree: Vec<usize>,
    /// What to call each file and folder on the globe.
    labels: Vec<SharedString>,
}

fn direction(path: &Path) -> Position {
    let mut seed = path
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .fold(2166136261u32, |s, b| {
            (s ^ (*b as u32)).wrapping_mul(16777619)
        });
    let mut next = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        seed as f32 / u32::MAX as f32
    };
    let az = next() * std::f32::consts::TAU;
    let y = next() * 2. - 1.;
    let r = (1. - y * y).sqrt();
    [r * az.cos(), y, r * az.sin()]
}

/// The yaw and pitch that put a place near the middle of the globe.
fn toward([x, y, z]: Position) -> [f32; 2] {
    [(-x).atan2(z) + 0.14, y.atan2(x.hypot(z)) + 0.12]
}

/// Whether this is a folder at the root of the project.
fn is_top(folder: &Path) -> bool {
    folder.components().count() == 1
}

/// Names a file with its folder if the globe has another one of that name.
fn labels(paths: &[PathBuf], files: usize) -> Vec<SharedString> {
    let mut alike = HashMap::<_, usize>::new();
    for path in &paths[..files] {
        *alike.entry(path.file_name()).or_default() += 1;
    }
    let label = |(i, path): (usize, &PathBuf)| {
        let name = |path: &Path| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let shown = name.chars().filter(|c| !c.is_control()).take(32);
            shown.collect::<String>()
        };
        let own = name(path);
        let folder = path.parent().map(name).unwrap_or_default();
        match alike.get(&path.file_name()) {
            _ if i >= files => format!("{own}/"),
            Some(2..) if !folder.is_empty() => format!("{folder}/{own}"),
            _ => own,
        }
        .into()
    };
    paths.iter().enumerate().map(label).collect()
}

/// The size of the names on a globe, so that they can be read from the back of
/// a room when the globe fills a wall.
fn label_size(radius: f32) -> f32 {
    (radius / 22.).clamp(12., 24.).round()
}

impl Atlas {
    fn status(&self) -> Option<&'static str> {
        self.data
            .files
            .is_empty()
            .then_some(if self.data.changed.is_some() {
                "No changed files on the current map"
            } else {
                "No files yet"
            })
    }
    fn changed(&self, i: usize) -> bool {
        self.data
            .changed
            .as_ref()
            .is_some_and(|files| files.contains(&i))
    }
    fn simplify(data: &mut Snapshot) {
        // The drawing is undirected. Reciprocal imports share a single arc.
        for (a, b) in &mut data.links {
            if *a > *b {
                std::mem::swap(a, b);
            }
        }
        data.links.sort_unstable();
        data.links.dedup();
    }
    fn build(data: Snapshot) -> Self {
        let mut paths = data.files.clone();
        let mut parents = BTreeMap::new();
        let mut folders = Vec::new();
        // A turn shows only direct file references. Folder lines would imply unrelated links.
        let grouped = if data.changed.is_none() {
            data.files.as_slice()
        } else {
            &[]
        };
        for (i, path) in grouped.iter().enumerate() {
            let parent = path.parent().unwrap_or(Path::new(""));
            let j = *parents.entry(parent).or_insert_with(|| {
                paths.push(parent.to_owned());
                paths.len() - 1
            });
            folders.push((i, j));
        }
        // The folders at the root say what the parts of a project are, also when
        // all files lie deeper.
        for path in grouped {
            if let Some(top) = path.ancestors().skip(1).filter(|p| is_top(p)).last() {
                parents.entry(top).or_insert_with(|| {
                    paths.push(top.to_owned());
                    paths.len() - 1
                });
            }
        }
        for (folder, &i) in &parents {
            let mut above = folder.ancestors().skip(1);
            if let Some(j) = above.find_map(|parent| parents.get(parent)) {
                folders.push((i, *j));
            }
        }
        let labels = labels(&paths, data.files.len());
        let mut points: Vec<_> = paths.iter().map(|p| direction(p)).collect();
        let mut degree = vec![0; paths.len()];
        for &(i, j) in &data.links {
            degree[i] += 1;
            degree[j] += 1;
        }
        // Relax on a sphere, pulling connected files closer. Above 100 files
        // use a rotating sample of repelling nodes to bound background work.
        let n = points.len();
        let mut force = vec![[0.; 3]; n];
        for pass in 0..36 {
            force.fill([0.; 3]);
            let mut pair = |i: usize, j: usize, attraction: f32| {
                let [x, y, z] = [0, 1, 2].map(|k| points[i][k] - points[j][k]);
                let strength = if attraction > 0. {
                    -attraction
                } else {
                    0.065 / (x * x + y * y + z * z + 0.003)
                };
                for (k, d) in [x, y, z].into_iter().enumerate() {
                    force[i][k] += strength * d;
                    force[j][k] -= strength * d;
                }
            };
            let step = n.div_ceil(100).max(1);
            let pull = (n as f32 / 65.).clamp(0.08, 1.);
            for i in 0..n {
                for j in (i + 1 + pass % step..n).step_by(step) {
                    pair(i, j, 0.);
                }
            }
            for &(i, j) in &folders {
                pair(i, j, 0.19 * pull);
            }
            for &(i, j) in &data.links {
                pair(i, j, 0.34 * pull);
            }
            for (p, f) in points.iter_mut().zip(&force) {
                let rate = 0.115 * (1. - pass as f32 / 40.);
                let q = [0, 1, 2].map(|k| p[k] + f[k] * rate);
                let length = q.iter().map(|v| v * v).sum::<f32>().sqrt().max(0.001);
                *p = q.map(|x| x / length);
            }
        }
        Self {
            data,
            points,
            paths,
            degree,
            folders,
            labels,
        }
    }

    /// The colour of a file or folder that nothing highlights.
    fn tint(&self, i: usize, warm: Hsla, cool: Hsla) -> Hsla {
        match self.degree[i] {
            _ if i >= self.data.files.len() => cool,
            0 => gpui::white(),
            1 => cool,
            _ => warm,
        }
    }

    /// The name on the label of a file or folder.
    fn name(&self, i: usize) -> Option<SharedString> {
        let name = self.paths[i].file_name()?.to_string_lossy();
        let shown = name.chars().filter(|c| !c.is_control()).take(32);
        Some(shown.collect::<String>().into())
    }
}

#[derive(Default)]
struct Arrival {
    origins: Vec<Position>,
    fresh: Vec<bool>,
    since: Option<Instant>,
}

/// The user clicked this file of the project.
pub(crate) struct OpenFile(pub PathBuf);
impl EventEmitter<OpenFile> for Graph {}

pub struct Graph {
    atlas: Arc<Atlas>,
    arrival: Arrival,
    pub theme: Theme,
    orbit: Orbit,
    drag: Option<Point<Pixels>>,
    hover: Option<usize>,
    /// The file under the pointer when the button went down, and where that was.
    pressed: Option<(PathBuf, Point<Pixels>)>,
    bounds: Bounds<Pixels>,
    status: Option<&'static str>,
    /// The folder to show, once a view has asked for it.
    root: Option<PathBuf>,
    /// Fixed for the life of a turn map, even as its current neighbors change.
    turn: Option<Arc<HashSet<PathBuf>>>,
    files: Option<Files>,
    /// Lives as long as the graph is drawn.
    drawn: Weak<()>,
    /// Whether the selected thread is at work, which shows a small globe.
    waited_for: bool,
    glance: Option<Need>,
}

/// The folder that the graph shows, and what was read from its files.
struct Files {
    folder: Entity<Folder>,
    index: Option<Index>,
    /// The list that the globe was made from.
    shown: Option<Arc<Listing>>,
    /// Files that changed since then. Nothing if any may have.
    edited: Option<Vec<PathBuf>>,
    building: Option<Task<()>>,
    _heard: [Subscription; 2],
}

impl Graph {
    pub fn new(theme: Theme) -> Self {
        Self {
            atlas: Arc::default(),
            arrival: Arrival::default(),
            theme,
            orbit: Orbit::facing(0.24, -0.18),
            drag: None,
            hover: None,
            pressed: None,
            bounds: Bounds::default(),
            status: Some("Reading files…"),
            root: None,
            turn: None,
            files: None,
            drawn: Weak::new(),
            waited_for: false,
            glance: None,
        }
    }

    /// Says which folder to show. Nothing is read before somebody looks: the page of the graph,
    /// or a reply that a small globe waits for.
    pub fn follow(&mut self, root: PathBuf, working: bool, cx: &mut Context<Self>) {
        self.scope(root, None, cx);
        if working
            && !self.waited_for
            && let Some(files) = self.files(cx)
        {
            let folder = files.folder.clone();
            self.glance = Some(folder.update(cx, |folder, cx| folder.need(cx)));
            self.rebuild(cx);
        }
        self.waited_for = working;
    }

    /// Follows current references around the saved paths, relative to this project folder.
    pub(crate) fn follow_changes(
        &mut self,
        root: PathBuf,
        changed: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.scope(root, Some(Arc::new(changed.into_iter().collect())), cx);
    }

    fn scope(
        &mut self,
        root: PathBuf,
        turn: Option<Arc<HashSet<PathBuf>>>,
        cx: &mut Context<Self>,
    ) {
        if self.root.as_ref() == Some(&root) && self.turn == turn {
            return;
        }
        let drawn = self.drawn.strong_count() > 0;
        // A press, a pending scan and every point belong to the previous map.
        *self = Self {
            root: Some(root),
            turn,
            ..Self::new(self.theme)
        };
        if drawn {
            cx.notify();
        }
    }

    fn files(&mut self, cx: &mut Context<Self>) -> Option<&mut Files> {
        let root = self.root.as_ref()?;
        if self.files.is_none() {
            let folder = Folder::at(root, cx);
            let listed = cx.observe(&folder, |graph, _, cx| graph.rebuild(cx));
            let edited = cx.subscribe(&folder, |graph, _, Edited(paths), cx| {
                let Some(files) = &mut graph.files else {
                    return;
                };
                files.edited = match (files.edited.take(), paths) {
                    (Some(mut all), Some(more)) => {
                        all.extend(more.iter().cloned());
                        Some(all)
                    }
                    _ => None,
                };
                graph.rebuild(cx);
            });
            self.files = Some(Files {
                folder,
                index: Some(Index::new(root.clone())),
                shown: None,
                edited: Some(Vec::new()),
                building: None,
                _heard: [listed, edited],
            });
        }
        self.files.as_mut()
    }

    /// Makes the globe again if somebody looks at it and it is out of date.
    fn rebuild(&mut self, cx: &mut Context<Self>) {
        let looked_at = self.glance.is_some() || self.drawn.strong_count() > 0;
        let Some(files) = self.files.as_mut().filter(|_| looked_at) else {
            return;
        };
        let folder = files.folder.read(cx);
        let (listing, current) = (folder.listing.clone(), folder.is_current());
        if files.building.is_some() {
            return;
        }
        let Some(listing) = listing else {
            if folder.error.is_some() {
                self.glance = None;
                if self.turn.is_some() {
                    self.atlas = Arc::default();
                    self.arrival = Arrival::default();
                    self.hover = None;
                    self.pressed = None;
                    files.shown = None;
                }
                self.status = Some("Folder unavailable");
                cx.notify();
            }
            return;
        };
        // The provisional Git listing can still include deleted files.
        if self.turn.is_some() && !current {
            return;
        }
        let listed = files
            .shown
            .as_ref()
            .is_some_and(|shown| Arc::ptr_eq(shown, &listing));
        // Any eligible file can start importing a changed one.
        let on_map = |path: &PathBuf| match self.turn {
            Some(_) => map_path_allowed(path),
            None => self.atlas.data.files.binary_search(path).is_ok(),
        };
        let edited = files
            .edited
            .as_ref()
            .is_none_or(|paths| paths.iter().any(on_map));
        if listed && !edited {
            files.edited = Some(Vec::new());
            if current {
                // One look is all that a small globe needs.
                self.glance = None;
            }
            return;
        }
        let Some(mut index) = files.index.take() else {
            return;
        };
        let changed = files.edited.replace(Vec::new()).unwrap_or_default();
        files.shown = Some(listing.clone());
        let turn = self.turn.clone();
        let folder_id = files.folder.entity_id();
        let old = self.atlas.clone();
        let task = cx.spawn(async move |this, cx| {
            let requested = turn.clone();
            let work = async move {
                let mut data = match requested {
                    Some(paths) => index.scan_changes(&listing, &paths),
                    None => index.scan(&listing),
                };
                Atlas::simplify(&mut data);
                let atlas = if data == old.data {
                    old
                } else {
                    Arc::new(Atlas::build(data))
                };
                (index, atlas)
            };
            let (index, atlas) = cx.background_spawn(work).await;
            let _ = this.update(cx, |graph, cx| {
                let Some(files) = &mut graph.files else {
                    return;
                };
                if files.folder.entity_id() != folder_id || graph.turn != turn {
                    return;
                }
                files.index = Some(index);
                if let Some(done) = files.building.take() {
                    done.detach();
                }
                if turn.is_some() {
                    let folder = files.folder.read(cx);
                    let same_list = files
                        .shown
                        .as_ref()
                        .zip(folder.listing.as_ref())
                        .is_some_and(|(shown, latest)| Arc::ptr_eq(shown, latest));
                    let edited = files
                        .edited
                        .as_ref()
                        .is_none_or(|paths| paths.iter().any(|p| map_path_allowed(p)));
                    if !folder.is_current() || !same_list || edited {
                        // Resolve edits that arrived during the scan before showing new links.
                        files.shown = None;
                        graph.rebuild(cx);
                        return;
                    }
                }
                // A current edit must not briefly light up as a saved change.
                graph.receive(atlas, if turn.is_some() { &[] } else { &changed }, cx);
                graph.rebuild(cx);
            });
        });
        files.building = Some(task);
    }

    fn receive(&mut self, atlas: Arc<Atlas>, changes: &[PathBuf], cx: &mut Context<Self>) {
        if self.shows(&atlas, changes) {
            return;
        }
        self.install(atlas, changes, cx.background_executor().now());
        cx.notify();
    }

    /// Whether installing `atlas` would show nothing new. An ignored file that keeps changing, such
    /// as a log, should not redraw the window.
    fn shows(&self, atlas: &Arc<Atlas>, changes: &[PathBuf]) -> bool {
        Arc::ptr_eq(&self.atlas, atlas)
            && self.status == atlas.status()
            && !changes.iter().any(|path| atlas.paths.contains(path))
    }

    fn install(&mut self, atlas: Arc<Atlas>, changes: &[PathBuf], now: Instant) {
        // Start facing a hub. Preserve the camera as the project grows.
        if self.atlas.paths.is_empty()
            && let Some((i, _)) = atlas
                .degree
                .iter()
                .enumerate()
                .max_by_key(|(i, degree)| (atlas.changed(*i), **degree))
        {
            let [yaw, pitch] = toward(atlas.points[i]);
            self.orbit = Orbit::facing(yaw, pitch);
        }
        let initial = self.atlas.paths.is_empty() && changes.is_empty();
        self.status = atlas.status();
        let elapsed = self.animation_time(now);
        let old: HashMap<_, _> = self
            .atlas
            .paths
            .iter()
            .enumerate()
            .map(|(i, p)| (p.as_path(), self.position(i, elapsed)))
            .collect();
        let mut arrival = Arrival::default();
        for (i, path) in atlas.paths.iter().enumerate() {
            let start = old.get(path.as_path()).copied();
            let added = start.is_none() && !initial;
            arrival.fresh.push(added || changes.contains(path));
            let origin = start.or_else(|| path.parent().and_then(|p| old.get(p).copied()));
            arrival.origins.push(if added {
                origin.unwrap_or_default()
            } else {
                start.unwrap_or(atlas.points[i])
            });
        }
        if arrival.fresh.contains(&true) || !old.is_empty() && self.atlas.data != atlas.data {
            arrival.since = Some(now);
        }
        if !Arc::ptr_eq(&self.atlas, &atlas) {
            self.hover = None;
            if self.turn.is_some() {
                self.pressed = None;
            }
        }
        self.arrival = arrival;
        self.atlas = atlas;
    }

    fn animation_time(&self, now: Instant) -> f32 {
        self.arrival.since.map_or(1., |start| {
            (now.saturating_duration_since(start).as_secs_f32() / 1.2).min(1.)
        })
    }

    // A second change can arrive during the first animation. Continue from
    // the displayed positions, including when file indices have changed.
    fn position(&self, i: usize, t: f32) -> Position {
        let to = self.atlas.points[i];
        if t >= 1. {
            return to;
        }
        let from = self.arrival.origins[i];
        let ease = 1. - (1. - (t * 1.6).min(1.)).powi(3);
        [0, 1, 2].map(|k| from[k] + (to[k] - from[k]) * ease)
    }

    #[cfg(test)]
    pub(crate) fn orientation(&self) -> euclid::default::Rotation3D<f32> {
        self.orbit.orientation
    }

    pub fn contains(&self, point: Point<Pixels>) -> bool {
        self.bounds.contains(&point)
    }

    pub fn stop(&mut self) {
        self.orbit.stop();
        self.drag = None;
        self.hover = None;
    }

    fn rotation_delta(&self, d: Point<Pixels>) -> Vector2D<f32> {
        Vector2D::new(f32::from(d.x), f32::from(d.y)) / self.radius()
    }

    pub fn scroll(&mut self, e: &ScrollEvent, now: Instant, cx: &mut Context<Self>) {
        self.drag = None;
        self.hover = None;
        if self.turn.is_some() {
            self.pressed = None;
        }
        let delta = self.rotation_delta(e.delta.pixel_delta(px(22.)));
        self.orbit.track(delta, e.touch_phase, now);
        if reduce_motion(cx) {
            self.orbit.stop();
        }
        cx.notify();
    }

    fn radius(&self) -> f32 {
        let w = f32::from(self.bounds.size.width);
        let h = f32::from(self.bounds.size.height);
        (w.min(h) * 0.415).max(1.)
    }

    fn screen(&self, p: Position) -> (Point<Pixels>, f32) {
        let v = self.orbit.orientation.transform_vector3d(Vector3D::from(p));
        let scale = self.radius() * (0.95 + v.z * 0.07);
        (
            self.bounds.center() + point(px(v.x * scale), px(v.y * scale)),
            v.z,
        )
    }

    fn pointer(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if ev.dragging()
            && let Some(from) = self.drag
        {
            let delta = ev.position - from;
            if self.turn.is_some()
                && let Some((_, start)) = &self.pressed
            {
                let moved = ev.position - *start;
                if f32::from(moved.x).hypot(f32::from(moved.y)) >= 4. {
                    self.pressed = None;
                }
            }
            self.orbit.rotate(self.rotation_delta(delta));
            self.drag = Some(ev.position);
            self.hover = None;
            cx.notify();
            return;
        }
        self.drag = None;
        if self.orbit.label_opacity(cx.background_executor().now()) < 1. {
            return;
        }
        let hit = self.hit(ev.position, cx);
        if self.hover != hit {
            self.hover = hit;
            cx.notify();
        }
    }

    fn hit(&self, at: Point<Pixels>, cx: &App) -> Option<usize> {
        if self.turn.is_some() && !self.contains(at) {
            return None;
        }
        let t = if self.turn.is_some() && !reduce_motion(cx) {
            self.animation_time(cx.background_executor().now())
        } else {
            1.
        };
        self.atlas
            .points
            .iter()
            .enumerate()
            .filter_map(|(i, _)| {
                let d = at - self.screen(self.position(i, t)).0;
                let dist = f32::from(d.x).hypot(f32::from(d.y));
                (dist < 14.).then_some((i, dist))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    }
}

fn dot(center: Point<Pixels>, radius: f32, color: Hsla) -> PaintQuad {
    let r = px(radius);
    fill(
        Bounds::new(center - point(r, r), size(r * 2., r * 2.)),
        color,
    )
    .corner_radii(r)
}

// Placing each dot among everything painted before it costs more than drawing
// it. A layer is placed once and still draws its dots in the order given. It
// must hold nothing but dots, because a layer draws all of its shadows first.
fn paint_dots(window: &mut Window, dots: &mut Vec<PaintQuad>) {
    window.paint_layer(|window| {
        for dot in dots.drain(..) {
            window.paint_quad(dot);
        }
    });
}

// These hairlines move on every frame. Trace their two sides directly to
// avoid expanding hundreds of path strokes and joins during a spin.
fn ribbon(
    path: &mut PathBuilder,
    from: Point<Pixels>,
    via: Point<Pixels>,
    to: Point<Pixels>,
    width: f32,
) {
    let normal = |d: Point<Pixels>| {
        let len = f32::from(d.x).hypot(f32::from(d.y)).max(0.001);
        point(-d.y, d.x) * (0.5 * width / len)
    };
    let a = normal(via - from);
    let b = normal(to - via);
    let mid = (a + b) * 0.5;
    path.move_to(from + a);
    path.curve_to(to + b, via + mid);
    path.line_to(to - b);
    path.curve_to(from - a, via - mid);
    path.close();
}

fn paint_lines(window: &mut Window, path: PathBuilder, color: Hsla) {
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

/// The circles of latitude, and the `meridians`, of a globe that `project` puts on screen.
fn graticule(
    latitudes: impl Iterator<Item = f32>,
    meridians: usize,
    width: f32,
    project: impl Fn(Position) -> Point<Pixels>,
) -> PathBuilder {
    let mut grid = PathBuilder::fill();
    let longitudes = (0..meridians).map(|i| i as f32 * std::f32::consts::PI / meridians as f32);
    let circles = latitudes.map(|lat| (lat, None));
    for (latitude, longitude) in circles.chain(longitudes.map(|lon| (0., Some(lon)))) {
        // Interpolate projected midpoints with quadratic arcs. This keeps
        // the grid smooth with far fewer stroke joins per rotation.
        let project = |k: usize| {
            let a = k as f32 * std::f32::consts::TAU / 32.;
            let (lat, lon) = longitude.map_or((latitude, a), |lon| (a, lon));
            let (x, z) = lon.sin_cos();
            let (y, r) = lat.sin_cos();
            project([x * r, y, z * r])
        };
        let mut start = project(0);
        for k in 0..16 {
            let mid = project(2 * k + 1);
            let end = project(2 * k + 2);
            ribbon(&mut grid, start, mid * 2. - (start + end) * 0.5, end, width);
            start = end;
        }
    }
    grid
}

/// The control point of a link from `p` to `q` that bows away from the `center` of its globe.
fn bowed(p: Point<Pixels>, q: Point<Pixels>, center: Point<Pixels>, radius: f32) -> Point<Pixels> {
    // Short links at the limb should not curl back on themselves.
    let bow = 0.12 * (f32::from((p.x - q.x).abs() + (p.y - q.y).abs()) / radius).min(1.);
    let mid = (p + q) * 0.5;
    mid + (mid - center) * bow
}

/// Above this many links, hubs lose their glow.
const CROWDED_LINKS: usize = 120;
const DRAWN_LINKS: usize = 288;

fn visible_edges(
    edges: &[(usize, usize)],
    budget: usize,
    hover: Option<usize>,
) -> impl Iterator<Item = (usize, usize, bool)> {
    // Spread the sample over the sorted list so late files also get links.
    let count = budget.min(edges.len());
    let background = (0..count).filter_map(move |k| {
        let (i, j) = edges[k * edges.len() / count];
        (hover != Some(i) && hover != Some(j)).then_some((i, j, false))
    });
    let highlighted = hover.into_iter().flat_map(move |h| {
        edges
            .iter()
            .filter_map(move |&(i, j)| (i == h || j == h).then_some((i, j, true)))
    });
    background.chain(highlighted)
}

impl Graph {
    fn paint(&self, t: f32, label_opacity: f32, window: &mut Window, cx: &mut App) {
        let world = &self.atlas;
        let turn = world.data.changed.is_some();
        let center = self.bounds.center();
        let warm = Hsla::from(rgb(self.theme.top.colors().1));
        let cool = Hsla::from(rgb(self.theme.bottom.colors().1));
        let white = gpui::white();
        let rim = px(self.radius() * 0.95);
        let sphere = Bounds::new(center - point(rim, rim), size(rim * 2., rim * 2.));
        window.paint_drop_shadows(
            sphere,
            Corners::all(rim),
            &[BoxShadow::new(px(0.), px(0.), cool.opacity(0.13)).blur_radius(rim * 0.18)],
        );
        window.paint_quad(
            fill(
                sphere,
                linear_gradient(
                    145.,
                    linear_color_stop(warm.opacity(0.10), 0.),
                    linear_color_stop(cool.opacity(0.04), 0.75),
                ),
            )
            .corner_radii(rim),
        );
        window
            .paint_quad(outline(sphere, white.opacity(0.17), BorderStyle::Solid).corner_radii(rim));
        // Project the graticule in the same coordinate system as the files.
        let latitudes = (-3..=3).map(|i| i as f32 * 0.39);
        let grid = graticule(latitudes, 7, 0.65, |p| self.screen(p).0);
        paint_lines(window, grid, white.opacity(0.115));
        let coords = (0..world.points.len())
            .map(|i| self.screen(self.position(i, t)))
            .collect::<Vec<_>>();
        let mut active = vec![false; coords.len()];
        let mut emphasis = PathBuilder::fill();
        let link_budget = if turn {
            DRAWN_LINKS.max(world.data.files.len())
        } else {
            DRAWN_LINKS
        };
        for (edges, files, budget) in [
            (&world.folders, false, 1500),
            (&world.data.links, true, link_budget),
        ] {
            let mut lines = PathBuilder::fill();
            for (i, j, highlighted) in visible_edges(edges, budget, self.hover) {
                let (p, q) = (coords[i].0, coords[j].0);
                let (path, width) = if highlighted {
                    active[i] = true;
                    active[j] = true;
                    (&mut emphasis, 1.5)
                } else {
                    (&mut lines, if files { 1.15 } else { 0.7 })
                };
                let via = if files {
                    bowed(p, q, center, self.radius())
                } else {
                    (p + q) * 0.5
                };
                ribbon(path, p, via, q, width);
            }
            let dim = if self.hover.is_some() { 0.45 } else { 1. };
            paint_lines(
                window,
                lines,
                if turn {
                    Hsla::from(ui::LINK).opacity(0.85 * dim)
                } else if files {
                    cool.opacity(0.85 * dim)
                } else {
                    white.opacity(0.28 * dim)
                },
            );
        }
        paint_lines(window, emphasis, white.opacity(0.92));
        let mut dots = Vec::new();
        let mut labels = Vec::new();
        let crowded = world.data.links.len() > CROWDED_LINKS;
        for (i, &(p, z)) in coords.iter().enumerate() {
            let front = (1. + z) / 2.;
            let folder = i >= world.data.files.len();
            let hub = world.degree[i] > 1;
            let changed = world.changed(i);
            let selected = self.hover == Some(i);
            let bright = selected || active[i];
            let fresh = !turn && self.arrival.fresh[i] && t < 1.;
            let pulse = if fresh { (1. - t).powi(2) } else { 0. };
            let strength = if bright || fresh || changed {
                1.
            } else if self.hover.is_some() {
                0.26
            } else {
                0.48 + 0.52 * front
            };
            let tint = if changed {
                ui::WARNING.into()
            } else if selected || fresh {
                white
            } else if turn {
                ui::LINK.into()
            } else {
                world.tint(i, warm, cool)
            };
            let r = if turn {
                if changed { 6. } else { 3.5 + front }
            } else {
                2. + front * 1.9 + (world.degree[i] as f32).sqrt() * 1.4
            } + if bright { 2. } else { 0. };
            if fresh {
                dots.push(dot(p, r * (2. + 5. * t), warm.opacity(0.29 * pulse)));
            }
            if selected || fresh || (!crowded && (hub || bright)) {
                paint_dots(window, &mut dots);
                let radius = px(r * 1.5);
                window.paint_drop_shadows(
                    Bounds::new(p - point(radius, radius), size(radius * 2., radius * 2.)),
                    Corners::all(radius),
                    &[
                        BoxShadow::new(px(0.), px(0.), tint.opacity(0.48 * strength))
                            .blur_radius(radius * 0.97),
                    ],
                );
            }
            if hub || bright || fresh {
                dots.push(dot(p, r * 1.9, tint.opacity(0.13 * strength)));
            }
            if changed {
                // The ring distinguishes a change even when the colors look alike.
                dots.push(dot(p, r + 3., white));
                dots.push(dot(p, r + 1.5, ui::CARD.into()));
            }
            dots.push(if !turn && !folder && world.degree[i] == 0 {
                // Another shape, for those who can't tell the colours apart.
                dot(p, r * 0.9, tint.opacity(strength)).corner_radii(px(0.))
            } else {
                dot(p, r, tint.opacity(strength))
            });
            if hub && !turn {
                dots.push(dot(p, r * 0.36, white.opacity(strength * 0.85)));
            }
            if folder {
                dots.push(dot(p, r * 0.55, Hsla::from(rgb(0x262231))));
            }
            // Behind the globe, a folder's name would only hide one in front.
            let top = folder && z > 0. && is_top(&world.paths[i]);
            let named = if folder {
                top
            } else {
                changed || hub || world.paths.len() < 14
            };
            if label_opacity > 0. && (bright || self.hover.is_none() && named) {
                labels.push((i, top, p));
            }
        }
        paint_dots(window, &mut dots);
        // Reserve room for the hovered file before placing other labels.
        labels.sort_by_key(|(i, top, _)| {
            let links = std::cmp::Reverse(world.degree[*i]);
            (self.hover != Some(*i), !world.changed(*i), !top, links)
        });
        let letters = label_size(self.radius())
            * if turn {
                crate::text_size::scale(cx)
            } else {
                1.
            };
        let height = px(letters * 1.75);
        let mut occupied = Vec::new();
        for (i, top, p) in labels.into_iter().take(24) {
            let text = world.labels[i].clone();
            if text.is_empty() {
                continue;
            }
            let mut style = window.text_style();
            style.color = white.opacity(0.92 * label_opacity);
            if top {
                style.font_weight = FontWeight::BOLD;
            }
            let run = style.to_run(text.len());
            let line = window
                .text_system()
                .shape_line(text, px(letters), &[run], None);
            let width = line.width() + px(12.);
            let x = if p.x + width + px(12.) < self.bounds.right() {
                p.x + px(10.)
            } else {
                p.x - width - px(10.)
            };
            let bounds = Bounds::new(point(x, p.y - height / 2.), size(width, height));
            if !self.bounds.contains(&bounds.origin)
                || !self.bounds.contains(&bounds.bottom_right())
                || occupied.iter().any(|other| bounds.intersects(other))
            {
                continue;
            }
            occupied.push(bounds);
            window.paint_quad(
                fill(bounds, Hsla::from(ui::CARD).opacity(0.85 * label_opacity))
                    .corner_radii(px(6.)),
            );
            let _ = line.paint(
                bounds.origin + point(px(6.), px(0.)),
                height,
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
    }
}

impl Graph {
    /// Follows the folder for as long as the graph is drawn in every frame.
    fn look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(folder) = self.files(cx).map(|files| files.folder.clone()) else {
            return;
        };
        let was_drawn = self.drawn.strong_count() > 0;
        let key = ("graph-files", folder.entity_id());
        let look = window.use_keyed_state(key, cx, |_, cx| {
            let need = folder.update(cx, |folder, cx| folder.need(cx));
            (need, Rc::new(()))
        });
        self.drawn = Rc::downgrade(&look.read(cx).1);
        if !was_drawn {
            self.rebuild(cx);
        }
    }
}

impl Render for Graph {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = cx.background_executor().now();
        let reduced = reduce_motion(cx);
        if reduced {
            self.orbit.stop();
        }
        let t = if reduced {
            1.
        } else {
            self.animation_time(now)
        };
        if self.orbit.advance(now) || t < 1. {
            window.request_animation_frame();
        }
        self.look(window, cx);
        let label_opacity = self.orbit.label_opacity(now);
        let view = cx.entity();
        let turn = self.turn.is_some();
        div()
            .id("graph")
            .debug_selector(|| "graph".into())
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .overflow_hidden()
            .on_hover(cx.listener(|this, over: &bool, _, cx| {
                if !over {
                    this.hover = None;
                    this.drag = None;
                    if this.turn.is_some() {
                        this.pressed = None;
                    }
                    cx.notify();
                }
            }))
            .on_mouse_move(cx.listener(Self::pointer))
            .cursor(CursorStyle::OpenHand)
            .when(turn && self.hover.is_some(), |view| view.cursor_pointer())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    // After the files come their folders.
                    let file = if this.turn.is_some() {
                        // A file can arrive under a still pointer. A spinning globe only brakes.
                        let now = cx.background_executor().now();
                        this.hit(event.position, cx)
                            .filter(|_| this.orbit.label_opacity(now) >= 1.)
                    } else {
                        this.hover.filter(|i| *i < this.atlas.data.files.len())
                    };
                    let file = file.and_then(|i| this.atlas.paths.get(i));
                    this.pressed = file.map(|path| (path.clone(), event.position));
                    this.stop();
                    this.drag = Some(event.position);
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, _, cx| {
                    this.drag = None;
                    let Some((path, from)) = this.pressed.take() else {
                        return;
                    };
                    // Whoever turned the globe meant no file.
                    let moved = event.position - from;
                    if f32::from(moved.x).hypot(f32::from(moved.y)) < 4. {
                        cx.emit(OpenFile(path));
                    }
                }),
            )
            .child(
                canvas(
                    cx.processor(|this, bounds: Bounds<Pixels>, _, _| this.bounds = bounds),
                    move |_, _, window, cx| {
                        view.update(cx, |graph, cx| graph.paint(t, label_opacity, window, cx));
                    },
                )
                .flex_1()
                .min_h_0()
                .w_full(),
            )
            .child(key(
                self.theme,
                self.turn.as_ref().map(|_| &self.atlas.data),
            ))
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(13.))
                    .line_height(px(20.))
                    .text_color(rgba(0xffffffc0))
                    .when(turn, |line| {
                        line.text_size(ui::pt(13.))
                            .line_height(ui::pt(20.))
                            .text_color(ui::TEXT)
                    })
                    .max_w(relative(0.94))
                    .truncate()
                    .when(turn && self.hover.is_some(), |line| {
                        line.text_ellipsis_middle()
                    })
                    .child(self.detail()),
            )
    }
}

impl Graph {
    fn detail(&self) -> String {
        if let Some(status) = self.status {
            return status.to_owned();
        }
        let data = &self.atlas.data;
        if let Some(i) = self.hover
            && let Some(path) = self.atlas.paths.get(i)
        {
            if path.as_os_str().is_empty() {
                return "Project root".to_owned();
            }
            let Some(changed) = &data.changed else {
                return path.to_string_lossy().replace(['\n', '\r'], " ");
            };
            let path = path.to_string_lossy();
            let path = globe_core::readable::visible(&path);
            let role = if changed.contains(&i) {
                "Changed this turn"
            } else {
                "Direct neighbor"
            };
            return format!("{role}  ·  {path}");
        }
        let plural = |n: usize, name: &str| match n {
            1 => format!("1 {name}"),
            n => format!("{} {name}s", count(n)),
        };
        if let Some(changed) = &data.changed {
            let neighbors = plural(data.files.len() - changed.len(), "neighbor");
            return format!("{} changed  ·  {neighbors}", changed.len());
        }
        let files = match (data.files.len(), data.total) {
            (shown, _) if data.limited => {
                format!("{shown} of more than {} files", count(data.total))
            }
            (shown, total) if total > shown => format!("{shown} of {} files", count(total)),
            (shown, _) => plural(shown, "file"),
        };
        format!("{files}  ·  {}", plural(data.links.len(), "link"))
    }
}

/// Says what the dots and lines mean, beside the globe that has them.
fn key(theme: Theme, turn: Option<&Snapshot>) -> Div {
    let warm = rgb(theme.top.colors().1);
    let cool = rgb(theme.bottom.colors().1);
    let entry = |mark: Div, title: &'static str| {
        div()
            .flex()
            .items_center()
            .gap(px(7.))
            .child(mark.flex_shrink_0())
            .child(title)
    };
    let round = |size: f32| div().rounded_full().size(px(size));
    let line = |height: f32| div().w(px(15.)).h(px(height));
    let folder = round(9.).border_2().border_color(cool);
    let key = div()
        .debug_selector(|| "graph-key".into())
        .flex()
        .flex_wrap()
        .flex_shrink_0()
        .justify_center()
        .gap_x(px(18.))
        .gap_y(px(4.))
        .px(px(16.))
        .pb(px(8.))
        .text_size(px(12.))
        .text_color(ui::MUTED);
    if let Some(data) = turn {
        let changed = round(12.)
            .border_2()
            .border_color(ui::STRONG)
            .bg(ui::WARNING);
        return key
            .w_full()
            .text_size(ui::pt(12.))
            .child(entry(changed, "Changed this turn"))
            .child(entry(round(8.).bg(ui::LINK), "Direct neighbor"))
            .child(entry(line(2.).bg(ui::LINK), "Current link"))
            .when(data.changed.is_some(), |key| {
                let omitted = data.total - data.files.len();
                let label = match (data.limited, omitted) {
                    (true, 0) => "0 known omissions".to_owned(),
                    (true, n) => format!("At least {} omitted", count(n)),
                    (false, n) => format!("{} omitted", count(n)),
                };
                key.child(
                    ui::said("turn-map-omitted", Role::Label, &label)
                        .debug_selector(|| "turn-map-omitted".into())
                        .text_color(ui::TEXT)
                        .child(label),
                )
            })
            .when(data.limited, |key| {
                key.child(
                    ui::said("turn-map-partial", Role::Label, "Partial scan")
                        .debug_selector(|| "turn-map-partial".into())
                        .text_color(ui::WARNING)
                        .child("Partial scan"),
                )
            });
    }
    key.child(entry(round(9.).bg(warm), "Several links"))
        .child(entry(round(7.).bg(cool), "One link"))
        .child(entry(div().size(px(6.)).bg(white()), "No links"))
        .child(entry(folder, "Folder"))
        .child(entry(line(2.).bg(cool), "One file names the other"))
        .child(entry(line(1.).bg(rgba(0xffffff87)), "In this folder"))
}

#[cfg(test)]
impl Graph {
    /// The graph of `root` as [`Self::watch`] first shows it.
    pub(crate) fn scanned(root: &Path, theme: Theme) -> Self {
        let mut data = crate::index::scan(root).unwrap();
        Atlas::simplify(&mut data);
        let mut graph = Self::new(theme);
        graph.install(Arc::new(Atlas::build(data)), &[], Instant::now());
        graph
    }

    /// Shows a project that holds these files.
    pub(crate) fn show(&mut self, files: &[&str]) {
        let data = Snapshot {
            files: files.iter().map(PathBuf::from).collect(),
            links: Vec::new(),
            total: files.len(),
            limited: false,
            changed: None,
        };
        self.install(Arc::new(Atlas::build(data)), &[], Instant::now());
    }
}

/// Takes a name, a number of samples, and what one sample runs.
#[cfg(test)]
type Sampler<'a> = &'a mut dyn FnMut(&str, usize, &mut dyn FnMut());

/// Measures the scan, the layout and a frame of each globe on a private copy
/// of `root`'s listed files.
#[cfg(test)]
pub(crate) fn perf(root: &Path, sample: Sampler) {
    use crate::index;
    use gpui::{TestAppContext, TestDispatcher, VisualTestContext};
    use std::fs;
    let copy = tempfile::tempdir().unwrap();
    let copy = copy.path().canonicalize().unwrap();
    for file in index::scan(root).unwrap().files {
        fs::create_dir_all(copy.join(&file).parent().unwrap()).unwrap();
        fs::copy(root.join(&file), copy.join(&file)).unwrap();
    }
    sample("graph_scan_cold", 9, &mut || {
        index::scan(&copy).unwrap();
    });
    let edited = copy.join("crates/globe/src/lib.rs");
    let text = fs::read_to_string(&edited).unwrap();
    let mut edits = 0;
    // The graph keeps one index for as long as it follows a folder.
    let mut index = Index::new(copy.clone());
    let listing = Listing::of(&copy).unwrap();
    index.scan(&listing);
    sample("graph_rescan_one_edit", 15, &mut || {
        edits += 1;
        fs::write(&edited, format!("{text}// edit {edits}\n")).unwrap();
        index.scan(&listing);
    });
    let mut data = index::scan(&copy).unwrap();
    Atlas::simplify(&mut data);
    sample("graph_layout", 9, &mut || {
        Atlas::build(data.clone());
    });

    // The same text system as the app, because the globe shapes labels.
    let dispatcher = TestDispatcher::new(0);
    #[cfg(target_os = "macos")]
    let mut cx = {
        let text = Arc::new(gpui_platform_apple::AppleTextSystem::new());
        TestAppContext::build_with_text_system(dispatcher, None, text)
    };
    #[cfg(not(target_os = "macos"))]
    let mut cx = TestAppContext::build(dispatcher, None);
    let atlas = Arc::new(Atlas::build(data));
    let (graph, view) = cx.add_window_view(|_, _| Graph::new(Theme::for_space(0)));
    graph.update(view, |graph, cx| {
        graph.install(atlas, &[], cx.background_executor().now());
    });
    let turn = |view: &mut VisualTestContext| {
        view.update(|window, cx| {
            graph.update(cx, |graph, _| graph.orbit.rotate(Vector2D::new(0.02, 0.01)));
            window.refresh();
            window.draw(cx).clear(cx);
        });
    };
    view.simulate_resize(size(px(1000.), px(800.)));
    sample("graph_frame", 60, &mut || turn(view));
    cx.quit();
}

#[cfg(test)]
mod tests {
    use super::{Atlas, Graph, OpenFile, Snapshot, Theme, label_size, visible_edges};
    use gpui::{AppContext as _, Modifiers, MouseButton, TestAppContext, point, px};
    use std::{
        path::{Path, PathBuf},
        sync::Arc,
        time::{Duration, Instant},
    };

    fn project(names: &[&str]) -> Arc<Atlas> {
        let mut snapshot = Snapshot {
            files: names.iter().map(|name| name.into()).collect(),
            links: vec![(0, 1), (1, 0)],
            total: names.len(),
            limited: false,
            changed: None,
        };
        Atlas::simplify(&mut snapshot);
        Arc::new(Atlas::build(snapshot))
    }

    #[test]
    fn background_links_cover_the_project_within_budget() {
        let edges = (0..101).map(|i| (i, i + 1)).collect::<Vec<_>>();
        let sample = visible_edges(&edges, 10, None).collect::<Vec<_>>();
        assert_eq!(sample.len(), 10);
        for group in edges.as_chunks::<10>().0 {
            assert!(sample.iter().any(|&(i, j, _)| group.contains(&(i, j))));
        }
        assert_eq!(sample, visible_edges(&edges, 10, None).collect::<Vec<_>>());
        assert_eq!(visible_edges(&edges[..3], 10, None).count(), 3);
        assert_eq!(visible_edges(&[], 10, None).count(), 0);
    }

    #[test]
    fn labels_tell_files_and_parts_of_a_project_apart() {
        let atlas = project(&["app/src/lib.rs", "app/src/main.rs", "core/src/lib.rs"]);
        let labels: Vec<_> = atlas.labels.iter().map(|label| label.as_ref()).collect();
        assert_eq!(&labels[..3], ["src/lib.rs", "main.rs", "src/lib.rs"]);
        // All files lie deeper, and the two parts are still on the globe.
        for part in ["app", "core"] {
            let folder = atlas.paths.iter().position(|path| path == Path::new(part));
            let folder = folder.unwrap();
            assert_eq!(labels[folder], format!("{part}/"));
            assert!(atlas.folders.iter().any(|(_, above)| *above == folder));
        }
        assert_eq!(
            [100., 290., 440., 900.].map(label_size),
            [12., 13., 20., 24.]
        );
    }

    #[test]
    fn hover_shows_every_incident_link_once_even_when_sampled() {
        let edges = [(0, 2), (1, 2), (2, 3), (2, 4), (3, 4), (4, 5)];
        let mut drawn = visible_edges(&edges, 3, Some(2)).collect::<Vec<_>>();
        drawn.sort_unstable();
        assert_eq!(
            drawn,
            [
                (0, 2, true),
                (1, 2, true),
                (2, 3, true),
                (2, 4, true),
                (3, 4, false)
            ]
        );
    }

    #[test]
    fn new_files_begin_at_their_folder_and_keep_the_camera() {
        let mut graph = Graph::new(Theme::for_space(0));
        let now = Instant::now();
        let base = project(&["b.rs", "c.rs"]);
        graph.install(base.clone(), &[], now);
        assert_eq!(graph.atlas.data.links.len(), 1);
        let angles = graph.orbit.orientation;
        graph.install(project(&["a.rs", "b.rs", "c.rs"]), &["a.rs".into()], now);
        assert_eq!(graph.orbit.orientation, angles);
        assert_eq!(graph.position(0, 0.), base.points[2]);
        assert_eq!(graph.position(1, 0.), base.points[0]);
        let between = graph.position(0, 0.25);
        graph.install(
            project(&["a.rs", "b.rs", "c.rs", "d.rs"]),
            &["d.rs".into()],
            now + Duration::from_millis(300),
        );
        assert_eq!(between, graph.position(0, 0.));
        graph.install(base, &[], now + Duration::from_secs(2));
        assert_eq!(graph.atlas.data.files.len(), 2);
    }

    #[test]
    fn only_visible_changes_are_installed() {
        let mut graph = Graph::new(Theme::for_space(0));
        let now = Instant::now();
        let empty = graph.atlas.clone();
        // The first scan of an empty folder still replaces "Reading files…".
        assert!(!graph.shows(&empty, &[]));
        graph.install(empty.clone(), &[], now);
        assert!(graph.shows(&empty, &[]));

        let base = project(&["a.rs", "b.rs"]);
        assert!(!graph.shows(&base, &["a.rs".into()]));
        graph.install(base.clone(), &["a.rs".into()], now);
        assert!(graph.shows(&base, &["debug.log".into()]));
        assert!(!graph.shows(&base, &["debug.log".into(), "b.rs".into()]));
        assert!(!graph.shows(&project(&["a.rs", "b.rs"]), &[]));
        graph.status = Some("Folder unavailable");
        assert!(!graph.shows(&base, &[]));
    }

    #[gpui::test]
    fn a_scan_that_finds_nothing_new_draws_nothing(cx: &mut TestAppContext) {
        let graph = cx.new(|_| Graph::new(Theme::for_space(0)));
        let notices = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = notices.clone();
        cx.update(|cx| {
            cx.observe(&graph, move |_, _| seen.set(seen.get() + 1))
                .detach()
        });
        let atlas = project(&["a.rs", "b.rs"]);
        for (changed, expected) in [("a.rs", 1), ("debug.log", 1), ("b.rs", 2)] {
            graph.update(cx, |graph, cx| {
                graph.receive(atlas.clone(), &[changed.into()], cx)
            });
            assert_eq!(notices.get(), expected, "{changed}");
        }
    }

    #[gpui::test]
    fn files_respond_to_hover_and_the_globe_rotates(cx: &mut TestAppContext) {
        let (graph, cx) = cx.add_window_view(|_, cx| {
            let mut graph = Graph::new(Theme::for_space(0));
            graph.install(
                project(&["a.rs", "b.rs", "c.rs"]),
                &[],
                cx.background_executor().now(),
            );
            graph
        });
        cx.run_until_parked();
        let (p, angles) = graph.read_with(cx, |g, _| {
            (g.screen(g.atlas.points[0]).0, g.orbit.orientation)
        });
        cx.simulate_mouse_move(p, None, Modifiers::default());
        assert_eq!(graph.read_with(cx, |g, _| g.hover), Some(0));
        cx.simulate_mouse_down(p, MouseButton::Left, Modifiers::default());
        let to = p + point(px(25.), px(10.));
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
        assert_ne!(graph.read_with(cx, |g, _| g.orbit.orientation), angles);
    }

    #[gpui::test]
    fn changing_roots_clears_the_map_and_cancels_a_press(cx: &mut TestAppContext) {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        for root in [first.path(), second.path()] {
            std::fs::write(root.join("same.rs"), "").unwrap();
        }
        let (graph, cx) = cx.add_window_view(|_, cx| {
            let mut graph = Graph::new(Theme::for_space(0));
            graph.follow(first.path().to_owned(), false, cx);
            graph
        });
        // Files may have finished listing the next folder before the map switches.
        let _need = cx.update(|_, cx| {
            let folder = crate::files::Folder::at(second.path(), cx);
            folder.update(cx, |folder, cx| folder.need(cx))
        });
        cx.run_until_parked();
        let opened = std::rc::Rc::new(std::cell::Cell::new(0));
        let heard = opened.clone();
        cx.update(|_, cx| {
            cx.subscribe(&graph, move |_, _: &OpenFile, _| heard.set(heard.get() + 1))
                .detach();
        });
        let p = graph.read_with(cx, |g, _| g.screen(g.atlas.points[0]).0);
        cx.simulate_mouse_move(p, None, Modifiers::default());
        cx.simulate_mouse_down(p, MouseButton::Left, Modifiers::default());
        graph.update(cx, |graph, cx| {
            graph.follow(second.path().to_owned(), false, cx);
            assert_eq!(graph.small().len(), 0);
            assert_eq!(graph.status, Some("Reading files…"));
        });
        cx.run_until_parked();
        cx.simulate_mouse_up(p, MouseButton::Left, Modifiers::default());
        assert_eq!(opened.get(), 0);
        assert_eq!(
            graph.read_with(cx, |g, _| g.small().find(Path::new("same.rs"))),
            Some(0)
        );
        cx.simulate_mouse_move(p, None, Modifiers::default());
        cx.simulate_click(p, Modifiers::default());
        assert_eq!(opened.get(), 1);

        graph.update(cx, |graph, cx| {
            graph.follow(second.path().join("missing"), false, cx);
        });
        cx.run_until_parked();
        graph.read_with(cx, |graph, _| {
            assert_eq!(graph.status, Some("Folder unavailable"));
            assert_eq!(graph.small().len(), 0);
        });
    }

    /// Whoever turns the globe has a file under the pointer too.
    #[gpui::test]
    fn a_click_opens_a_file_and_a_turn_does_not(cx: &mut TestAppContext) {
        let (graph, cx) = cx.add_window_view(|_, cx| {
            let mut graph = Graph::new(Theme::for_space(0));
            graph.install(
                project(&["a.rs", "b.rs"]),
                &[],
                cx.background_executor().now(),
            );
            graph
        });
        cx.run_until_parked();
        let opened = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let heard = opened.clone();
        cx.update(|_, cx| {
            cx.subscribe(&graph, move |_, OpenFile(path), _| {
                heard.borrow_mut().push(path.clone());
            })
            .detach();
        });
        let first = graph.read_with(cx, |g, _| g.screen(g.atlas.points[0]).0);
        cx.simulate_mouse_move(first, None, Modifiers::default());
        cx.simulate_click(first, Modifiers::default());
        assert_eq!(*opened.borrow(), [PathBuf::from("a.rs")]);
        let now = graph.read_with(cx, |g, _| g.screen(g.atlas.points[0]).0);
        cx.simulate_mouse_move(now, None, Modifiers::default());
        cx.simulate_mouse_down(now, MouseButton::Left, Modifiers::default());
        let to = now + point(px(25.), px(10.));
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
        assert_eq!(opened.borrow().len(), 1);
    }
}
