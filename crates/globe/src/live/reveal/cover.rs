//! Hides the words that have not started, and draws the pattern through which a word appears. The
//! real text is always below, so what can be selected and copied does not depend on any of this.
use super::{
    COARSE, FINE, PAGE, PLAIN, Reveal, Row, ease,
    flight::{Place, Swarm},
    pace::{SHARPEN, SWEEP, Timing, Word},
    pixels::{Focus, Letters, Look, Pictures, blocks},
};
use crate::live::shown::Side;
use gpui::{App, Bounds, PaintQuad, Pixels, Point, Rgba, Window, fill, point, px, rgb, size};
use gpui_base::text::{CaretAffinity, RenderedText};
use gpui_component::{ActiveTheme as _, text::TextViewState};
use std::{
    collections::HashMap,
    ops::Range,
    time::{Duration, Instant},
};

/// Where the words of the reply are in one frame, measured from the start of the conversation.
#[derive(Default)]
pub(in crate::live) struct Words {
    pub(super) places: HashMap<u64, Place>,
    /// The end of the newest word that has started.
    pub(super) end: Option<Point<Pixels>>,
    /// The right edge of the text.
    pub(super) right: Pixels,
}

/// What a frame paints, sorted by kind so that each kind is one layer.
struct Canvas<'a> {
    now: Instant,
    look: Look,
    pictures: &'a mut Pictures,
    covers: Vec<PaintQuad>,
    /// Covers with holes in them.
    holes: Vec<(Bounds<Pixels>, Point<Pixels>, f32, Rgba)>,
    blocks: Vec<PaintQuad>,
    curtains: Vec<PaintQuad>,
}

impl Reveal {
    pub fn paint_words(&mut self, origin: Point<Pixels>, window: &mut Window, cx: &App) -> Words {
        let mut found = Words::default();
        self.pictures.keep(self.look, window);
        let (Some(look), Some(reply)) = (self.look, &self.text) else {
            return found;
        };
        self.rows.sort_by_key(|row| row.part);
        let mut canvas = Canvas {
            now: self.now,
            look,
            pictures: &mut self.pictures,
            covers: Vec::new(),
            holes: Vec::new(),
            blocks: Vec::new(),
            curtains: Vec::new(),
        };
        let named = self.swarm.as_ref().and_then(Swarm::named);
        let mut hidden = false;
        for row in &self.rows {
            let state = row.state.read(cx);
            let area = state.bounds();
            found.right = found.right.max(area.right());
            let text = state.rendered_text();
            // A code panel waits for its first word, and a table for the text above it.
            if hidden || row.code && text.is_empty() {
                canvas.curtains.push(fill(area, rgb(PAGE)));
                continue;
            }
            if !row.code && shows_at_once(text.source()) {
                continue;
            }
            let words = reply.pace.words().filter(|word| {
                word.range.start < row.range.end && word.range.end > row.range.start
            });
            let code: Rgba = cx.theme().muted.into();
            let page = Page {
                row,
                state,
                text: &text,
                area,
                code,
                now: self.now,
            };
            hidden = page.paint(words, &mut canvas, &mut found, origin, named);
        }
        canvas.paint(window);
        found
    }
}

/// Whether a row holds a table. Its words have no simple order on screen.
fn shows_at_once(text: &str) -> bool {
    let fences = fences(text);
    let mut at = 0;
    text.split_inclusive('\n').any(|line| {
        let start = at;
        at += line.len();
        let line = line.trim_start();
        let code = || fences.iter().any(|fence| fence.contains(&start));
        !code() && (line.starts_with('|') || line.starts_with("---|"))
    })
}

struct Page<'a> {
    row: &'a Row,
    state: &'a TextViewState,
    text: &'a RenderedText,
    area: Bounds<Pixels>,
    /// The colour behind code.
    code: Rgba,
    now: Instant,
}

impl Page<'_> {
    /// Where a byte of the reply is in the text of the row. Something added there belongs to
    /// `side` of it.
    fn local(&self, at: usize, side: Side) -> usize {
        let Range { start, end } = self.row.range;
        let place = at.clamp(start, end) - start + self.row.repeated;
        self.row.shown.at(place, side)
    }

    /// Returns whether the row holds a word that has not started.
    fn paint<'w>(
        &self,
        words: impl Iterator<Item = &'w Word>,
        canvas: &mut Canvas,
        found: &mut Words,
        origin: Point<Pixels>,
        named: Option<u64>,
    ) -> bool {
        let area = self.area;
        let snapped = point(canvas.look.snap(area.left()), canvas.look.snap(area.top()));
        let fences = fences(self.text.source());
        // Where the text before the next word ends.
        let mut before = None;
        // Whether the row ends in markup, such as a bullet that waits for its text.
        let mut blank = false;
        let mut hidden = false;
        for word in words {
            let source =
                self.local(word.range.start, Side::After)..self.local(word.range.end, Side::Before);
            let started = word.timing.is_some_and(|timing| timing.start <= self.now);
            let caret = |at, side| self.state.bounds_for_source_offset(at, side);
            let ends = self
                .text
                .range_for_source(source.clone())
                .and_then(|drawn| {
                    let start = caret(source.start, CaretAffinity::Downstream)?;
                    Some((drawn, start, caret(source.end, CaretAffinity::Upstream)?))
                });
            let Some((drawn, start, end)) = ends else {
                blank = true;
                continue;
            };
            let in_code = self.row.code || fences.iter().any(|fence| fence.contains(&source.start));
            let color = if in_code { self.code } else { rgb(PAGE) };
            let edge = if self.row.code {
                area.left() + px(8.)
            } else {
                area.left()
            };
            let opens = self.text.as_str()[..drawn.start].trim().is_empty();
            let previous = before.or_else(|| {
                caret(self.local(word.lead, Side::Before), CaretAffinity::Upstream)
                    .filter(|_| !opens)
            });
            // The space before a word belongs to it. So does the edge of the row, for a bullet.
            let spaced = word.lead < word.range.start;
            let left = previous
                .filter(|p: &Bounds<Pixels>| same_line(p, &start))
                .map(|p| p.left())
                .filter(|p| *p < start.left() || !spaced && *p == start.left())
                .unwrap_or(edge);
            blank = false;
            before = Some(end);
            if let Some(timing) = word.timing {
                let bounds = if same_line(&start, &end) {
                    Bounds::from_corners(start.origin, end.bottom_right())
                } else {
                    Bounds::from_corners(start.origin, point(area.right(), start.bottom()))
                };
                found.places.insert(
                    word.id,
                    Place {
                        bounds: bounds - origin,
                        timing,
                    },
                );
                if started {
                    found.end = Some(point(end.right(), end.center().y) - origin);
                    if self.row.code && opens {
                        // The panel fades in with its first word.
                        let gone = ease(timing.start, Duration::from_millis(200), self.now);
                        canvas
                            .curtains
                            .push(fill(area, rgb(PAGE).opacity(1. - gone)));
                    }
                    let text = &self.text.as_str()[drawn];
                    // Inline code has some room around it.
                    let pad = if word.text.ends_with('`') {
                        px(6.)
                    } else {
                        px(0.)
                    };
                    let bare = named == Some(word.id);
                    for piece in pieces(&start, &end, left, edge, area.right(), pad, text) {
                        let piece = Piece { bare, ..piece };
                        canvas.word(&piece, &timing, color, snapped, in_code);
                    }
                }
            }
            if !started && !hidden {
                hidden = true;
                if self.row.code && opens {
                    canvas.curtains.push(fill(area, rgb(PAGE)));
                    return true;
                }
                self.hide_from(left, &start, color, canvas);
            }
            if word.timing.is_none() {
                return true;
            }
        }
        if blank && !hidden {
            hidden = true;
            match before {
                Some(end) => self.hide_below(end.bottom(), canvas),
                None => canvas.curtains.push(fill(area, rgb(PAGE))),
            }
        }
        hidden
    }

    /// Hides the line of a word from `left`, and everything below it.
    fn hide_from(&self, left: Pixels, start: &Bounds<Pixels>, color: Rgba, canvas: &mut Canvas) {
        let right = if self.row.code {
            self.area.right() - px(8.)
        } else {
            self.area.right()
        };
        let line = Bounds::from_corners(point(left, start.top()), point(right, start.bottom()));
        canvas.covers.push(fill(line, color));
        self.hide_below(start.bottom(), canvas);
    }

    fn hide_below(&self, top: Pixels, canvas: &mut Canvas) {
        let (inset, color) = if self.row.code {
            (px(8.), self.code)
        } else {
            (px(0.), rgb(PAGE))
        };
        let below = Bounds::from_corners(
            point(self.area.left() + inset, top),
            point(self.area.right() - inset, self.area.bottom() - inset),
        );
        if below.size.height > px(0.) {
            canvas.covers.push(fill(below, color));
        }
    }
}

/// The code blocks in the source of a row that has other text as well.
fn fences(source: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let (mut open, mut at) = (None, 0);
    for line in source.split_inclusive('\n') {
        let mark = line.trim_start();
        if mark.starts_with("```") || mark.starts_with("~~~") {
            match open.take() {
                Some(start) => found.push(start..at),
                None => open = Some(at),
            }
        }
        at += line.len();
    }
    found.extend(open.map(|start| start..at));
    found
}

fn same_line(a: &Bounds<Pixels>, b: &Bounds<Pixels>) -> bool {
    (a.top() - b.top()).abs() < px(1.)
}

/// The part of a word on one line.
struct Piece {
    /// The part's line, from the end of the text before it.
    area: Bounds<Pixels>,
    letters: Bounds<Pixels>,
    text: String,
    /// Which part of the word it is.
    across: Range<f32>,
    /// Whether the name of a file covers it, so that it needs no blocks.
    bare: bool,
}

/// Cuts a word where it wraps.
fn pieces(
    start: &Bounds<Pixels>,
    end: &Bounds<Pixels>,
    left: Pixels,
    edge: Pixels,
    right: Pixels,
    pad: Pixels,
    text: &str,
) -> Vec<Piece> {
    let height = start.size.height.max(px(1.));
    let lines = if same_line(start, end) {
        1
    } else {
        (((end.top() - start.top()) / height).round() as usize + 1).min(64)
    };
    let spans: Vec<_> = (0..lines)
        .map(|i| {
            let from = if i == 0 { start.left() } else { edge };
            let to = if i + 1 == lines { end.left() } else { right };
            (from, to.max(from))
        })
        .collect();
    let total: Pixels = spans.iter().map(|(from, to)| *to - *from).sum();
    let count = text.chars().count();
    let mut done = 0.;
    let mut found = Vec::with_capacity(lines);
    for (i, (from, to)) in spans.into_iter().enumerate() {
        let share = if total > px(0.) {
            (to - from) / total
        } else {
            1.
        };
        let letter = |across: f32| (across * count as f32).round() as usize;
        let across = done..(done + share).min(1.);
        done += share;
        let top = if i + 1 == lines {
            end.top()
        } else {
            start.top() + height * i as f32
        };
        let line =
            |from: Pixels, to: Pixels| Bounds::new(point(from, top), size(to - from, height));
        found.push(Piece {
            area: line(
                if i == 0 { left } else { from },
                if i + 1 == lines { to + pad } else { to },
            ),
            letters: line(from, to),
            text: text
                .chars()
                .take(letter(across.end))
                .skip(letter(across.start))
                .collect(),
            across,
            bare: false,
        });
    }
    found
}

/// How a narrow slab of a word looks at some age.
#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Blocks(Focus),
    /// How far the holes are open, in steps.
    Holes(u8),
    Sharp,
}

fn stage(start: Instant, now: Instant, look: &Look) -> (Stage, u8) {
    let age = now.saturating_duration_since(start);
    let plain = 1. - ease(start, PLAIN, now);
    let plain = (plain * 16.).round() as u8;
    let stage = if look.strength() == 0. || age >= SHARPEN {
        Stage::Sharp
    } else if age < COARSE {
        Stage::Blocks(Focus::Coarse)
    } else if age < FINE {
        Stage::Blocks(Focus::Fine)
    } else {
        let t = (age - FINE).as_secs_f32() / (SHARPEN - FINE).as_secs_f32();
        Stage::Holes(((0.5 + 0.5 * t) * 16.) as u8)
    };
    (stage, plain)
}

impl Canvas<'_> {
    fn word(
        &mut self,
        piece: &Piece,
        timing: &Timing,
        color: Rgba,
        origin: Point<Pixels>,
        mono: bool,
    ) {
        let now = self.now;
        if now >= timing.start + SHARPEN + SWEEP {
            return;
        }
        let look = self.look;
        let strength = look.strength();
        let slab = px(look.cell() * 4.);
        let letters = Letters::new(&piece.text, piece.letters, mono);
        let Range {
            start: from,
            end: to,
        } = piece.across.clone();
        let look_at = |x: Pixels| {
            let across = (x - piece.letters.left()) / piece.letters.size.width.max(px(1.));
            let start = timing.at(from + (to - from) * across.clamp(0., 1.));
            stage(start, now, &look)
        };
        let (mut left, right) = (piece.area.left(), piece.area.right());
        while left < right {
            // Slabs that look the same are drawn as one.
            let mut end = left;
            let first = look_at(left);
            while end < right {
                let next = origin.x + ((end - origin.x) / slab + 1.001).floor() * slab;
                if end > left && look_at((end + next.min(right)) * 0.5) != first {
                    break;
                }
                end = next.min(right);
            }
            let area = Bounds::from_corners(
                point(left, piece.area.top()),
                point(end, piece.area.bottom()),
            );
            let (stage, plain) = first;
            let covered = |open: f32| open + (1. - open) * f32::from(plain) / 16.;
            match stage {
                Stage::Blocks(focus) => {
                    self.covers
                        .push(fill(area, color.opacity(covered(strength))));
                    if !piece.bare {
                        blocks(&letters, area, origin, focus, &look, &mut self.blocks);
                    }
                }
                Stage::Holes(open) => {
                    if strength < 1. && plain > 0 {
                        let rest = (1. - strength) * f32::from(plain) / 16.;
                        self.covers.push(fill(area, color.opacity(rest)));
                    }
                    self.holes
                        .push((area, origin, f32::from(open) / 16., color));
                    // From 16 when the holes open to nothing halfway through.
                    let glow = Focus::Glow(16_u8.saturating_sub((open - 8) * 4));
                    if glow != Focus::Glow(0) && !piece.bare {
                        blocks(&letters, area, origin, glow, &look, &mut self.blocks);
                    }
                }
                Stage::Sharp if plain > 0 && strength == 0. => {
                    self.covers
                        .push(fill(area, color.opacity(f32::from(plain) / 16.)));
                }
                Stage::Sharp => {}
            }
            left = end;
        }
    }

    fn paint(self, window: &mut Window) {
        let pictures = self.pictures;
        let quads = |quads: Vec<PaintQuad>, window: &mut Window| {
            if !quads.is_empty() {
                window.paint_layer(|window| {
                    quads.into_iter().for_each(|quad| window.paint_quad(quad));
                });
            }
        };
        quads(self.covers, window);
        if !self.holes.is_empty() {
            window.paint_layer(|window| {
                for (area, origin, open, color) in self.holes {
                    pictures.cover(area, origin, open, color, window);
                }
            });
        }
        // The first blocks of a code panel show while it still fades in.
        quads(self.curtains, window);
        quads(self.blocks, window);
    }
}
