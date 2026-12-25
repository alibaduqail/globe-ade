use super::{
    ACCENT, ADDED, BUBBLE, CARD, CODE_CALL, CODE_NUMBER, CODE_TEXT, CODE_TYPE, CODE_WORD, DANGER,
    FAINT, GOOD, HOVER, LINK, MUTED, NONE, ON_ACCENT, RAISED, REMOVED, SELECTED, SIGHT, STRONG,
    SUNKEN, Shade, Sight, TEXT, WARNING, button, enter,
};
use crate::theme::{Grain, HUES, Theme};
use gpui::{
    AppContext, Context, Entity, Focusable, InteractiveElement, IntoElement, KeyDownEvent,
    KeyUpEvent, Keystroke, Modifiers, MouseButton, ParentElement, Render, Rgba, Styled,
    TestAppContext, VisualTestContext, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::{
    Root,
    input::{Input, InputState},
};

/// A field and a button, as in a page with a composer.
struct Page {
    field: Entity<InputState>,
    clicks: Vec<&'static str>,
    subject: &'static str,
    off: bool,
    entered: usize,
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .p(px(20.))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, _| {
                this.entered += usize::from(event.keystroke.key == "enter");
            }))
            .child(Input::new(&self.field))
            .child(
                button("remove", "Remove")
                    .name("Remove bakery")
                    .when(self.off, |button| button.off("Stop the reply first"))
                    .acts_on(self.subject)
                    .on_click(
                        cx.listener(|this, subject: &&'static str, _, _| {
                            this.clicks.push(*subject)
                        }),
                    ),
            )
    }
}

fn page(cx: &mut TestAppContext) -> (Entity<Page>, &mut VisualTestContext) {
    cx.update(crate::initialize);
    let (root, cx) = cx.add_window_view(|window, cx| {
        let page = cx.new(|cx| Page {
            field: cx.new(|cx| InputState::new(window, cx)),
            clicks: Vec::new(),
            subject: "bakery",
            off: false,
            entered: 0,
        });
        page.read(cx).field.focus_handle(cx).focus(window, cx);
        Root::new(page, window, cx)
    });
    let page = root.read_with(cx, |root, _| root.view().clone().downcast::<Page>());
    cx.run_until_parked();
    (page.expect("the page"), cx)
}

fn change(page: &Entity<Page>, cx: &mut VisualTestContext, change: impl FnOnce(&mut Page)) {
    page.update(cx, |page, cx| {
        change(page);
        cx.notify();
    });
    cx.run_until_parked();
}

#[gpui::test]
fn a_click_leaves_the_words_someone_types_where_they_were(cx: &mut TestAppContext) {
    let (page, cx) = page(cx);
    cx.simulate_input("Bake ");
    let button = cx.debug_bounds("remove").unwrap().center();
    for pressed in [MouseButton::Left, MouseButton::Right] {
        cx.simulate_mouse_down(button, pressed, Modifiers::default());
        cx.simulate_mouse_up(button, pressed, Modifiers::default());
    }
    cx.simulate_input("bread");
    page.read_with(cx, |page, cx| {
        assert_eq!(page.clicks, ["bakery"]);
        assert_eq!(page.field.read(cx).value(), "Bake bread");
    });
    assert!(cx.debug_bounds("focus-ring").is_none());
}

#[gpui::test]
fn the_keyboard_reaches_a_button_and_presses_it_alone(cx: &mut TestAppContext) {
    let (page, cx) = page(cx);
    cx.simulate_keystrokes("tab");
    assert!(cx.debug_bounds("focus-ring").is_some());
    for key in ["enter", "space"] {
        press(cx, key);
    }
    page.read_with(cx, |page, _| assert_eq!(page.clicks, ["bakery"; 2]));
    // The focus stays, though the button now means something else.
    change(&page, cx, |page| page.subject = "notes");
    press(cx, "enter");
    change(&page, cx, |page| page.off = true);
    press(cx, "enter");
    page.read_with(cx, |page, _| {
        assert_eq!(page.clicks, ["bakery", "bakery", "notes"]);
        assert_eq!(page.entered, 0, "the page must not hear the same key");
    });
}

fn press(cx: &mut VisualTestContext, key: &'static str) {
    cx.simulate_keystrokes(key);
    let keystroke = Keystroke::parse(key).unwrap();
    cx.simulate_event(KeyUpEvent { keystroke });
    cx.run_until_parked();
}

#[gpui::test]
fn a_dimmed_button_does_nothing_and_says_why(cx: &mut TestAppContext) {
    let (page, cx) = page(cx);
    change(&page, cx, |page| page.off = true);
    let button = cx.debug_bounds("remove").unwrap().center();
    cx.simulate_click(button, Modifiers::default());
    page.read_with(cx, |page, _| assert!(page.clicks.is_empty()));

    cx.simulate_accessibility_activation();
    change(&page, cx, |_| ());
    let tree = cx.update(|window, _| window.debug_a11y_tree_json().unwrap());
    for words in ["Button", "Remove bakery", "Stop the reply first"] {
        assert!(tree.contains(words), "{words}: {tree}");
    }
}

fn light(color: Rgba) -> f32 {
    let part = |c: f32| match c {
        c if c <= 0.04045 => c / 12.92,
        c => ((c + 0.055) / 1.055).powf(2.4),
    };
    0.2126 * part(color.r) + 0.7152 * part(color.g) + 0.0722 * part(color.b)
}

/// How far `text` stands out on `ground`, as WCAG counts it.
pub(crate) fn contrast(text: Rgba, ground: Rgba) -> f32 {
    let (text, ground) = (light(ground.blend(text)), light(ground));
    (text.max(ground) + 0.05) / (text.min(ground) + 0.05)
}

#[test]
fn text_is_readable_on_every_surface_in_every_space() {
    let spaces = HUES.into_iter().flat_map(|top| {
        HUES.map(|bottom| Theme {
            top,
            bottom,
            grain: Grain::default(),
        })
    });
    for (space, clear) in spaces.flat_map(|space| [(space, false), (space, true)]) {
        enter(space);
        SIGHT.set(Sight {
            contrast: clear,
            opaque: clear,
        });
        let least = if clear { 5. } else { 4.5 };
        let check = |text: Shade, ground: Rgba, of: Shade| {
            let contrast = contrast(text.into(), ground);
            assert!(
                contrast >= least,
                "{space:?} {text:?} on {of:?}: {contrast}"
            );
        };
        for surface in [CARD, SUNKEN, RAISED] {
            for tint in [NONE, HOVER, SELECTED] {
                let ground = Rgba::from(surface).blend(tint.into());
                for text in [STRONG, TEXT, MUTED, ACCENT, DANGER, WARNING, GOOD] {
                    check(text, ground, tint);
                }
            }
            check(FAINT, surface.into(), surface);
            let code = [CODE_WORD, CODE_TEXT, CODE_NUMBER, CODE_TYPE, CODE_CALL];
            for text in code.into_iter().chain([LINK, ADDED, REMOVED]) {
                check(text, surface.into(), surface);
            }
        }
        check(STRONG, Rgba::from(CARD).blend(BUBBLE.into()), BUBBLE);
        check(ON_ACCENT, ACCENT.into(), ACCENT);
    }
}
