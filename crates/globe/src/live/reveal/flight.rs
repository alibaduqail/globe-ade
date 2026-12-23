//! The project globe while the agent works. [`Follow`] turns it to the files that open. When text
//! arrives it becomes a [`Swarm`], whose files leave one by one and land on the words.
use super::{
    ease,
    pace::{NOTICE, SHARPEN, Timing, Word},
    since,
};
use crate::graph::small::{Camera, Small, Spot, View};
use gpui::{Bounds, Pixels, Point, SharedString, point, px};
use std::{
    collections::HashMap,
    f32::consts::TAU,
    path::{Component, Path, PathBuf},
    time::{Duration, Instant},
};

const TURN: Duration = Duration::from_millis(620);
/// The globe looks at a file for at least this long.
const DWELL: Duration = Duration::from_millis(700);
/// When the file shines, once the globe has started to turn to it.
const ARRIVE: Duration = Duration::from_millis(430);
/// How long the globe rests on a file before it spins.
const REST: Duration = Duration::from_millis(1200);
/// Radians per second.
const SPIN: f32 = 0.67;
/// How long a file takes to fly to its word.
const LAND: Duration = NOTICE;
const FADE: Duration = Duration::from_millis(160);
/// How many more words may come before the opened files give up on being named.
const PATIENCE: usize = 12;

/// The path within one of `folders`, or `None` if it leads elsewhere.
pub(super) fn within(folders: &[&Path], path: &str) -> Option<PathBuf> {
    let path = Path::new(path);
    let inside = match path.is_absolute() {
        true => folders
            .iter()
            .find_map(|folder| path.strip_prefix(folder).ok())?,
        false => path,
    };
    let mut place = PathBuf::new();
    for part in inside.components() {
        match part {
            Component::Normal(name) => place.push(name),
            Component::ParentDir if !place.pop() => return None,
            Component::ParentDir | Component::CurDir => {}
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(place)
}

struct Opened {
    path: PathBuf,
    /// Its place in the graph. A file that was just written gets one once the graph has read it.
    file: Option<usize>,
    lit: Option<Instant>,
}

#[derive(Clone, Copy)]
struct Turn {
    from: Camera,
    to: Camera,
    file: usize,
    start: Instant,
    /// The file that the globe looked at before.
    left: Option<usize>,
}

/// The name of a file next to its dot.
pub(super) struct Label {
    pub file: usize,
    pub opacity: f32,
    /// How far the ring around the dot has spread, from 0 to 1.
    pub ping: f32,
}

/// The globe, and the files that the agent has opened since it last wrote.
pub(super) struct Follow {
    pub globe: Small,
    started: Instant,
    opened: Vec<Opened>,
    turn: Option<Turn>,
    /// Whether the user prefers less motion.
    still: bool,
}

impl Follow {
    pub fn new(globe: Small, now: Instant) -> Self {
        Self {
            globe,
            started: now,
            opened: Vec::new(),
            turn: None,
            still: false,
        }
    }

    pub fn open(&mut self, path: PathBuf) {
        self.opened.retain(|opened| opened.path != path);
        let file = self.globe.find(&path);
        self.opened.push(Opened {
            path,
            file,
            lit: None,
        });
    }

    /// Moves on to `now`, with the project as the graph shows it by then.
    pub fn advance(&mut self, globe: Small, still: bool, now: Instant) {
        self.still = still;
        if !globe.same(&self.globe) {
            for opened in &mut self.opened {
                opened.file = globe.find(&opened.path);
            }
            self.globe = globe;
            let shown = self.opened.iter().filter_map(|opened| opened.file);
            if self
                .turn
                .is_some_and(|turn| !shown.clone().any(|file| file == turn.file))
            {
                self.turn = None;
                self.started = now;
            }
        }
        let newest = self.newest();
        let busy = self.turn.is_some_and(|turn| now < turn.start + DWELL);
        if !still
            && !busy
            && let Some(file) = newest
            && self.turn.is_none_or(|turn| turn.file != file)
        {
            let from = self.camera(now);
            let [yaw, pitch] = self.globe.facing(file);
            // The short way round.
            let yaw = yaw + ((from[0] - yaw) / TAU).round() * TAU;
            self.turn = Some(Turn {
                from,
                to: [yaw, pitch],
                file,
                start: now,
                left: self.turn.map(|turn| turn.file),
            });
        }
        for opened in self
            .opened
            .iter_mut()
            .filter(|opened| opened.file.is_some())
        {
            opened.lit.get_or_insert(match &self.turn {
                Some(turn) if Some(turn.file) == opened.file && !still => turn.start + ARRIVE,
                _ => now,
            });
        }
    }

    pub fn has_opened(&self) -> bool {
        !self.opened.is_empty()
    }

    pub fn newest(&self) -> Option<usize> {
        self.opened.iter().rev().find_map(|opened| opened.file)
    }

    /// The opened files that the graph shows, the newest last.
    pub fn files(&self) -> impl Iterator<Item = usize> {
        self.opened.iter().filter_map(|opened| opened.file)
    }

    pub fn camera(&self, now: Instant) -> Camera {
        // Spins up over 0.6 seconds.
        let spun = |from: Instant| {
            let t = since(from, now).as_secs_f32();
            let ramp = 0.6;
            SPIN * if t < ramp {
                t * t / (2. * ramp)
            } else {
                t - ramp / 2.
            }
        };
        match &self.turn {
            _ if self.still => self.turn.map_or([0.24, -0.18], |turn| turn.to),
            None => [0.24 + spun(self.started), -0.18],
            Some(turn) => {
                let t = ease(turn.start, TURN, now);
                let [yaw, pitch] = [0, 1].map(|i| turn.from[i] + (turn.to[i] - turn.from[i]) * t);
                [yaw + spun(turn.start + TURN + REST), pitch]
            }
        }
    }

    /// Whether the globe turns to a file or a file lights up. A spin alone can do with fewer frames.
    pub fn is_busy(&self, now: Instant) -> bool {
        let lights = self.opened.iter().filter_map(|opened| opened.lit);
        let turns = self
            .turn
            .is_some_and(|turn| now < turn.start + ARRIVE + Duration::from_millis(600));
        turns || !self.still && lights.max().is_some_and(|lit| now < lit + FADE)
    }

    /// Every file in its place, with the opened ones lit.
    fn spots(&self, view: &View, now: Instant) -> Vec<Spot> {
        let mut spots = self.globe.spots(view);
        for opened in &self.opened {
            if let (Some(file), Some(lit)) = (opened.file, opened.lit) {
                spots[file].lit = if self.still { 1. } else { ease(lit, FADE, now) };
            }
        }
        spots
    }

    /// The files on a globe at `center`, and the names to show.
    pub fn place(
        &self,
        center: Point<Pixels>,
        radius: f32,
        now: Instant,
    ) -> (View, Vec<Spot>, Vec<Label>) {
        let view = View {
            center,
            radius,
            camera: self.camera(now),
        };
        let spots = self.spots(&view, now);
        let mut labels = Vec::new();
        if self.still {
            labels.extend(self.newest().map(|file| Label {
                file,
                opacity: 1.,
                ping: 1.,
            }));
        } else if let Some(turn) = &self.turn {
            // A name goes when its file turns to the back.
            let front = |file: usize| ((spots[file].depth + 0.1) / 0.3).clamp(0., 1.);
            if let Some(file) = turn.left.filter(|file| *file < spots.len()) {
                labels.push(Label {
                    file,
                    opacity: (1. - ease(turn.start, FADE, now)) * front(file),
                    ping: 1.,
                });
            }
            let arrived = turn.start + ARRIVE;
            labels.push(Label {
                file: turn.file,
                opacity: ease(arrived, FADE, now) * front(turn.file),
                ping: since(arrived, now).as_secs_f32() / 0.6,
            });
        }
        labels.retain(|label| label.opacity > 0.);
        (view, spots, labels)
    }
}

/// Where a word is, measured from the start of the conversation.
#[derive(Clone, Copy, Debug)]
pub(super) struct Place {
    pub bounds: Bounds<Pixels>,
    pub timing: Timing,
}

#[derive(Clone, Copy)]
struct Landing {
    word: u64,
    began: Instant,
    /// Where on the word, from 0 to 1.
    across: f32,
}

/// The files between the globe and the text. Places are measured from the start of the
/// conversation, so they scroll with it.
pub(super) struct Swarm {
    follow: Follow,
    center: Point<Pixels>,
    radius: f32,
    launched: Instant,
    /// The files that wait for a word, in the order in which they leave.
    waiting: Vec<usize>,
    /// The opened files that no word has named, the newest last.
    unnamed: Vec<usize>,
    patience: usize,
    landings: HashMap<usize, Landing>,
    /// The end of the newest text, which the files follow at some distance.
    head: Point<Pixels>,
    moved: Instant,
    ended: Option<Instant>,
}

/// The name of the newest file on its way to a word.
pub(super) struct Tag {
    pub name: SharedString,
    pub at: Point<Pixels>,
    /// The word that the name turns into, and how close it is, from 0 to 1.
    pub word: Option<(Bounds<Pixels>, f32)>,
    pub opacity: f32,
}

impl Swarm {
    /// `center` is that of the globe.
    pub fn launch(follow: Follow, center: Point<Pixels>, radius: f32, now: Instant) -> Self {
        let unnamed: Vec<_> = follow.files().collect();
        let mut waiting: Vec<_> = (0..follow.globe.len())
            .filter(|file| !unnamed.contains(file))
            .collect();
        waiting.sort_by(|a, b| scatter(*a, 3).total_cmp(&scatter(*b, 3)));
        Self {
            follow,
            center,
            radius,
            launched: now,
            waiting,
            unnamed,
            patience: PATIENCE,
            landings: HashMap::new(),
            head: center + point(px(30. - radius), px(18. - radius)),
            moved: now,
            ended: None,
        }
    }

    /// Sends files to a word that is about to show.
    pub fn meet(&mut self, word: &Word) {
        let Some(timing) = word.timing else { return };
        if self.ended.is_some() || word.plain || !word.text.contains(char::is_alphanumeric) {
            return;
        }
        let mut land = |file: usize, across: f32| {
            let landing = Landing {
                word: word.id,
                began: timing.noticed,
                across,
            };
            self.landings.insert(file, landing);
        };
        let named = self
            .unnamed
            .iter()
            .rposition(|file| self.follow.globe.is_named(*file, &word.text));
        if let Some(i) = named {
            land(self.unnamed.remove(i), 0.5);
        }
        let count = (self.waiting.len() / 12).max(1).min(self.waiting.len());
        for file in self.waiting.drain(self.waiting.len() - count..) {
            land(file, scatter(file, 2));
        }
        if self.waiting.is_empty() {
            self.patience = self.patience.saturating_sub(1);
            if self.unnamed.is_empty() || self.patience == 0 {
                self.end(timing.noticed);
            }
        }
    }

    /// No more words come for the files that still wait.
    pub fn end(&mut self, now: Instant) {
        self.ended.get_or_insert(now);
    }

    /// The word that the newest file lands on with its name.
    pub fn named(&self) -> Option<u64> {
        let landing = self.landings.get(&self.follow.newest()?)?;
        Some(landing.word)
    }

    pub fn launched(&self) -> Instant {
        self.launched
    }

    /// Moves the files towards the end of the newest text.
    pub fn trail(&mut self, end: Option<Point<Pixels>>, now: Instant) {
        let passed = since(self.moved, now).as_secs_f32();
        self.moved = now;
        if let Some(end) = end {
            self.head += (end - self.head) * (1. - (-passed / 0.105).exp());
        }
    }

    pub fn is_done(&self, now: Instant) -> bool {
        let last = self.landings.values().map(|landing| landing.began).max();
        let landed = last.is_none_or(|began| now > began + SHARPEN + LAND * 2);
        self.ended.is_some_and(|ended| now > ended + FADE * 2) && landed
    }

    /// The opacity of the rim and the grid, and of the lines between files.
    pub fn fading(&self, now: Instant) -> [f32; 2] {
        [240, 280].map(|ms| 1. - ease(self.launched, Duration::from_millis(ms), now))
    }

    pub fn globe(&self) -> &Small {
        &self.follow.globe
    }

    pub fn center(&self) -> Point<Pixels> {
        self.center
    }

    /// Where every file is. `right` is the edge of the text.
    pub fn place(
        &self,
        words: &HashMap<u64, Place>,
        right: Pixels,
        now: Instant,
    ) -> (View, Vec<Spot>, Option<Tag>) {
        let aloft = since(self.launched, now);
        let view = View {
            center: self.center,
            radius: self.radius,
            camera: self.follow.camera(self.launched + aloft.mul_f32(0.6)),
        };
        let mut spots = self.follow.spots(&view, now);
        let seconds = aloft.as_secs_f32();
        let newest = self.follow.newest();
        let mut tag = None;
        for (file, spot) in spots.iter_mut().enumerate() {
            let (r, high) = (scatter(file, 0), scatter(file, 1));
            let left = self.launched + Duration::from_secs_f32(r * 0.14);
            let out = ease(left, Duration::from_millis(380), now);
            let sway = file as f32;
            let below = if newest == Some(file) {
                30.
            } else {
                (high - 0.5) * 42.
            };
            let x = self.head.x + px(20. + r * 150. + (seconds / 0.17 + sway).sin() * 5.);
            let goal = point(
                x.min(right),
                self.head.y + px(below + (seconds / 0.21 + sway * 2.).cos() * 5.),
            );
            let arc = (out * std::f32::consts::PI).sin() * 18. * (r - 0.3);
            spot.at += (goal - spot.at) * out;
            spot.at.y -= px(arc);
            spot.scale = 1. - 0.25 * out;
            let mut target = None;
            if let Some(landing) = self.landings.get(&file) {
                let close = ease(landing.began, LAND, now);
                spot.opacity = 1. - ease(landing.began + LAND, FADE, now);
                match words.get(&landing.word) {
                    Some(word) => {
                        let bounds = word.bounds;
                        let end = point(
                            bounds.left() + bounds.size.width * landing.across,
                            bounds.center().y,
                        );
                        spot.at += (end - spot.at) * close;
                        target = Some((*word, close));
                    }
                    // Its word has scrolled away, or draws nothing.
                    None => spot.opacity = 0.,
                }
            } else if let Some(ended) = self.ended {
                spot.opacity = 1. - ease(ended, FADE, now);
            }
            if newest == Some(file) {
                let opacity = match target {
                    Some((word, close)) => {
                        let sharp = word.timing.start + Duration::from_millis(420);
                        (0.85 + 0.15 * close) * (1. - ease(sharp, Duration::from_millis(140), now))
                    }
                    None => 0.85 * spot.opacity,
                };
                tag = self
                    .globe()
                    .name(file)
                    .filter(|_| opacity > 0.)
                    .map(|name| Tag {
                        name,
                        at: spot.at,
                        word: target.map(|(word, close)| (word.bounds, close)),
                        opacity,
                    });
            }
        }
        (view, spots, tag)
    }
}

/// A number from 0 to 1 that looks random and stays the same for a file.
fn scatter(file: usize, salt: u32) -> f32 {
    let mut h = (file as u32)
        .wrapping_mul(374761393)
        .wrapping_add(salt.wrapping_add(1).wrapping_mul(668265263));
    h = (h ^ (h >> 13)).wrapping_mul(1274126177);
    (h ^ (h >> 16)) as f32 / u32::MAX as f32
}

#[cfg(test)]
mod tests {
    use super::{Follow, Place, Swarm, within};
    use crate::{graph::Graph, live::reveal::pace::Pace, theme::Theme};
    use gpui::{Bounds, point, px, size};
    use std::{
        collections::HashMap,
        path::Path,
        time::{Duration, Instant},
    };

    #[test]
    fn a_path_counts_only_inside_the_working_directory() {
        let folders = [Path::new("/work/tree"), Path::new("/private/work/tree")];
        for (path, inside) in [
            ("/work/tree/src/a.rs", Some("src/a.rs")),
            ("/private/work/tree/a.rs", Some("a.rs")),
            ("src/a.rs", Some("src/a.rs")),
            ("./src/../b.rs", Some("b.rs")),
            ("/work/tree-2/a.rs", None),
            ("/etc/passwd", None),
            ("../a.rs", None),
            ("/work/tree/../a.rs", None),
        ] {
            let found = within(&folders, path);
            assert_eq!(found.as_deref(), inside.map(Path::new), "{path}");
        }
    }

    fn swarm(files: usize, opened: &[&str], now: Instant) -> Swarm {
        let mut names: Vec<_> = (0..files).map(|i| format!("src/f{i}.rs")).collect();
        names.extend(opened.iter().map(|name| (*name).to_owned()));
        let mut graph = Graph::new(Theme::for_space(0));
        graph.show(&names.iter().map(String::as_str).collect::<Vec<_>>());
        let mut follow = Follow::new(graph.small(), now);
        for name in opened {
            follow.open(name.into());
        }
        follow.advance(graph.small(), false, now);
        Swarm::launch(follow, point(px(58.), px(64.)), 56., now)
    }

    /// Sends the words of `text` to the swarm, 40 ms apart. Returns how many of them no file met.
    fn send(swarm: &mut Swarm, text: &str, now: Instant) -> usize {
        let mut unmet = 0;
        let mut pace = Pace::new(0, None);
        for (i, end) in text.match_indices(' ').map(|(i, _)| i + 1).enumerate() {
            let now = now + Duration::from_millis(40 * i as u64);
            pace.extend(&text[..end], now);
            let noticed = pace.advance(now);
            for word in pace.words().filter(|word| noticed.contains(&word.id)) {
                let before = swarm.landings.len();
                swarm.meet(word);
                unmet += usize::from(swarm.landings.len() == before);
            }
        }
        unmet
    }

    #[test]
    fn files_run_out_after_a_few_lines_and_then_the_swarm_is_over() {
        let now = Instant::now();
        let mut swarm = swarm(150, &[], now);
        let total = swarm.follow.globe.len();
        let unmet = send(&mut swarm, &"word ".repeat(100), now);
        assert!((45..65).contains(&unmet), "{unmet} of 100 words got none");
        assert_eq!(swarm.landings.len(), total);
        assert!(swarm.is_done(now + Duration::from_secs(5)));
        let (_, spots, tag) = swarm.place(&HashMap::new(), px(700.), now + Duration::from_secs(5));
        assert!(spots.iter().all(|spot| spot.opacity == 0.) && tag.is_none());
    }

    #[test]
    fn an_opened_file_lands_on_its_name_and_brings_its_label() {
        let now = Instant::now();
        let mut swarm = swarm(5, &["src/old.rs", "src/groups.rs"], now);
        send(&mut swarm, "It is in `groups.rs` ", now);
        let word = swarm.named().unwrap();
        assert_eq!(word, 3);
        // The other file still waits to be named.
        assert_eq!(swarm.unnamed.len(), 1);
        let landing = swarm.landings[&swarm.follow.newest().unwrap()];
        let bounds = Bounds::new(point(px(300.), px(24.)), size(px(80.), px(24.)));
        let timing = super::Timing {
            noticed: landing.began,
            start: landing.began,
            end: landing.began,
        };
        let words = HashMap::from([(word, Place { bounds, timing })]);
        let landed = landing.began + super::LAND;
        let (_, _, tag) = swarm.place(&words, px(700.), landed);
        let tag = tag.unwrap();
        assert_eq!(tag.name, "groups.rs");
        assert_eq!(tag.word, Some((bounds, 1.)));
        assert!((tag.at.x - bounds.center().x).abs() < px(0.1));
        let (_, _, tag) = swarm.place(&words, px(700.), landed + Duration::from_secs(1));
        assert!(tag.is_none(), "the word is left on its own");
    }

    #[test]
    fn a_file_that_nobody_names_fades_with_the_rest() {
        let now = Instant::now();
        let mut swarm = swarm(3, &["src/a.rs"], now);
        send(&mut swarm, &"word ".repeat(40), now);
        assert!(swarm.named().is_none() && swarm.ended.is_some());
        assert!(swarm.is_done(now + Duration::from_secs(4)));
    }
}
