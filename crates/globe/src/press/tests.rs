use super::{Fixed, Press, Serial, Subject};
use crate::ui::button;
use gpui::{
    Context, InteractiveElement, IntoElement, Modifiers, MouseButton, ParentElement, Render,
    Styled, TestAppContext, VisualTestContext, Window, div, px,
};

/// Every button fills the window, so a replacement is always under the pointer.
struct Panel {
    kind: Kind,
    name: &'static str,
    pressed: Vec<String>,
}

#[derive(Clone, Copy)]
enum Kind {
    Named,
    Shared,
    Start,
    Cancel,
    Always,
}

impl Render for Panel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let act = cx.listener(|this, name: &&str, _, _| this.pressed.push(name.to_string()));
        let fill = div().id("button").size_full();
        match self.kind {
            Kind::Named => fill.acts_on(self.name).on_click(act).into_any_element(),
            Kind::Shared => div()
                .size_full()
                .child(
                    button("button", "")
                        .size_full()
                        .acts_on(self.name)
                        .on_click(act),
                )
                .into_any_element(),
            Kind::Start => fill
                .acts_on(Fixed)
                .on_click(cx.listener(|this, _, _, _| this.pressed.push("start".into())))
                .into_any_element(),
            Kind::Cancel => fill
                .acts_on(Fixed)
                .on_click(cx.listener(|this, _, _, _| this.pressed.push("cancel".into())))
                .into_any_element(),
            Kind::Always => fill
                .acts_on(Fixed)
                .on_click(cx.listener(|this, _, _, _| this.pressed.push(this.name.into())))
                .into_any_element(),
        }
    }
}

/// Presses the first button, replaces it, and lets go. Returns what that did,
/// then what a whole click on the replacement does.
fn replace(
    cx: &mut TestAppContext,
    from: (Kind, &'static str),
    to: (Kind, &'static str),
) -> [Vec<String>; 2] {
    cx.update(crate::initialize);
    let (panel, cx) = cx.add_window_view(|_, _| Panel {
        kind: from.0,
        name: from.1,
        pressed: Vec::new(),
    });
    let at = gpui::point(px(20.), px(20.));
    let taken =
        |cx: &mut VisualTestContext| panel.update(cx, |p, _| std::mem::take(&mut p.pressed));
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
    panel.update(cx, |p, cx| {
        (p.kind, p.name) = to;
        cx.notify();
    });
    cx.run_until_parked();
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
    let released = taken(cx);
    cx.simulate_click(at, Modifiers::default());
    [released, taken(cx)]
}

#[gpui::test]
fn a_release_never_acts_on_a_replacement(cx: &mut TestAppContext) {
    for kind in [Kind::Named, Kind::Shared] {
        let [released, clicked] = replace(cx, (kind, "a"), (kind, "b"));
        assert!(released.is_empty());
        assert_eq!(clicked, ["b"]);
        let [released, _] = replace(cx, (kind, "a"), (kind, "a"));
        assert_eq!(released, ["a"]);
    }
}

#[gpui::test]
fn buttons_that_share_a_name_are_still_different_buttons(cx: &mut TestAppContext) {
    let [released, clicked] = replace(cx, (Kind::Cancel, ""), (Kind::Start, ""));
    assert!(released.is_empty());
    assert_eq!(clicked, ["start"]);
}

#[gpui::test]
fn a_fixed_button_works_while_the_screen_changes(cx: &mut TestAppContext) {
    let [released, _] = replace(cx, (Kind::Always, "a"), (Kind::Always, "b"));
    assert_eq!(released, ["b"]);
}

/// Compiles only while a position can't be a [`Subject`]. If this breaks, take
/// out the `impl` that was added, and name what the element shows instead.
#[test]
fn a_position_is_not_a_subject() {
    trait Ambiguous<A> {
        fn check(&self) {}
    }
    impl<T> Ambiguous<()> for T {}
    impl<T: Subject> Ambiguous<Serial> for T {}
    0_usize.check();
}
