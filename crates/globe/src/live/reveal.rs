//! What the chat shows while the agent works. A small globe of the project's files waits where the
//! reply will be. When the reply arrives, the files fly off and land on its words, and each word
//! sharpens from coarse blocks.
//!
//! All of it is painted over the transcript, which lays out and draws the text as always.
mod cover;
mod flight;
mod pace;
mod pixels;

use super::shown::Shown;
use crate::graph::{Graph, small::Small};
pub(super) use cover::Words;
use flight::{Follow, Label, Swarm, Tag};
use globe_core::session::BlockId;
use gpui::{
    App, BorderStyle, Bounds, Entity, Hsla, Pixels, Point, SharedString, TextAlign, Window, fill,
    outline, point, px, rgb, size, white,
};
use gpui_component::{ActiveTheme as _, text::TextViewState};
use pace::Pace;
use pixels::{Look, Pictures};
use std::{
    ops::Range,
    path::Path,
    time::{Duration, Instant},
};

const RADIUS: f32 = 56.;
/// Space above the globe.
const ABOVE: f32 = 8.;
/// The height of the row where the globe waits.
pub(super) const ROOM: f32 = 2. * RADIUS + 12.;
/// How long a turn goes without text before the globe comes back.
const QUIET: Duration = Duration::from_millis(300);
const GROW: Duration = Duration::from_millis(220);
const SHRINK: Duration = Duration::from_millis(450);
const APPEAR: Duration = Duration::from_millis(500);
/// How long the first words wait for the files that fly to them.
const HOLD: Duration = Duration::from_millis(300);
/// Text that has waited for a frame longer than this arrived out of sight.
const SEEN: Duration = Duration::from_millis(250);
/// A spin draws every second frame of a 60 Hz display. A timer for the full 33 ms would miss it.
const SPIN_FRAME: Duration = Duration::from_millis(30);
/// The colour behind the transcript.
const PAGE: u32 = 0x1b1b1f;

const COARSE: Duration = Duration::from_millis(130);
const FINE: Duration = Duration::from_millis(265);
/// How long a word fades in without a pattern.
const PLAIN: Duration = Duration::from_millis(300);

fn since(from: Instant, now: Instant) -> Duration {
    now.saturating_duration_since(from)
}

/// Rises smoothly from 0 at `from` to 1 after `length`.
fn ease(from: Instant, length: Duration, now: Instant) -> f32 {
    let t = (since(from, now).as_secs_f32() / length.as_secs_f32()).min(1.);
    t * t * (3. - 2. * t)
}

struct Wait {
    from: Instant,
    /// Whether the row grows, or is there at once.
    grows: bool,
    /// Since when it shrinks, and from which height.
    leaving: Option<(Instant, f32)>,
}

impl Wait {
    fn height(&self, still: bool, now: Instant) -> f32 {
        match self.leaving {
            Some(_) if still => 0.,
            Some((since, height)) => height * (1. - ease(since, SHRINK, now)),
            None if now < self.from => 0.,
            None if self.grows && !still => ROOM * ease(self.from, GROW, now),
            None => ROOM,
        }
    }

    fn opacity(&self, still: bool, now: Instant) -> f32 {
        if still {
            return 1.;
        }
        let gone = self.leaving.map_or(0., |(since, _)| {
            ease(since, Duration::from_millis(160), now)
        });
        ease(self.from, APPEAR, now) * (1. - gone)
    }
}

/// A reply whose words are not all sharp.
struct Text {
    block: BlockId,
    text: String,
    pace: Pace,
    settled: bool,
}

/// A row of the reply that this frame draws.
pub(super) struct Row {
    /// Its place among the rows of the reply.
    pub part: usize,
    pub state: Entity<TextViewState>,
    /// Its bytes in the reply.
    pub range: Range<usize>,
    /// How much is repeated before them.
    pub repeated: usize,
    /// What the text view shows of them.
    pub shown: Shown,
    pub code: bool,
}

/// When the next frame is due.
#[derive(Debug, PartialEq)]
pub(super) enum Next {
    Frame,
    In(Duration),
}

pub(super) struct Reveal {
    graph: Entity<Graph>,
    wait: Option<Wait>,
    follow: Option<Follow>,
    swarm: Option<Swarm>,
    text: Option<Text>,
    /// The height that the reply keeps after it has replaced the globe, so that nothing jumps.
    floor: Option<(Instant, f32)>,
    rows: Vec<Row>,
    /// The middle of the globe when it was last drawn, measured from the start of the
    /// conversation, and whether it was in view.
    center: Option<Point<Pixels>>,
    pictures: Pictures,
    look: Option<Look>,
    now: Instant,
    painted: Option<Instant>,
    still: bool,
}

impl Reveal {
    pub(super) fn clear(&mut self, now: Instant) {
        *self = Self::new(self.graph.clone(), now);
    }

    pub fn new(graph: Entity<Graph>, now: Instant) -> Self {
        Self {
            graph,
            wait: None,
            follow: None,
            swarm: None,
            text: None,
            floor: None,
            rows: Vec::new(),
            center: None,
            pictures: Pictures::default(),
            look: None,
            now,
            painted: None,
            still: false,
        }
    }

    /// Lights the files that a tool call names, if they are in one of `folders`.
    pub fn open(&mut self, folders: &[&Path], files: &[&str], now: Instant, cx: &App) {
        let files = files
            .iter()
            .filter_map(|file| flight::within(folders, file));
        for file in files {
            self.follow(now, cx).open(file);
        }
    }

    fn follow(&mut self, now: Instant, cx: &App) -> &mut Follow {
        let graph = &self.graph;
        self.follow
            .get_or_insert_with(|| Follow::new(graph.read(cx).small(), now))
    }

    /// Says whether the agent works without writing. `first` is for the start of a turn.
    pub fn wait(&mut self, wanted: bool, first: bool, now: Instant) {
        let still = self.still;
        if wanted && first {
            // What the last turn opened is no news in this one.
            self.follow.take_if(|follow| follow.has_opened());
        }
        match &mut self.wait {
            None if wanted => {
                self.wait = Some(Wait {
                    from: if first { now } else { now + QUIET },
                    grows: !first,
                    leaving: None,
                });
            }
            Some(wait) if wanted && let Some(_) = wait.leaving => {
                let height = wait.height(still, now);
                *wait = Wait {
                    from: now - GROW.mul_f32(height / ROOM),
                    grows: true,
                    leaving: None,
                };
            }
            Some(wait) if !wanted && wait.leaving.is_none() => {
                if now < wait.from {
                    self.wait = None;
                } else {
                    wait.leaving = Some((now, wait.height(still, now)));
                }
            }
            _ => {}
        }
    }

    /// Takes the text of a reply so far. `arrived` is when its newest part came, or `None` if
    /// nobody saw it come.
    pub fn write(
        &mut self,
        block: BlockId,
        text: &str,
        settled: bool,
        arrived: Option<Instant>,
        now: Instant,
    ) {
        if arrived.is_none() && settled {
            return;
        }
        if self.text.as_ref().is_none_or(|t| t.block != block) {
            if text.is_empty() {
                return;
            }
            let hold = self.launch(now) && arrived.is_some();
            let first = self.text.as_ref().map_or(0, |reply| reply.pace.next_id());
            self.text = Some(Text {
                block,
                text: String::new(),
                pace: Pace::new(first, hold.then_some(now + HOLD)),
                settled: false,
            });
        }
        let Some(reply) = &mut self.text else { return };
        match text.strip_prefix(reply.text.as_str()) {
            Some(more) => reply.text.push_str(more),
            // The final text corrects what streamed, so there is nothing left to play.
            None => {
                reply.text = text.to_owned();
                reply.pace = Pace::new(reply.pace.next_id(), None);
                reply.pace.skip(text, now);
            }
        }
        match arrived {
            Some(arrived) => reply.pace.extend(text, arrived),
            None => reply.pace.skip(text, now),
        }
        if settled {
            reply.settled = true;
            reply.pace.finish(arrived.unwrap_or(now));
        }
    }

    /// Text takes the place of the globe. Returns whether files fly to it.
    fn launch(&mut self, now: Instant) -> bool {
        // Files that still look for the last reply give up.
        if let Some(swarm) = &mut self.swarm {
            swarm.end(now);
        }
        let follow = self.follow.take();
        let Some(wait) = self.wait.take() else {
            return false;
        };
        let height = wait.height(self.still, now);
        if self.still || height == 0. {
            return false;
        }
        self.floor = Some((now, height));
        let drawn = self
            .painted
            .is_some_and(|painted| since(painted, now) <= SEEN);
        let opacity = wait.opacity(false, now);
        if let (Some(center), Some(follow)) = (self.center, follow)
            && drawn
            && opacity > 0.5
            && follow.globe.len() > 0
        {
            self.swarm = Some(Swarm::launch(follow, center, RADIUS, now));
            return true;
        }
        false
    }

    /// Moves on to the frame at `now`, before anything is laid out.
    pub fn begin(&mut self, still: bool, scale: f32, now: Instant, cx: &App) {
        (self.now, self.still) = (now, still);
        self.rows.clear();
        if still {
            (self.swarm, self.floor) = (None, None);
            if let Some(reply) = &mut self.text
                && reply.pace.words().next().is_some()
            {
                reply.pace.skip(&reply.text, now);
            }
        }
        if self
            .painted
            .is_none_or(|painted| since(painted, now) > SEEN)
            && let Some(then) = now.checked_sub(SEEN)
        {
            if let Some(reply) = &mut self.text {
                reply.pace.settle(then);
            }
            self.swarm.take_if(|swarm| swarm.launched() < then);
            self.floor.take_if(|(from, _)| *from < then);
        }
        self.wait
            .take_if(|wait| wait.leaving.is_some() && wait.height(still, now) == 0.);
        self.floor.take_if(|(from, _)| since(*from, now) >= SHRINK);
        if self.wait.as_ref().is_some_and(|wait| wait.from <= now) {
            let globe = self.graph.read(cx).small();
            self.follow(now, cx).advance(globe, still, now);
        }
        if let Some(reply) = &mut self.text {
            let noticed = reply.pace.advance(now);
            // Words that are still to come are text too, so the globe lets them go first.
            if let Some(wait) = &mut self.wait
                && now < wait.from
                && !reply.pace.is_caught_up()
            {
                wait.from = wait.from.max(now + QUIET / 2);
            }
            if let Some(swarm) = &mut self.swarm {
                let words = reply.pace.words();
                for word in words.filter(|word| noticed.contains(&word.id)) {
                    swarm.meet(word);
                }
                if reply.settled && reply.pace.is_caught_up() {
                    swarm.end(now);
                }
            }
        }
        self.swarm.take_if(|swarm| swarm.is_done(now));
        if let Some(reply) = &mut self.text
            && reply.settled
            && reply.pace.words().next().is_none()
        {
            // The session has the text. This copy only served to spot a correction.
            reply.text = String::new();
        }
        self.look = self.is_active().then(|| Look {
            theme: self.graph.read(cx).theme,
            scale,
            radius: RADIUS,
        });
    }

    fn is_active(&self) -> bool {
        let words = self
            .text
            .as_ref()
            .is_some_and(|reply| reply.pace.words().next().is_some());
        words || self.wait.is_some() || self.swarm.is_some()
    }

    /// The height of the row where the globe waits, if there is one.
    pub fn room(&self, now: Instant) -> Option<f32> {
        let wait = self.wait.as_ref().filter(|wait| wait.from <= now)?;
        Some(wait.height(self.still, now)).filter(|height| wait.leaving.is_none() || *height > 0.)
    }

    /// Whether that row, or the least height of the reply, is changing.
    pub fn is_resizing(&self) -> bool {
        let growing = self.wait.as_ref().is_some_and(|wait| {
            wait.leaving.is_some() || wait.grows && since(wait.from, self.now) < GROW * 2
        });
        growing || self.floor.is_some()
    }

    /// The least height of a reply that has just taken the place of the globe.
    pub fn floor(&self, block: BlockId) -> f32 {
        match (&self.floor, &self.text) {
            (Some((from, height)), Some(reply)) if reply.block == block => {
                height * (1. - ease(*from, SHRINK, self.now))
            }
            _ => 0.,
        }
    }

    /// Whether the rows of this reply have to say where their words are.
    pub fn watches(&self, block: BlockId) -> bool {
        self.text
            .as_ref()
            .is_some_and(|reply| reply.block == block && reply.pace.words().next().is_some())
    }

    /// For rows that were measured and not drawn.
    pub fn forget_rows(&mut self) {
        self.rows.clear();
    }

    pub fn add_row(&mut self, row: Row) {
        self.rows.retain(|other| other.part != row.part);
        self.rows.push(row);
    }

    /// When to draw again. `away` is when the user is in another app. The words beside the globe
    /// change after `second`.
    pub fn next(&self, away: bool, second: Option<Duration>) -> Option<Next> {
        let now = self.now;
        if self.swarm.is_some() || self.floor.is_some() {
            return Some(Next::Frame);
        }
        let words = self.text.as_ref().and_then(|reply| reply.pace.next(now));
        let globe = self.wait.as_ref().and_then(|wait| {
            let busy = self
                .follow
                .as_ref()
                .is_some_and(|follow| follow.is_busy(now));
            if now < wait.from {
                Some(wait.from)
            } else if !self.still && (wait.leaving.is_some() || since(wait.from, now) < APPEAR) {
                Some(now)
            } else if self.center.is_none() {
                None
            } else if self.still {
                second.map(|second| now + second)
            } else if away {
                Some(now + second.unwrap_or(Duration::from_secs(1)))
            } else if busy {
                Some(now)
            } else {
                Some(now + SPIN_FRAME)
            }
        });
        let next = words.into_iter().chain(globe).min()?;
        Some(match since(now, next) {
            Duration::ZERO => Next::Frame,
            wait => Next::In(wait),
        })
    }

    /// The opacity of the body of the globe. An image can only fade as an element.
    pub fn body(&self) -> f32 {
        match (&self.wait, &self.swarm) {
            (Some(wait), _) if wait.from <= self.now => wait.opacity(self.still, self.now),
            (_, Some(swarm)) => 1. - ease(swarm.launched(), Duration::from_millis(260), self.now),
            _ => 0.,
        }
    }

    /// Draws the body of the globe. `room` is the row where it waits, and `origin` the start of
    /// the conversation.
    pub fn paint_body(
        &mut self,
        room: Option<Bounds<Pixels>>,
        origin: Point<Pixels>,
        window: &mut Window,
    ) {
        let waiting = room.map(|room| room.origin + point(px(RADIUS + 2.), px(ABOVE + RADIUS)));
        let center = waiting.or(self.swarm.as_ref().map(|swarm| origin + swarm.center()));
        if let Some(center) = center {
            self.pictures.body(center, window);
        }
    }

    /// Draws the lines, the files and the names.
    pub fn paint_globe(
        &mut self,
        room: Option<Bounds<Pixels>>,
        origin: Point<Pixels>,
        words: &Words,
        window: &mut Window,
        cx: &mut App,
    ) {
        let now = self.now;
        self.painted = Some(now);
        let view = window.content_mask().bounds;
        let center = room.map(|room| room.origin + point(px(RADIUS + 2.), px(ABOVE + RADIUS)));
        let shown = center.filter(|center| {
            view.top() < center.y + px(RADIUS) && center.y - px(RADIUS) < view.bottom()
        });
        self.center = shown.map(|center| center - origin);
        let Some(look) = self.look else { return };
        if let Some(swarm) = &mut self.swarm {
            swarm.trail(words.end, now);
            let (mut globe, mut spots, tag) = swarm.place(&words.places, words.right, now);
            globe.center += origin;
            spots.iter_mut().for_each(|spot| spot.at += origin);
            let fading = swarm.fading(now);
            swarm
                .globe()
                .paint(&globe, &spots, look.theme, fading, window);
            if let Some(mut tag) = tag {
                tag.at += origin;
                tag.word = tag.word.map(|(bounds, close)| (bounds + origin, close));
                paint_tag(tag, window, cx);
            }
        }
        if let (Some(center), Some(wait), Some(follow)) = (shown, &self.wait, &self.follow) {
            let opacity = wait.opacity(self.still, now);
            let (globe, mut spots, labels) = follow.place(center, RADIUS, now);
            spots.iter_mut().for_each(|spot| spot.opacity *= opacity);
            follow
                .globe
                .paint(&globe, &spots, look.theme, [opacity; 2], window);
            for label in labels {
                let at = spots[label.file].at;
                paint_label(&follow.globe, &label, at, opacity, look.warm(), window, cx);
            }
        }
    }
}

/// Draws a name on a rounded background, `inset` from its left edge.
fn paint_name(
    name: SharedString,
    bounds: Bounds<Pixels>,
    inset: f32,
    (background, text): (Hsla, Hsla),
    (family, text_size): (Option<SharedString>, f32),
    window: &mut Window,
    cx: &mut App,
) {
    window.paint_quad(fill(bounds, background).corner_radii(px(6.)));
    let line = shape_name(name, text, family, text_size, window);
    let _ = line.paint(
        bounds.origin + point(px(inset), px(0.)),
        bounds.size.height,
        TextAlign::Left,
        None,
        window,
        cx,
    );
}

fn shape_name(
    name: SharedString,
    color: Hsla,
    family: Option<SharedString>,
    text_size: f32,
    window: &Window,
) -> gpui::ShapedLine {
    let mut style = window.text_style();
    style.color = color;
    if let Some(family) = family {
        style.font_family = family;
    }
    let run = style.to_run(name.len());
    let text = window.text_system();
    text.shape_line(name, px(text_size), &[run], None)
}

const NAME_SIZE: f32 = 12.;
const NAME_BACKGROUND: u32 = 0x17171e;

fn paint_label(
    globe: &Small,
    label: &Label,
    at: Point<Pixels>,
    opacity: f32,
    warm: Hsla,
    window: &mut Window,
    cx: &mut App,
) {
    let opacity = label.opacity * opacity;
    let ring = |radius: f32| {
        let corner = point(px(radius), px(radius));
        Bounds::from_corners(at - corner, at + corner)
    };
    if label.ping < 1. {
        let radius = 4. + label.ping * 16.;
        let color = warm.opacity((1. - label.ping) * 0.8 * opacity);
        let edge = outline(ring(radius), color, BorderStyle::Solid).corner_radii(px(radius));
        window.paint_quad(edge.border_widths(px(1.2)));
    }
    window.paint_quad(fill(ring(8.), warm.opacity(0.25 * opacity)).corner_radii(px(8.)));
    window.paint_quad(fill(ring(3.4), white().opacity(opacity)).corner_radii(px(3.4)));
    let Some(name) = globe.name(label.file) else {
        return;
    };
    let width = shape_name(name.clone(), white(), None, NAME_SIZE, window).width() + px(12.);
    let bounds = Bounds::new(at + point(px(11.), px(-10.)), size(width, px(21.)));
    let background = Hsla::from(rgb(NAME_BACKGROUND)).opacity(0.85 * opacity);
    let colors = (background, white().opacity(0.92 * opacity));
    paint_name(name, bounds, 6., colors, (None, NAME_SIZE), window, cx);
}

/// Draws the name that flies with the newest file and turns into the word it lands on.
fn paint_tag(tag: Tag, window: &mut Window, cx: &mut App) {
    let width = shape_name(tag.name.clone(), white(), None, NAME_SIZE, window).width() + px(12.);
    let loose = Bounds::new(tag.at + point(px(11.), px(-10.)), size(width, px(21.)));
    let mix = |a: Pixels, b: Pixels, t: f32| a + (b - a) * t;
    let (bounds, close) = match tag.word {
        Some((word, t)) => (
            Bounds::from_corners(
                point(
                    mix(loose.left(), word.left() - px(4.), t),
                    mix(loose.top(), word.top() + px(2.), t),
                ),
                point(
                    mix(loose.right(), word.right() + px(4.), t),
                    mix(loose.bottom(), word.bottom() - px(2.), t),
                ),
            ),
            t,
        ),
        None => (loose, 0.),
    };
    let background =
        Hsla::from(rgb(NAME_BACKGROUND).blend(gpui::Rgba::from(cx.theme().accent).opacity(close)));
    let colors = (
        background.opacity(tag.opacity),
        white().opacity(0.92 * tag.opacity),
    );
    let look = if close > 0.5 {
        (Some(crate::ui::code(cx)), 13.)
    } else {
        (None, NAME_SIZE)
    };
    paint_name(tag.name, bounds, 6. - 2. * close, colors, look, window, cx);
}

#[cfg(test)]
impl Reveal {
    /// The words that are not sharp yet.
    pub fn unfinished(&self) -> usize {
        self.text
            .as_ref()
            .map_or(0, |reply| reply.pace.words().count())
    }

    pub fn flies(&self) -> bool {
        self.swarm.is_some()
    }

    /// The names of the files that are lit, the newest last.
    pub fn lit(&self) -> Vec<String> {
        let Some(follow) = &self.follow else {
            return Vec::new();
        };
        let names = follow.files().filter_map(|file| follow.globe.name(file));
        names.map(|name| name.to_string()).collect()
    }

    pub fn camera(&self) -> Option<[f32; 2]> {
        Some(self.follow.as_ref()?.camera(self.now))
    }
}
