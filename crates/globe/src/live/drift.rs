//! Ties the list to [`Flow`]. The list lays its rows out before it places the first one, so the
//! first row to be placed works out the motion of them all from the sizes of this very frame.

use crate::{
    flow::{Band, Flow, MAP_INSET, REACH, Row},
    ui,
};
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Element, ElementId, GlobalElementId,
    InspectorElementId, LayoutId, ListOffset, ListState, Pixels, Rgba, Window, fill, point, px,
    size,
};
use std::{
    cell::RefCell,
    ops::Range,
    rc::Rc,
    time::{Duration, Instant},
};

/// How much further than the viewport the list reaches at both ends. A row that trails the scroll
/// is drawn up to this far from where the list has it.
pub(super) const OVERSCAN: f32 = REACH;

/// What one frame of motion depends on, apart from the rows.
pub(super) struct Frame {
    pub now: Instant,
    pub focus_y: f32,
    /// The list follows a reply, so the text moves without anyone scrolling it.
    pub following: bool,
    pub still: bool,
}

#[derive(Default)]
pub(super) struct Drift {
    flow: Flow,
    /// How far the list starts above the viewport in this frame.
    above: f32,
    /// Every row, on screen or not. The heights are guesses until a row has been laid out.
    bands: Vec<Band>,
    /// The first band whose place is out of date.
    stale: usize,
    viewport: Bounds<Pixels>,
    laid_out: Vec<(usize, LayoutId)>,
    /// The rows on screen, from index `first`.
    first: usize,
    rows: Vec<Row>,
    due: Option<Frame>,
    /// When the motion last moved on, and how far the conversation has scrolled since.
    last: Option<Instant>,
    travel: f32,
    moving: bool,
}

/// The window can draw twice for one frame of the display. Motion only counts whole frames.
const SHORTEST_FRAME: Duration = Duration::from_millis(4);

impl Drift {
    pub fn above(&self) -> f32 {
        self.above
    }

    /// A stationary tail needs no extra rows above the viewport. Restore them
    /// for motion without changing which text lies at the top. Use our map for
    /// the conversion since a click can target rows GPUI has never measured.
    pub fn prepare(&mut self, list: &ListState, jumping: bool, streaming: bool) -> f32 {
        // Keep the anchor stable across deltas even if a reply arrives between
        // the user's first wheel event and the next frame.
        let pinned = list.is_following_tail() && !jumping;
        let at_rest = pinned && !streaming && !self.moving;
        let above = if at_rest { 0. } else { OVERSCAN };
        if above != self.above {
            let offset = self.offset_of(list.logical_scroll_top());
            self.above = above;
            if !self.bands.is_empty() {
                if !pinned {
                    list.scroll_to(self.list_offset(offset));
                }
                // The first row's padding matches the top of the list.
                list.remeasure_items(0..1);
            }
        }
        above
    }

    pub fn viewport(&self) -> Bounds<Pixels> {
        self.viewport
    }

    fn height(&self) -> f32 {
        self.viewport.size.height.into()
    }

    pub fn len(&self) -> usize {
        self.bands.len()
    }

    pub fn total(&self) -> f32 {
        self.bands.last().map_or(0., Band::bottom)
    }

    /// The furthest the conversation scrolls.
    pub fn limit(&self) -> f32 {
        (self.total() - self.height()).max(0.)
    }

    /// How far the conversation is scrolled.
    pub fn offset(&self) -> f32 {
        match (self.bands.get(self.first), self.rows.first()) {
            (Some(band), Some(row)) => band.top - row.top,
            _ => 0.,
        }
    }

    /// The height of these rows, with the space above each.
    pub fn span(&self, rows: Range<usize>) -> f32 {
        let rows = self.bands.get(rows).unwrap_or_default();
        rows.iter().map(|band| band.gap + band.height).sum()
    }

    pub fn replace(&mut self, rows: Range<usize>, bands: impl IntoIterator<Item = Band>) {
        let (start, at_end, old) = (rows.start, rows.end == self.bands.len(), self.bands.len());
        self.bands.splice(rows, bands);
        self.stale = self.stale.min(start);
        // Rows below the change have a new index, so nothing on screen can be told apart.
        if !at_end && self.bands.len() != old {
            self.rows.clear();
        }
        self.place();
    }

    pub fn replace_all(&mut self, bands: Vec<Band>) {
        self.bands = bands;
        self.stale = 0;
        self.place();
    }

    fn place(&mut self) {
        if self.stale == usize::MAX {
            return;
        }
        self.flow.invalidate_map();
        let start = self.stale.min(self.bands.len());
        let mut bottom = start.checked_sub(1).map_or(0., |i| self.bands[i].bottom());
        for band in &mut self.bands[start..] {
            band.top = bottom + band.gap;
            bottom = band.bottom();
        }
        self.stale = usize::MAX;
    }

    /// Prepares for a frame, before the list lays its rows out.
    pub fn begin(&mut self, viewport: Bounds<Pixels>, frame: Frame) {
        if self.viewport.size.height != viewport.size.height {
            self.flow.invalidate_map();
        }
        self.viewport = viewport;
        self.laid_out.clear();
        self.due = Some(frame);
    }

    /// Works out the motion when the list places the first row of a frame, `index`, at `top`.
    fn arrange(&mut self, index: usize, top: Pixels, window: &mut Window) {
        let Some(frame) = self.due.take() else {
            return;
        };
        self.laid_out.sort_unstable_by_key(|(index, _)| *index);
        self.laid_out.dedup_by_key(|(index, _)| *index);
        let end = self.height() + OVERSCAN;
        let mut y = f32::from(top - self.viewport.top());
        let mut rows = Vec::with_capacity(self.laid_out.len());
        for (i, layout) in self.laid_out.drain(..) {
            let Some(band) = self.bands.get_mut(i) else {
                break;
            };
            let size = f32::from(window.layout_bounds(layout).size.height);
            let lead = lead(self.above, i, band);
            if (band.height - (size - lead)).abs() > 0.1 {
                band.height = size - lead;
                self.stale = self.stale.min(i);
            }
            if i == index + rows.len() && y < end {
                rows.push(Row {
                    top: y + lead,
                    bottom: y + size,
                });
                y += size;
            }
        }
        self.place();

        // Follow a row that was there in the last frame too. The heights above the viewport are
        // partly guesses, so they can't tell how far the conversation moved.
        let anchor = index.max(self.first);
        let top = |first: usize, rows: &[Row]| Some(rows.get(anchor.checked_sub(first)?)?.top);
        let travel = top(self.first, &self.rows)
            .zip(top(index, &rows))
            .map(|(old, new)| if frame.following { 0. } else { old - new });
        self.first = index;
        self.rows = rows;
        let Some(travel) = travel.filter(|_| !frame.still) else {
            self.flow.rest();
            (self.last, self.travel, self.moving) = (Some(frame.now), 0., false);
            return;
        };
        self.travel += travel;
        let last = self.last.unwrap_or(frame.now);
        let elapsed = frame.now.saturating_duration_since(last);
        if elapsed < SHORTEST_FRAME {
            self.flow.track(index, self.rows.len());
            self.moving |= self.travel != 0.;
        } else {
            self.moving = self.flow.step(
                index,
                &self.rows,
                std::mem::take(&mut self.travel),
                self.height(),
                frame.focus_y,
                elapsed.as_secs_f32() * 1000.,
            );
            self.last = Some(frame.now);
        }
        if self.moving {
            window.request_animation_frame();
        }
    }

    pub fn paint(&self, rail: Bounds<Pixels>, hovered: bool, window: &mut Window) {
        if self.due.is_none() {
            let rows = (self.first, &self.rows[..]);
            self.flow.paint(&self.bands, rows, rail, hovered, window);
        }
    }

    /// Marks rows at the edge of the map, over their lines.
    pub fn paint_marks(&self, rows: &[(usize, bool)], rail: Bounds<Pixels>, window: &mut Window) {
        let track = f32::from(rail.size.height) - 2. * MAP_INSET;
        if self.limit() == 0. || track <= 0. {
            return;
        }
        let mark = |row: usize, here: bool, window: &mut Window| {
            let Some(band) = self.bands.get(row) else {
                return;
            };
            let y = MAP_INSET + track * band.top / self.total();
            let (width, height) = if here { (30., 4.) } else { (12., 2.5) };
            let place = point(rail.right() - px(width + 3.), rail.top() + px(y));
            let color = if here { ui::STRONG } else { ui::WARNING };
            let mark = Bounds::new(place, size(px(width), px(height)));
            window.paint_quad(fill(mark, Rgba::from(color)).corner_radii(px(1.)));
        };
        // Matches that share a line of pixels need one mark.
        let mut last = f32::NEG_INFINITY;
        for &(row, _) in rows {
            let y = self
                .bands
                .get(row)
                .map_or(0., |b| track * b.top / self.total());
            if y - last >= 2. {
                last = y;
                mark(row, false, window);
            }
        }
        if let Some(&(row, _)) = rows.iter().find(|(_, here)| *here) {
            mark(row, true, window);
        }
    }

    /// The place in the list that puts `offset` at the top of the viewport.
    pub fn list_offset(&self, offset: f32) -> ListOffset {
        let y = offset - self.above;
        let item_ix = self.bands.partition_point(|band| band.bottom() <= y);
        let top = self
            .bands
            .get(item_ix)
            .map_or(y, |band| band.top - lead(self.above, item_ix, band));
        ListOffset {
            item_ix,
            offset_in_item: px(y - top),
        }
    }

    /// How far the conversation is scrolled with `place` at the top of the viewport.
    pub fn offset_of(&self, place: ListOffset) -> f32 {
        let row = self.bands.get(place.item_ix);
        let top = row.map_or(self.total(), |band| {
            band.top - lead(self.above, place.item_ix, band)
        });
        top + f32::from(place.offset_in_item) + self.above
    }

    /// Where a row starts, with the space above it.
    pub fn start_of(&self, row: usize) -> f32 {
        let band = self.bands.get(row);
        band.map_or(self.total(), |band| band.top - band.gap)
    }

    /// The row at `y` pixels from the top of the conversation.
    pub fn row_at(&self, y: f32) -> usize {
        self.bands.partition_point(|band| band.bottom() <= y)
    }

    /// The rows that the list has drawn in this frame.
    pub fn drawn(&self) -> Range<usize> {
        self.first..self.first + self.rows.len()
    }

    /// The row on screen that is closest to `y`, in window coordinates.
    pub fn row_near(&self, y: Pixels) -> usize {
        let y = f32::from(y - self.viewport.top()).clamp(0., self.height());
        let mut rows = self.rows.iter().zip(self.first..);
        let near = rows.find(|(row, index)| row.bottom + self.flow.shift(*index) > y);
        let last = self.drawn().end.saturating_sub(1);
        near.map_or(last, |(_, index)| index)
    }

    #[cfg(test)]
    pub fn shifts(&self) -> Vec<(usize, f32)> {
        let rows = self.first..self.first + self.rows.len();
        rows.map(|i| (i, self.flow.shift(i))).collect()
    }
}

/// Space above the text of a row. The first row also makes up for the overscan.
fn lead(above: f32, index: usize, band: &Band) -> f32 {
    band.gap + if index == 0 { above } else { 0. }
}

/// A row of the list, drawn where the motion has it.
pub(super) struct Drifting {
    pub index: usize,
    pub row: AnyElement,
    pub drift: Rc<RefCell<Drift>>,
}

impl Element for Drifting {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let layout = self.row.request_layout(window, cx);
        self.drift.borrow_mut().laid_out.push((self.index, layout));
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let shift = {
            let mut drift = self.drift.borrow_mut();
            drift.arrange(self.index, bounds.top(), window);
            drift.flow.shift(self.index)
        };
        window.with_element_offset(point(px(0.), px(shift)), |window| {
            self.row.prepaint(window, cx);
        });
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.row.paint(window, cx);
    }
}

type HeldRows = Box<dyn FnOnce(&mut Window, &mut App) -> Vec<(usize, AnyElement)>>;

/// The list, and rows out of view that have to be drawn all the same. The window forgets a text
/// selection once a row that it starts or ends in is no longer drawn.
pub(super) struct Page {
    pub list: AnyElement,
    /// Makes the rows to hold, after the list has settled which rows it draws.
    pub held: Option<HeldRows>,
    pub drift: Rc<RefCell<Drift>>,
}

impl Element for Page {
    type RequestLayoutState = ();
    type PrepaintState = Vec<(usize, AnyElement)>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.list.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.list.prepaint(window, cx);
        let mut held = self.held.take().map_or(Vec::new(), |held| held(window, cx));
        for (index, row) in &mut held {
            let top = {
                let drift = self.drift.borrow();
                let band = &drift.bands[*index];
                px(band.top - lead(drift.above, *index, band) - drift.offset())
                    + drift.viewport.top()
            };
            let width = AvailableSpace::Definite(bounds.size.width);
            row.layout_as_root(gpui::size(width, AvailableSpace::MinContent), window, cx);
            row.prepaint_at(point(bounds.left(), top), window, cx);
        }
        held
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        held: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        // Copied text follows the order in which the rows are painted.
        let first = self.drift.borrow().first;
        let below = held.partition_point(|(index, _)| *index < first);
        let (above, below) = held.split_at_mut(below);
        for (_, row) in above {
            row.paint(window, cx);
        }
        self.list.paint(window, cx);
        for (_, row) in below {
            row.paint(window, cx);
        }
    }
}
