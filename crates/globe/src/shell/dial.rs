//! Turn the rim like a rotary control or scrub the face vertically.
//! Dragging previews the texture without rewriting spaces.json on every move.
use super::Shell;
use crate::{
    theme::{Grain, Theme},
    ui,
};
use gpui::{prelude::*, *};
use std::f32::consts::PI;

const SWEEP: f32 = 1.5 * PI;

pub(super) struct Dial {
    focus: FocusHandle,
    bounds: Bounds<Pixels>,
    drag: Option<Drag>,
}

struct Drag {
    input: Input,
    value: f32,
}

enum Input {
    Face { origin: Point<Pixels>, initial: f32 },
    Rim { last_angle: f32 },
}

fn angle(d: Point<Pixels>) -> f32 {
    f32::from(d.x).atan2(-f32::from(d.y))
}

impl Dial {
    pub(super) fn new(cx: &mut App) -> Self {
        Self {
            focus: cx.focus_handle().tab_stop(true),
            bounds: Bounds::default(),
            drag: None,
        }
    }

    pub(super) fn preview(&self, mut theme: Theme) -> Theme {
        if let Some(drag) = &self.drag {
            theme.grain = Grain::new(drag.value.round() as u8);
        }
        theme
    }

    pub(super) fn cancel(&mut self) {
        self.drag = None;
    }

    fn begin(&mut self, point: Point<Pixels>, value: u8) {
        let delta = point - self.bounds.center();
        let fraction = f32::from(value);
        self.drag = Some(
            if f32::from(delta.x).hypot(f32::from(delta.y))
                < f32::from(self.bounds.size.width) * 0.3
            {
                Drag {
                    input: Input::Face {
                        origin: point,
                        initial: fraction,
                    },
                    value: fraction,
                }
            } else {
                let a = angle(delta);
                Drag {
                    input: Input::Rim { last_angle: a },
                    value: (50. + 100. * a / SWEEP).clamp(0., 100.),
                }
            },
        );
    }

    fn update(&mut self, point: Point<Pixels>) -> bool {
        let Some(drag) = &mut self.drag else {
            return false;
        };
        let prev = drag.value.round();
        drag.value = match &mut drag.input {
            Input::Face { origin, initial } => *initial + f32::from(origin.y - point.y) * 0.65,
            Input::Rim { last_angle } => {
                let d = point - self.bounds.center();
                if d.x.abs() + d.y.abs() < px(6.) {
                    return false;
                }
                let next = angle(d);
                // Unwrap at six o'clock so a turn through the gap cannot
                // jump from maximum to minimum.
                let diff = (next - *last_angle + PI).rem_euclid(2. * PI) - PI;
                *last_angle = next;
                drag.value + 100. * diff / SWEEP
            }
        }
        .clamp(0., 100.);
        prev != drag.value.round()
    }
}

impl Shell {
    fn change_grain(&mut self, amount: i16, cx: &mut Context<Self>) {
        self.dial.cancel();
        let mut theme = self.spaces[self.active].project.theme;
        theme.grain = Grain::new((i16::from(theme.grain.percent()) + amount).clamp(0, 100) as u8);
        self.set_theme(theme, cx);
    }

    fn dial_keys(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let step = if e.keystroke.modifiers.shift { 10 } else { 1 };
        let amount = match e.keystroke.key.as_str() {
            "up" | "right" => step,
            "down" | "left" => -step,
            "home" => -100,
            "end" => 100,
            "escape" if self.dial.drag.is_some() => {
                self.dial.cancel();
                cx.notify();
                cx.stop_propagation();
                return;
            }
            _ => return,
        };
        self.change_grain(amount, cx);
        cx.stop_propagation();
    }

    pub(super) fn dither_control(
        &self,
        theme: Theme,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let percent = theme.grain.percent();
        let tracking = self.dial.drag.is_some();
        let motion = cx.listener(|this, e: &MouseMoveEvent, _, cx| {
            if e.dragging() && this.dial.update(e.position) {
                cx.notify();
            }
        });
        let release = cx.listener(|this, e: &MouseUpEvent, _, cx| {
            if this.dial.drag.is_some() {
                this.dial.update(e.position);
                let changed = this.dial.preview(this.spaces[this.active].project.theme);
                this.dial.cancel();
                this.set_theme(changed, cx);
            }
        });
        let adjust = |amount| {
            let weak = cx.weak_entity();
            move |_: Option<&accesskit::ActionData>, _: &mut Window, cx: &mut App| {
                let _ = weak.update(cx, |this, cx| this.change_grain(amount, cx));
            }
        };
        let dial = div()
            .id("dither")
            .debug_selector(|| "dither".into())
            .track_focus(&self.dial.focus)
            .role(Role::Slider)
            .aria_label("Dither")
            .aria_value(format!("{percent}%"))
            .aria_min_numeric_value(0.)
            .aria_max_numeric_value(100.)
            .aria_numeric_value_step(1.)
            .aria_numeric_value(f64::from(percent))
            .on_a11y_action(AccessibleAction::Increment, adjust(1))
            .on_a11y_action(AccessibleAction::Decrement, adjust(-1))
            .border_2()
            .border_color(transparent_black())
            .focus_visible(|s| s.border_color(ui::ACCENT))
            .size(px(if compact { 76. } else { 94. }))
            .rounded_full()
            .cursor(if tracking {
                CursorStyle::ClosedHand
            } else {
                CursorStyle::OpenHand
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    if e.click_count == 2 {
                        this.dial.cancel();
                        this.set_theme(
                            Theme {
                                grain: Grain::default(),
                                ..theme
                            },
                            cx,
                        );
                    } else {
                        this.dial.begin(e.position, percent);
                        cx.notify();
                    }
                }),
            )
            .on_key_down(cx.listener(Self::dial_keys))
            .child(
                canvas(
                    cx.processor(|this, bounds, _, _| this.dial.bounds = bounds),
                    move |bounds, _, window, _| {
                        paint_dial(bounds, theme, tracking, window);
                        window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                            if phase == DispatchPhase::Capture {
                                motion(e, window, cx);
                            }
                        });
                        window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                            if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
                                release(e, window, cx);
                            }
                        });
                    },
                )
                .size_full(),
            );
        div()
            .mt(px(12.))
            .w_full()
            .flex()
            .items_center()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(div().font_weight(FontWeight::MEDIUM).child("Dither"))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(ui::MUTED)
                            .child(if compact {
                                "Drag to adjust"
                            } else {
                                "Drag it, or use the arrow keys · Double-click to reset"
                            }),
                    ),
            )
            .child(
                div()
                    .font_family(ui::code(cx))
                    .text_size(px(13.))
                    .text_color(ui::TEXT)
                    .child(format!("{percent}%")),
            )
            .child(dial)
    }
}

fn paint_dial(bounds: Bounds<Pixels>, theme: Theme, tracking: bool, window: &mut Window) {
    let c = bounds.center();
    let r = f32::from(bounds.size.width) * 0.5;
    let location = |t: f32, d: f32| {
        let (x, y) = ((t - 0.5) * SWEEP).sin_cos();
        c + point(px(x * d * r), px(-y * d * r))
    };
    let circle = |radius: f32| {
        let half = px(r * radius);
        Bounds::new(c - point(half, half), size(half * 2., half * 2.))
    };
    let value = f32::from(theme.grain.percent()) / 100.;
    let warm = Hsla::from(rgb(theme.top.colors().1));
    let cool = Hsla::from(rgb(theme.bottom.colors().1));
    let accent = warm.blend(cool.opacity(value));
    let body = circle(0.67);
    window.paint_drop_shadows(
        body,
        Corners::all(body.size.width / 2.),
        &[BoxShadow::new(px(0.), px(3.), rgba(0x0000009a).into()).blur_radius(px(5.))],
    );
    window.paint_quad(
        fill(
            body,
            linear_gradient(
                170.,
                linear_color_stop(rgb(0x777883), 0.),
                linear_color_stop(rgb(0x292930), 1.),
            ),
        )
        .corner_radii(body.size.width / 2.),
    );
    window.paint_quad(
        fill(
            circle(0.63),
            linear_gradient(
                170.,
                linear_color_stop(rgb(0x464650), 0.),
                linear_color_stop(rgb(0x25252e), 1.),
            ),
        )
        .corner_radii(px(r * 0.63)),
    );
    let mut marks = PathBuilder::stroke(px(1.1));
    for i in 0..=40 {
        let v = i as f32 / 40.;
        marks.move_to(location(v, if i % 5 == 0 { 0.79 } else { 0.87 }));
        marks.line_to(location(v, 0.94));
    }
    if let Ok(path) = marks.build() {
        window.paint_path(path, rgba(0xffffff5e));
    }
    if value > 0. {
        let mut arc = PathBuilder::stroke(px(2.4));
        arc.move_to(location(0., 0.745));
        let steps = (value * 80.).ceil() as u8;
        for i in 1..=steps {
            arc.line_to(location(value * f32::from(i) / f32::from(steps), 0.745));
        }
        if let Ok(path) = arc.build() {
            window.paint_path(
                path,
                linear_gradient(
                    90.,
                    linear_color_stop(warm, 0.),
                    linear_color_stop(accent, 1.),
                ),
            );
        }
    }
    let mut needle = PathBuilder::stroke(px(2.6));
    needle.move_to(location(value, 0.29));
    needle.line_to(location(value, 0.56));
    if let Ok(path) = needle.build() {
        window.paint_path(path, if tracking { white() } else { accent });
    }
}
