//! Measured transcript blocks share a logical scroll position. Springs only
//! change where visible blocks are drawn and hit tested.
mod block;
pub use block::Block;

use crate::flow::{Band, Flow, MAP_INSET};
use gpui::{prelude::*, *};
use std::{ops::Range, time::Instant};

const MAP_WIDTH: f32 = 42.;
const TOP: f32 = 36.;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Caret {
    block: usize,
    byte: usize,
}

enum Gesture {
    Idle,
    Scrub { grab: f32 },
    Select,
    Jump { from: f32, to: f32, start: Instant },
}

pub struct PromptChanged;

pub struct Transcript {
    blocks: Vec<Block>,
    prompts: Vec<usize>,
    pub current: usize,
    focus: FocusHandle,
    bounds: Bounds<Pixels>,
    bands: Vec<Band>,
    visible: Vec<(usize, TextLayout)>,
    total: f32,
    offset: f32,
    flow: Flow,
    last_frame: Option<Instant>,
    gesture: Gesture,
    selection: Option<(Caret, Caret)>,
}

impl EventEmitter<PromptChanged> for Transcript {}

impl Focusable for Transcript {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

pub(crate) fn reduce_motion(cx: &App) -> bool {
    // Headless windows use the preference set on the test app.
    #[cfg(all(target_os = "macos", not(test)))]
    if objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion() {
        return true;
    }
    cx.reduce_motion()
}

impl Transcript {
    pub fn new(blocks: Vec<Block>, cx: &mut Context<Self>) -> Self {
        let prompts = blocks
            .iter()
            .enumerate()
            .filter_map(|(i, b)| b.prompt_title().map(|_| i))
            .collect();
        Self {
            blocks,
            prompts,
            current: 0,
            focus: cx.focus_handle(),
            bounds: Bounds::default(),
            bands: Vec::new(),
            visible: Vec::new(),
            total: 0.,
            offset: 0.,
            flow: Flow::default(),
            last_frame: None,
            gesture: Gesture::Idle,
            selection: None,
        }
    }

    pub fn titles(&self) -> impl ExactSizeIterator<Item = SharedString> + '_ {
        self.prompts
            .iter()
            .map(|&i| self.blocks[i].prompt_title().expect("prompt index").clone())
    }

    fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus, cx);
    }

    fn height(&self) -> f32 {
        self.bounds.size.height.into()
    }

    fn limit(&self) -> f32 {
        (self.total - self.height()).max(0.)
    }

    fn gutter(width: f32) -> f32 {
        (width * 0.135)
            .clamp(56., 140.)
            .max((width - 740.) / 2. + 22.)
    }

    fn rail(&self) -> Bounds<Pixels> {
        let right = Self::gutter(self.bounds.size.width.into());
        Bounds::from_corners(
            point(self.bounds.right() - px(right), self.bounds.top()),
            self.bounds.bottom_right(),
        )
    }

    fn remeasure(
        &mut self,
        bounds: Bounds<Pixels>,
        width: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) {
        // Keep the first visible block anchored through a rewrap.
        let anchor = self
            .bands
            .iter()
            .enumerate()
            .rev()
            .find(|(_, b)| b.top <= self.offset)
            .map(|(i, b)| (i, self.offset - b.top));
        let at_end = self.limit() > 0. && self.offset >= self.limit() - 0.5;
        self.bounds = bounds;
        self.bands.clear();
        let mut bottom = 0.;
        for block in &self.blocks {
            let (mut el, _) = block.element(width, 0..0);
            let size = el.layout_as_root(
                size(AvailableSpace::Definite(width), AvailableSpace::MinContent),
                window,
                cx,
            );
            let band = block.band(bottom, size.height.into());
            bottom = band.top + band.height;
            self.bands.push(band);
        }
        self.total = bottom + 64.;
        if at_end {
            self.offset = self.limit();
        } else if let Some((i, within)) = anchor {
            let band = &self.bands[i];
            self.offset = band.top + within.min(band.height);
        }
        self.offset = self.offset.min(self.limit());
        self.gesture = Gesture::Idle;
        self.last_frame = None;
    }

    fn prepare(
        &mut self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let w = f32::from(bounds.size.width);
        let width = px((w - Self::gutter(w) - (w * 0.075).min(94.)).clamp(1., 740.));
        if bounds.size != self.bounds.size || self.bands.is_empty() {
            self.remeasure(bounds, width, window, cx);
        }
        self.bounds = bounds;
        let reduced = reduce_motion(cx);
        let now = cx.background_executor().now();
        if let Gesture::Jump { from, to, start } = self.gesture {
            let t = (now.saturating_duration_since(start).as_secs_f32() / 0.46).min(1.);
            if t >= 1. || reduced {
                self.offset = to;
                self.gesture = Gesture::Idle;
            } else {
                self.offset = to + (from - to) * (1. + 4. * t) * (1. - t).powi(4);
            }
        }

        let mut dt = self.last_frame.replace(now).map_or(0., |last| {
            now.saturating_duration_since(last).as_secs_f32() * 1000.
        });
        if reduced || matches!(self.gesture, Gesture::Scrub { .. } | Gesture::Select) {
            dt = 0.;
        }
        let mouse = window.mouse_position();
        let height = self.height();
        let focus_y = if bounds.contains(&mouse) {
            f32::from(mouse.y - bounds.top())
        } else {
            height * 0.45
        };
        if self
            .flow
            .step(&self.bands, self.offset, height, focus_y, dt)
            || matches!(self.gesture, Gesture::Jump { .. })
        {
            window.request_animation_frame();
        }
        let current = if self.offset >= self.limit() && self.offset > 0. {
            self.prompts.len().saturating_sub(1)
        } else {
            self.prompts
                .partition_point(|&ix| self.bands[ix].top <= self.offset + height * 0.25)
                .saturating_sub(1)
        };
        if current != self.current {
            self.current = current;
            cx.emit(PromptChanged);
        }

        self.visible.clear();
        let left = self.rail().left() - width;
        let mut elements = Vec::new();
        for (i, band) in self.bands.iter().enumerate() {
            let y = band.top - self.offset + self.flow.shift(i);
            if y + band.height <= 0. || y >= height {
                continue;
            }
            let (mut element, layout) = self.blocks[i].element(width, self.selected_range(i));
            let origin = window.pixel_snap_point(point(left, bounds.top() + px(y)));
            element.prepaint_as_root(
                origin,
                size(AvailableSpace::Definite(width), AvailableSpace::MinContent),
                window,
                cx,
            );
            self.visible.push((i, layout));
            elements.push(element);
        }
        elements
    }

    pub fn jump(&mut self, prompt: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.focus(window, cx);
        if let Some(band) = self.prompts.get(prompt).and_then(|&i| self.bands.get(i)) {
            let to = (band.top - TOP).clamp(0., self.limit());
            self.gesture = Gesture::Jump {
                from: self.offset,
                to,
                start: cx.background_executor().now(),
            };
            cx.notify();
        }
    }

    fn scroll(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.gesture = Gesture::Idle;
        self.offset = (self.offset + delta).clamp(0., self.limit());
        cx.notify();
    }

    fn map_position(&self, mouse: Point<Pixels>) -> f32 {
        let track = (self.height() - 2. * MAP_INSET).max(1.);
        (f32::from(mouse.y - self.bounds.top()) - MAP_INSET) / track * self.total
    }

    fn map_hint(&self, mouse: Point<Pixels>) -> Option<Div> {
        if self.height() <= 2. * MAP_INSET
            || !self.bounds.contains(&mouse)
            || mouse.x < self.bounds.right() - px(MAP_WIDTH)
        {
            return None;
        }
        let at = self.map_position(mouse);
        let prompt = self
            .prompts
            .partition_point(|&i| self.bands[i].top <= at)
            .saturating_sub(1);
        let title = self.titles().nth(prompt)?;
        let y = f32::from(mouse.y - self.bounds.top()).clamp(MAP_INSET, self.height() - MAP_INSET);
        Some(
            div()
                .debug_selector(|| "map-hint".into())
                .absolute()
                .right(px(6.))
                .top(px(y - 14.))
                .h(px(28.))
                .flex()
                .items_center()
                .gap(px(10.))
                .child(
                    div()
                        .rounded(px(8.))
                        .px(px(10.))
                        .py(px(5.))
                        .bg(rgb(0x393547))
                        .text_size(px(12.))
                        .line_height(px(18.))
                        .child(title),
                )
                .child(div().h(px(2.)).w(px(31.)).bg(rgb(0xe5dcff))),
        )
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus(window, cx);
        if event.position.x >= self.bounds.right() - px(MAP_WIDTH) {
            let distance = self.map_position(event.position) - self.offset;
            let grab = if distance >= 0. && distance <= self.height() {
                distance
            } else {
                self.height() / 2.
            };
            self.gesture = Gesture::Scrub { grab };
            self.drag(event.position);
        } else {
            self.gesture = Gesture::Select;
            self.selection = self.caret_at(event.position).map(|p| (p, p));
        }
        cx.notify();
    }

    fn drag(&mut self, mouse: Point<Pixels>) {
        match self.gesture {
            Gesture::Scrub { grab } => {
                self.offset = (self.map_position(mouse) - grab).clamp(0., self.limit())
            }
            Gesture::Select => {
                if let (Some((anchor, _)), Some(end)) = (self.selection, self.caret_at(mouse)) {
                    self.selection = Some((anchor, end));
                }
            }
            _ => {}
        }
    }

    fn caret_at(&self, mouse: Point<Pixels>) -> Option<Caret> {
        let (block, layout) = self
            .visible
            .iter()
            .find(|(_, l)| mouse.y <= l.bounds().bottom())
            .or_else(|| self.visible.last())?;
        let byte = layout.index_for_position(mouse).unwrap_or_else(|i| i);
        Some(Caret {
            block: *block,
            byte,
        })
    }

    fn selected_range(&self, index: usize) -> Range<usize> {
        let Some((a, b)) = self.selection else {
            return 0..0;
        };
        let (start, end) = (a.min(b), a.max(b));
        if index < start.block || index > end.block {
            return 0..0;
        }
        let lo = if index == start.block { start.byte } else { 0 };
        let hi = if index == end.block {
            end.byte
        } else {
            self.blocks[index].body.len()
        };
        lo..hi
    }

    fn selected_text(&self) -> String {
        self.blocks
            .iter()
            .enumerate()
            .filter_map(|(i, b)| {
                let range = self.selected_range(i);
                (!range.is_empty()).then(|| &b.body[range])
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        let page = self.height() * 0.9;
        let primary = key.modifiers.platform || cfg!(target_os = "linux") && key.modifiers.control;
        match (primary, key.key.as_str()) {
            (true, "c") => {
                let text = self.selected_text();
                if !text.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
            }
            (true, "a") => {
                if let Some(last) = self.blocks.last() {
                    self.selection = Some((
                        Caret { block: 0, byte: 0 },
                        Caret {
                            block: self.blocks.len() - 1,
                            byte: last.body.len(),
                        },
                    ));
                    cx.notify();
                }
            }
            (_, "home") | (true, "up") => self.scroll(-self.offset, cx),
            (_, "end") | (true, "down") => self.scroll(self.limit() - self.offset, cx),
            (false, "pageup") => self.scroll(-page, cx),
            (false, "pagedown") => self.scroll(page, cx),
            (false, "up") => self.scroll(-24., cx),
            (false, "down") => self.scroll(24., cx),
            _ => return,
        }
        cx.stop_propagation();
    }
}

impl Render for Transcript {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let motion = cx.listener(|this, e: &MouseMoveEvent, _, cx| {
            if e.dragging() && matches!(this.gesture, Gesture::Select | Gesture::Scrub { .. }) {
                this.drag(e.position);
                cx.notify();
            }
        });
        let release = cx.listener(|this, _: &MouseUpEvent, _, cx| {
            if matches!(this.gesture, Gesture::Select | Gesture::Scrub { .. }) {
                this.gesture = Gesture::Idle;
                cx.notify();
            }
        });
        div()
            .id("transcript")
            .debug_selector(|| "transcript".into())
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .track_focus(&self.focus)
            .cursor(CursorStyle::IBeam)
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                this.scroll(-f32::from(event.delta.pixel_delta(px(22.)).y), cx);
            }))
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .child(
                canvas(
                    cx.processor(Self::prepare),
                    move |bounds, mut elements, window, cx| {
                        window.with_content_mask(Some(ContentMask { bounds }), |window| {
                            for element in &mut elements {
                                element.paint(window, cx);
                            }
                            let this = view.read(cx);
                            let mouse = window.mouse_position();
                            let hovered = bounds.contains(&mouse)
                                && mouse.x >= bounds.right() - px(MAP_WIDTH);
                            this.flow.paint(
                                &this.bands,
                                this.rail(),
                                this.offset,
                                this.total,
                                hovered && !reduce_motion(cx),
                                window,
                            );
                        });
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                            if phase == DispatchPhase::Capture {
                                motion(event, window, cx)
                            }
                        });
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                            if phase == DispatchPhase::Capture && event.button == MouseButton::Left
                            {
                                release(event, window, cx)
                            }
                        });
                    },
                )
                .size_full(),
            )
            .children(self.map_hint(window.mouse_position()))
            .child(
                div()
                    .id("map")
                    .debug_selector(|| "map".into())
                    .absolute()
                    .top_0()
                    .right_0()
                    .h_full()
                    .w(px(MAP_WIDTH))
                    .cursor(CursorStyle::ResizeUpDown)
                    .on_mouse_move(cx.listener(|_, _, _, cx| cx.notify()))
                    .on_hover(cx.listener(|_, _, _, cx| cx.notify())),
            )
    }
}

#[cfg(test)]
mod tests;
