use super::{CHANGED, Panel, Pick, Shell, State, TakeSnapshot};
use crate::{
    motion::reduce_motion,
    press::{Press, Serial},
    ui::{self, button},
};
use gpui::{prelude::*, *};
use gpui_component::input::Escape;
use std::time::Duration;

impl Shell {
    pub(in crate::shell) fn snapshots_view(
        &mut self,
        root: Div,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        self.prepare_snapshots(window, cx);
        let root = root
            .on_action(cx.listener(|shell, _: &TakeSnapshot, w, cx| shell.take_snapshot(w, cx)));
        if self
            .snapshots
            .state
            .draft()
            .is_some_and(|draft| !self.same_draft(draft, window, cx))
        {
            self.snapshot_notice(CHANGED, true, cx);
        }
        let serial = Serial(self.snapshots.serial);
        let (message, error, working) = match &self.snapshots.state {
            State::Idle => return root,
            State::Choosing { view, .. } => {
                let backdrop = div()
                    .id("dismiss-snapshot-picker")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .bg(rgba(0x07070c88))
                    .acts_on(serial)
                    .on_click(
                        cx.listener(|shell, _, w, cx| shell.pick_snapshot(&Pick::Cancel, w, cx)),
                    );
                return root.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(backdrop)
                        .child(
                            div()
                                .occlude()
                                .w(px(580.))
                                .h(px(360.))
                                .max_w(relative(0.92))
                                .max_h(relative(0.88))
                                .child(view.clone()),
                        ),
                );
            }
            State::Working { label, .. } => (*label, false, true),
            State::Notice { message, error, .. } => (*message, *error, false),
        };
        let status = ui::said(
            "snapshot-status",
            if error { Role::Alert } else { Role::Status },
            message,
        )
        .debug_selector(|| "snapshot-status".into())
        .absolute()
        .top(px(50.))
        .right(px(16.))
        .max_w((window.viewport_size().width - px(32.)).clamp(px(240.), px(440.)))
        .flex()
        .items_center()
        .gap(px(8.))
        .p(px(8.))
        .pl(px(12.))
        .rounded(px(12.))
        .border_1()
        .border_color(ui::BORDER)
        .bg(ui::RAISED)
        .shadow_md()
        .child(
            div()
                .min_w_0()
                .whitespace_normal()
                .text_size(ui::pt(13.))
                .text_color(if error { ui::WARNING } else { ui::STRONG })
                .child(message),
        )
        .when(
            error && self.panel.is_none() && self.question.is_none(),
            |s| {
                s.child(
                    button("snapshot-settings", "Settings")
                        .small()
                        .acts_on(serial)
                        .on_click(cx.listener(|s, _, w, cx| {
                            s.snapshots.state = State::Idle;
                            s.open_panel(Panel::Snapshots, w, cx);
                        })),
                )
            },
        )
        .child(
            button(
                "snapshot-dismiss",
                if working { "Cancel" } else { "Dismiss" },
            )
            .quiet()
            .small()
            .acts_on(serial)
            .on_click(cx.listener(|s, _, _, cx| {
                s.snapshots.state = State::Idle;
                cx.notify();
            })),
        );
        let settings = self.snapshots.preferences.settings;
        let feedback = !working && !error && !reduce_motion(cx);
        let root = root
            .when(working, |root| {
                root.capture_action(cx.listener(|s, _: &Escape, _, cx| {
                    s.snapshots.state = State::Idle;
                    cx.notify();
                    cx.stop_propagation();
                }))
            })
            .when(feedback && settings.flash, |root| {
                root.child(
                    div()
                        .absolute()
                        .inset_0()
                        .border_2()
                        .border_color(ui::ACCENT)
                        .with_animation(
                            ElementId::named_usize("snapshot-flash", serial.0),
                            Animation::new(Duration::from_millis(320)),
                            |frame, t| frame.opacity(1. - t),
                        ),
                )
            });
        if feedback && settings.animation {
            root.child(status.with_animation(
                ElementId::named_usize("snapshot-in", serial.0),
                Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()),
                |status, t| status.top(px(42. + 8. * t)).opacity(t),
            ))
        } else {
            root.child(status)
        }
    }
}
