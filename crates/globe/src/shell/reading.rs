//! Reading a thread without the pointer, and how large and how lively it is.
use super::Shell;
use crate::{
    glyph::{self, Glyph},
    live::Way,
    motion::Motion,
    press::Fixed,
    text_size::{LargerText, SmallerText, TextSize, UsualTextSize},
    ui::{self, button},
};
use gpui::{prelude::*, *};

actions!(
    reading,
    [
        Find,
        FindEverywhere,
        FindNext,
        FindPrevious,
        PageBack,
        PageOn,
        ToStart,
        ToEnd,
        EarlierPrompt,
        LaterPrompt
    ]
);

impl Shell {
    pub(super) fn reading_keys(mut root: Div, cx: &mut Context<Self>) -> Div {
        fn moves<A: Action>(root: Div, way: Way, cx: &mut Context<Shell>) -> Div {
            root.on_action(cx.listener(move |this, _: &A, w, cx| {
                let went = this
                    .chat_in_front(w, cx)
                    .is_some_and(|chat| chat.update(cx, |chat, cx| chat.go(way, w, cx)));
                // A tool that has the keyboard has its own use for the key.
                if !went {
                    cx.propagate();
                }
            }))
        }
        root = moves::<PageBack>(root, Way::Page(false), cx);
        root = moves::<PageOn>(root, Way::Page(true), cx);
        root = moves::<ToStart>(root, Way::Start, cx);
        root = moves::<ToEnd>(root, Way::End, cx);
        root = moves::<EarlierPrompt>(root, Way::Prompt(false), cx);
        root = moves::<LaterPrompt>(root, Way::Prompt(true), cx);
        root = moves::<FindNext>(root, Way::Match(true), cx);
        root = moves::<FindPrevious>(root, Way::Match(false), cx);
        root.on_action(cx.listener(|this, _: &Find, w, cx| {
            let found = this
                .chat_in_front(w, cx)
                .is_some_and(|chat| chat.update(cx, |chat, cx| chat.find(w, cx)));
            if !found {
                cx.propagate();
            }
        }))
    }

    /// These work wherever the user is, also in Settings.
    pub(super) fn text_size_keys(root: Div, cx: &mut Context<Self>) -> Div {
        root.on_action(cx.listener(|this, _: &LargerText, _, cx| {
            this.set_text_size(this.text_size.larger(), cx);
        }))
        .on_action(cx.listener(|this, _: &SmallerText, _, cx| {
            this.set_text_size(this.text_size.smaller(), cx);
        }))
        .on_action(cx.listener(|this, _: &UsualTextSize, _, cx| {
            this.set_text_size(Some(TextSize::default()), cx);
        }))
    }

    /// Nothing happens at the largest and the smallest size.
    fn set_text_size(&mut self, size: Option<TextSize>, cx: &mut Context<Self>) {
        let Some(size) = size.filter(|size| *size != self.text_size) else {
            return;
        };
        self.text_size = size;
        cx.set_global(size);
        self.save();
        cx.refresh_windows();
    }

    fn set_motion(&mut self, motion: Motion, cx: &mut Context<Self>) {
        self.motion = motion;
        motion.choose(cx);
        self.save();
        cx.refresh_windows();
    }

    pub(super) fn text_size_row(&self, cx: &mut Context<Self>) -> Div {
        let size = self.text_size;
        let step = |id: &'static str, icon: Glyph, name: &'static str| {
            button(id, name).icon(icon).w(px(34.))
        };
        let keys = |name: &str, action: &dyn Action| {
            format!("{name}  {}", super::shortcuts::label(action, cx))
        };
        let smaller = step("text-smaller", glyph::MINUS, "Smaller text")
            .tip(keys("Smaller text", &SmallerText));
        let larger =
            step("text-larger", glyph::PLUS, "Larger text").tip(keys("Larger text", &LargerText));
        row(
            "Text size",
            "For threads, the composer, code, Changes, Files and the terminal",
            div()
                .when(size != TextSize::default(), |controls| {
                    controls.child(
                        button("text-usual", "Reset")
                            .quiet()
                            .name("Usual text size")
                            .tip(keys("Usual text size", &UsualTextSize))
                            .acts_on(Fixed)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_text_size(Some(TextSize::default()), cx);
                            })),
                    )
                })
                .child(
                    smaller
                        .when(size.smaller().is_none(), |b| {
                            b.off("This is the smallest size")
                        })
                        .acts_on(Fixed)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_text_size(this.text_size.smaller(), cx);
                        })),
                )
                .child(
                    div()
                        .debug_selector(|| "text-size".into())
                        .w(px(48.))
                        .text_center()
                        .font_weight(FontWeight::MEDIUM)
                        .child(size.name()),
                )
                .child(
                    larger
                        .when(size.larger().is_none(), |b| {
                            b.off("This is the largest size")
                        })
                        .acts_on(Fixed)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_text_size(this.text_size.larger(), cx);
                        })),
                ),
        )
    }

    pub(super) fn motion_row(&self, cx: &mut Context<Self>) -> Div {
        let choice = |id: &'static str, title: &'static str, motion: Motion| {
            button(id, title)
                .selected(self.motion == motion)
                .acts_on(Fixed)
                .on_click(cx.listener(move |this, _, _, cx| this.set_motion(motion, cx)))
        };
        row(
            "Motion",
            "Reduced keeps everything still. Nothing is left out.",
            div()
                .child(choice(
                    "motion-system",
                    "Same as the system",
                    Motion::System,
                ))
                .child(choice("motion-reduced", "Reduced", Motion::Reduced)),
        )
    }
}

/// One setting, with its `controls` on the right, or below in a narrow window.
fn row(title: &'static str, says: &'static str, controls: Div) -> Div {
    div()
        .w_full()
        .mt(px(12.))
        .border_t_1()
        .border_color(ui::BORDER)
        .pt(px(14.))
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(10.))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(220.))
                .gap(px(4.))
                .child(div().font_weight(FontWeight::MEDIUM).child(title))
                .child(div().text_size(px(12.)).text_color(ui::MUTED).child(says)),
        )
        .child(controls.flex().flex_shrink_0().items_center().gap(px(6.)))
}
