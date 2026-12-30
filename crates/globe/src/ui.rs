//! What every view shares: named colours, the code font and one button.
//!
//! Colours have names for what they are for, such as [`MUTED`], and go wherever
//! GPUI takes a colour: `.text_color(ui::MUTED)`. They follow Increase Contrast,
//! which a colour written as a number can't. The roles from [`STRONG`] to
//! [`GOOD`] are for the solid card. Text on the space's colours takes the three
//! that start with `SIDE`.
use crate::{
    glyph::Glyph,
    press::{self, Subject},
    theme::{
        Theme,
        appearance::{BUILT_INS, Colors, Tone},
        paint::{Paint, Role as ColorRole},
    },
};
use gpui::{prelude::*, *};
use gpui_component::ActiveTheme;
use std::{
    cell::{Cell, RefCell},
    panic::Location,
    path::Path,
    rc::Rc,
};

pub(crate) use crate::text_size::{pt, reading};

pub(crate) async fn prompt_choice<E>(
    answer: impl Future<Output = Result<usize, E>>,
    cx: &AsyncWindowContext,
) -> Option<usize> {
    let choice = answer.await.ok()?;
    // AppKit completes the sheet before GPUI dispatches the parent's activation.
    // Recheck the original window and chat after that event, even for approval.
    cx.foreground_executor()
        .spawn(async move { Some(choice) })
        .await
}

/// A colour by what it is for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Shade {
    /// As RGBA, then the same with Increase Contrast on.
    Fixed(u32, u32),
    Themed(ColorRole, u32, u32),
    /// A translucent layer drawn with the foreground color.
    Overlay(u32, u32),
    /// The bright colour of the space, this opaque, under the second colour.
    Space(f32, u32),
}

/// Titles, and text that has to be read.
pub(crate) const STRONG: Shade = Shade::Themed(ColorRole::Strong, 0xf4f4f5ff, 0xffffffff);
/// Everything else that is text.
pub(crate) const TEXT: Shade = Shade::Themed(ColorRole::Text, 0xe2e2e5ff, 0xffffffff);
/// Explanations, paths and other text beside what matters.
pub(crate) const MUTED: Shade = Shade::Themed(ColorRole::Muted, 0xa6a6adff, 0xe4e2ecff);
/// Text that may be overlooked, and what can't be pressed now.
pub(crate) const FAINT: Shade = Shade::Themed(ColorRole::Faint, 0x939399ff, 0xc8c5d2ff);

/// The card that holds a page.
pub(crate) const CARD: Shade = Shade::Themed(ColorRole::Card, 0x0c0c0eff, 0x0c0c0eff);
/// Lists, code and output, a little below the card.
pub(crate) const SUNKEN: Shade = Shade::Themed(ColorRole::Sunken, 0x09090bff, 0x101013ff);
/// Boxes on the card, such as the composer and a comment.
pub(crate) const RAISED: Shade = Shade::Themed(ColorRole::Raised, 0x19191cff, 0x19191cff);
/// Lines between parts, and around boxes.
pub(crate) const BORDER: Shade = Shade::Overlay(0xffffff1e, 0xffffff80);
/// Behind the row under the pointer, unless it is selected.
pub(crate) const HOVER: Shade = Shade::Overlay(0xffffff12, 0xffffff24);
/// Behind the selected row or tab.
pub(crate) const SELECTED: Shade = Shade::Space(0.15, 0);

/// The space's own colour, for the main action and for marks. Text on it is
/// [`ON_ACCENT`]. Sentences and names don't take it, because in some spaces it
/// is close to [`DANGER`] or [`WARNING`].
pub(crate) const ACCENT: Shade = Shade::Space(1., 0);
pub(crate) const ON_ACCENT: Shade = Shade::Themed(ColorRole::OnAccent, 0x17171cff, 0x000000ff);
/// Behind what the user said.
pub(crate) const BUBBLE: Shade = Shade::Themed(ColorRole::Bubble, 0x222225ff, 0x36363aff);
/// Around what waits for an answer.
pub(crate) const ASKS: Shade = Shade::Space(0.45, 0);
/// Errors, and what removes or ends something.
pub(crate) const DANGER: Shade = Shade::Themed(ColorRole::Danger, 0xffafa8ff, 0xffd2ceff);
/// What the user should know before going on.
pub(crate) const WARNING: Shade = Shade::Themed(ColorRole::Warning, 0xf0ce84ff, 0xffe0a0ff);
/// Done, added or signed in.
pub(crate) const GOOD: Shade = Shade::Themed(ColorRole::Good, 0x9fe3bdff, 0xc0f5d6ff);

/// Keep the signs as well as the colors so additions and removals are distinguishable.
pub(crate) const ADDED: Shade = Shade::Themed(ColorRole::Added, 0x9cc4ffff, 0xc6deffff);
pub(crate) const REMOVED: Shade = Shade::Themed(ColorRole::Removed, 0xffb87aff, 0xffd6b0ff);
/// Behind a whole line that was added or removed. The text on it is [`TEXT`].
pub(crate) const ADDED_LINE: Shade = Shade::Fixed(0x4a8dff3d, 0x4a8dff52);
pub(crate) const REMOVED_LINE: Shade = Shade::Fixed(0xff9a3d33, 0xff9a3d47);
/// Behind the words in it that differ, on top of the colour of the line.
pub(crate) const ADDED_WORDS: Shade = Shade::Fixed(0x4a8dff66, 0x4a8dff80);
pub(crate) const REMOVED_WORDS: Shade = Shade::Fixed(0xff9a3d42, 0xff9a3d52);
/// Behind a character that was written out because nobody could see it.
pub(crate) const ODD: Shade = Shade::Fixed(0xf0ce84ff, 0xffe0a0ff);
/// Behind words that a search found, and behind the ones it is at. The text on
/// them keeps its colour.
pub(crate) const FOUND: Shade = Shade::Fixed(0xf0ce8440, 0xf0ce8466);
pub(crate) const FOUND_HERE: Shade = Shade::Themed(ColorRole::FoundHere, 0x9a5b00ff, 0x8a4b00ff);
/// Whatever floats over a page: menus, pickers, the command bar and tooltips. Lighter than
/// the page, because light falls on what is nearer.
pub(crate) const FLOATING: Shade = Shade::Themed(ColorRole::Floating, 0x202023ff, 0x202023ff);
/// What a click opens, in text.
pub(crate) const LINK: Shade = Shade::Themed(ColorRole::Link, 0x8ebcffff, 0xbcd7ffff);
/// Words of a language, texts, numbers, types and calls in code. A comment is
/// [`FAINT`].
pub(crate) const CODE_WORD: Shade = Shade::Themed(ColorRole::CodeWord, 0xc9adffff, 0xdfceffff);
pub(crate) const CODE_TEXT: Shade = Shade::Themed(ColorRole::CodeText, 0xa9d8a0ff, 0xc8ecc1ff);
pub(crate) const CODE_NUMBER: Shade = Shade::Themed(ColorRole::CodeNumber, 0xf2bd8bff, 0xffd9b5ff);
pub(crate) const CODE_TYPE: Shade = Shade::Themed(ColorRole::CodeType, 0x86d3e0ff, 0xb3e9f2ff);
pub(crate) const CODE_CALL: Shade = Shade::Themed(ColorRole::CodeCall, 0x9fc3ffff, 0xc7dcffff);

/// Second lines, headings and shortcuts in the sidebar.
pub(crate) const SIDE_MUTED: Shade = Shade::Themed(ColorRole::SideMuted, 0xffffffc4, 0xffffffff);
/// No background of its own.
pub(crate) const NONE: Shade = Shade::Fixed(0x00000000, 0x00000000);
/// Behind the sidebar row under the pointer, unless it is selected.
pub(crate) const SIDE_HOVER: Shade = Shade::Overlay(0xffffff19, 0xffffff33);
pub(crate) const SIDEBAR: Shade = Shade::Themed(ColorRole::Sidebar, 0x111113ff, 0x101013ff);
pub(crate) const SIDE_SELECTED: Shade =
    Shade::Themed(ColorRole::SideSelected, 0x29292dff, 0x34343aff);

/// The line along the top of a pane. One height, so that lines meet in a split.
pub(crate) const HEADER: Pixels = px(44.);

impl From<Shade> for Rgba {
    fn from(shade: Shade) -> Self {
        let contrast = sight().contrast;
        PAINT.with_borrow(|paint| {
            let paint = paint.as_ref();
            let light = paint.is_some_and(|p| p.tone == Tone::Light);
            match shade {
                Shade::Fixed(usual, clear) => rgba(if contrast { clear } else { usual }),
                Shade::Themed(role, usual, clear) => paint.map_or_else(
                    || rgba(if contrast { clear } else { usual }),
                    |p| p.get(role),
                ),
                Shade::Overlay(usual, clear) => {
                    let value = if contrast { clear } else { usual };
                    rgba(if light { value & 255 } else { value })
                }
                Shade::Space(part, over) => {
                    let part = if contrast { part * 1.5 } else { part };
                    let over = if light && over != 0 {
                        over ^ 0xffffff00
                    } else {
                        over
                    };
                    paint
                        .map_or_else(|| PROJECT.get().1, |p| p.accent)
                        .blend(rgba(over))
                        .opacity(part.min(1.))
                }
            }
        })
    }
}

impl From<Shade> for Hsla {
    fn from(shade: Shade) -> Self {
        Rgba::from(shade).into()
    }
}

impl From<Shade> for Fill {
    fn from(shade: Shade) -> Self {
        Rgba::from(shade).into()
    }
}

/// What the system was asked to do for people who see less well.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Sight {
    /// Increase Contrast.
    pub contrast: bool,
    /// Reduce Transparency, which Increase Contrast turns on as well.
    pub opaque: bool,
}

// One thread draws every window. Colours are read there by helpers that have no
// context, so these aren't GPUI globals.
thread_local! {
    static SIGHT: Cell<Sight> = const { Cell::new(Sight { contrast: false, opaque: false }) };
    static PAINT: RefCell<Option<Paint>> = const { RefCell::new(None) };
    static PROJECT: Cell<(Theme, Rgba)> = {
        let project = Theme::for_space(0);
        Cell::new((project, project.palette().ink))
    };
}

/// The shell says which space is on screen before it draws.
pub(crate) fn enter(space: Theme) {
    let (project, _) = PROJECT.get();
    if project.top == space.top && project.bottom == space.bottom {
        return;
    }
    PROJECT.set((space, space.palette().ink));
    PAINT.with_borrow_mut(|paint| {
        if let Some(p) = paint
            && p.source.accent.is_none()
        {
            *p = preview_palette(p.tone, p.source);
        }
    });
}

pub(crate) fn preview_palette(tone: Tone, colors: Colors) -> Paint {
    Paint::new(tone, colors, PROJECT.get().0, sight().contrast)
}

pub(crate) fn set_palette(tone: Tone, colors: Colors) {
    let original = tone == Tone::Dark && colors == BUILT_INS[0].2;
    PAINT.replace((!original).then(|| preview_palette(tone, colors)));
}

pub(crate) fn text_font(cx: &App) -> SharedString {
    cx.theme().font_family.clone()
}

pub(crate) fn sight() -> Sight {
    SIGHT.get()
}

/// Asks the system again. True if the windows need to be drawn again.
pub(crate) fn look_again() -> bool {
    #[cfg(all(target_os = "macos", not(test)))]
    let now = {
        let system = objc2_app_kit::NSWorkspace::sharedWorkspace();
        Sight {
            contrast: system.accessibilityDisplayShouldIncreaseContrast(),
            opaque: system.accessibilityDisplayShouldReduceTransparency(),
        }
    };
    // Headless windows keep what a test set. On Linux GPUI has no way to ask.
    #[cfg(not(all(target_os = "macos", not(test))))]
    let now = sight();
    SIGHT.replace(now) != now
}

/// The theme's font for code, which is one that this computer has.
pub(crate) fn code(cx: &App) -> SharedString {
    cx.theme().mono_font_family.clone()
}

/// Moves what scrolls by this much, down if it is more than zero, and no further
/// than its ends. Returns whether it is longer than its place.
pub(crate) fn page(scroll: &ScrollHandle, by: Pixels) -> bool {
    let end = scroll.max_offset().y;
    let offset = scroll.offset();
    scroll.set_offset(point(offset.x, (offset.y - by).clamp(-end, px(0.))));
    end > px(0.)
}

/// A path as people write it, with `~` for their home folder. Its end tells it
/// apart from others, so a line that is too short should cut the start.
pub(crate) fn path(path: &Path) -> String {
    match dirs::home_dir().and_then(|home| path.strip_prefix(home).ok().map(Path::to_owned)) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Plain,
    Main,
    Danger,
    Quiet,
}

/// Words that a screen reader finds. Plain text on its own has no place there.
pub(crate) fn said(id: &'static str, role: Role, text: &str) -> Stateful<Div> {
    div().id(id).role(role).aria_label(text.to_owned())
}

/// A push button. Every view uses this one.
///
/// ```ignore
/// ui::button("git-commit", "Commit staged")
///     .main()
///     .when(!staged, |button| button.off("Stage a file first"))
///     .acts_on(Serial(self.revision))
///     .on_click(cx.listener(|this, _, window, cx| this.commit(window, cx)))
/// ```
///
/// - The id is also the debug selector. `("remove", 2)` becomes `remove-2`.
/// - The title is what a screen reader says. [`Button::name`] says more.
/// - [`Button::main`] is the one thing a page is for, [`Button::danger`] removes
///   or ends something, and [`Button::quiet`] is a way out beside other buttons.
/// - [`Button::off`] dims it and takes the reason, which is its tooltip. It can't
///   be clicked then, so keep the `on_click`.
/// - [`Button::acts_on`] names what a click acts on, as in [`crate::press`].
/// - Styles you add win over its own. Use them for layout, such as `.w_full()`
///   or `.ml_auto()`, and leave the colours to the kinds.
/// - `.child(…)` replaces the title on screen, not for a screen reader.
///
/// Tab reaches it, Enter and Space press it, and only then does it take the
/// focus. A click leaves the focus where it was, so someone who writes a message
/// and presses a button can go on writing.
#[derive(IntoElement)]
#[must_use]
pub(crate) struct Button {
    id: ElementId,
    title: SharedString,
    name: Option<SharedString>,
    tip: Option<SharedString>,
    off: Option<SharedString>,
    kind: Kind,
    small: bool,
    selected: Option<bool>,
    /// It is a switch, and whether it is on.
    switched: Option<bool>,
    icon: Option<Glyph>,
    children: Vec<AnyElement>,
    click: Option<Click>,
    style: StyleRefinement,
}

type Act = Rc<dyn Fn(&mut Window, &mut App)>;

struct Click {
    /// The part of the id that says what the click acts on.
    key: SharedString,
    act: Act,
}

pub(crate) fn button(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Button {
    Button {
        id: id.into(),
        title: title.into(),
        name: None,
        tip: None,
        off: None,
        kind: Kind::Plain,
        small: false,
        selected: None,
        switched: None,
        icon: None,
        children: Vec::new(),
        click: None,
        style: StyleRefinement::default(),
    }
}

impl Button {
    /// The one thing a page is for.
    pub fn main(mut self) -> Self {
        self.kind = Kind::Main;
        self
    }

    /// Removes, ends or throws away something.
    pub fn danger(mut self) -> Self {
        self.kind = Kind::Danger;
        self
    }

    /// Has no background until the pointer is on it.
    pub fn quiet(mut self) -> Self {
        self.kind = Kind::Quiet;
        self
    }

    /// For bars and rows.
    pub fn small(mut self) -> Self {
        self.small = true;
        self
    }

    /// Shows an icon in place of the title, which becomes the tooltip.
    pub fn icon(mut self, icon: Glyph) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Marks the button of what is on screen now, such as a tab.
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = Some(selected);
        self
    }

    /// What a screen reader says when the title needs more, as in "Remove bakery".
    pub fn name(mut self, name: impl Into<SharedString>) -> Self {
        self.name = Some(name.into());
        self
    }

    pub fn tip(mut self, tip: impl Into<SharedString>) -> Self {
        self.tip = Some(tip.into());
        self
    }

    /// It can't be pressed now, and why, in words that name the next step.
    pub fn off(mut self, why: impl Into<SharedString>) -> Self {
        self.off = Some(why.into());
        self
    }

    /// Says what a click acts on. `on_click` comes next.
    #[track_caller]
    pub fn acts_on<S: Subject>(self, subject: S) -> Target<S> {
        Target {
            key: press::key(&subject, Location::caller()),
            button: self,
            subject,
        }
    }
}

/// A button that knows what a click on it acts on.
#[must_use]
pub(crate) struct Target<S> {
    button: Button,
    key: SharedString,
    subject: S,
}

impl<S: Subject> Target<S> {
    /// Calls `act` with the subject, as [`press::Target::on_click`] does.
    pub fn on_click(self, act: impl Fn(&S, &mut Window, &mut App) + 'static) -> Button {
        let Self {
            mut button,
            key,
            subject,
        } = self;
        button.click = Some(Click {
            key,
            act: Rc::new(move |window, cx| act(&subject, window, cx)),
        });
        button
    }
}

impl Styled for Button {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl ParentElement for Button {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for Button {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // Under the plain id, so that the focus stays when the subject changes.
        let focus = (self.id.clone(), "focus");
        let focus = window.use_keyed_state(focus, cx, |_, cx| cx.focus_handle().tab_stop(true));
        let focus = focus.read(cx).clone();
        let ringed = focus.is_focused(window) && window.last_input_was_keyboard();

        let ready = self.off.is_none();
        let (rest, hover, pressed) = match self.kind {
            _ if !ready => (Shade::Overlay(0xffffff0a, 0xffffff14), HOVER, HOVER),
            _ if self.switched == Some(false) => (
                Shade::Overlay(0xffffff2e, 0xffffff60),
                Shade::Overlay(0xffffff45, 0xffffff78),
                Shade::Overlay(0xffffff20, 0xffffff48),
            ),
            _ if self.switched == Some(true) => (
                ACCENT,
                Shade::Space(1., 0xffffff58),
                Shade::Space(1., 0x00000028),
            ),
            _ if self.selected == Some(true) => {
                // Stronger than a row, because the buttons beside it have a ground too.
                let on = Shade::Space(0.25, 0);
                (on, on, on)
            }
            Kind::Plain => (
                Shade::Overlay(0xffffff12, 0xffffff1f),
                Shade::Overlay(0xffffff24, 0xffffff3d),
                Shade::Overlay(0xffffff0b, 0xffffff14),
            ),
            Kind::Main => (
                ACCENT,
                Shade::Space(1., 0xffffff58),
                Shade::Space(1., 0x00000028),
            ),
            Kind::Danger => (
                Shade::Fixed(0xff8f8626, 0xff8f8640),
                Shade::Fixed(0xff8f8640, 0xff8f8666),
                Shade::Fixed(0xff8f8618, 0xff8f8626),
            ),
            Kind::Quiet => (
                NONE,
                Shade::Overlay(0xffffff18, 0xffffff30),
                Shade::Overlay(0xffffff0b, 0xffffff14),
            ),
        };
        let ink = match self.kind {
            _ if !ready => FAINT,
            Kind::Main => ON_ACCENT,
            Kind::Danger => DANGER,
            Kind::Plain | Kind::Quiet => STRONG,
        };
        let (height, side, radius, size) = match self.small {
            _ if self.switched.is_some() => (24., 3., 12., 13.),
            true => (25., 8., 7., 12.),
            false => (30., 12., 8., 13.),
        };

        // A page can give the selected one another ground, which stays under the pointer too.
        let still = self.selected == Some(true) && self.style.background.is_some();
        let selector = self.id.to_string();
        // A tooltip that only repeats the title would cover the button for nothing.
        let tip = self.off.clone().or(self.tip);
        let tip = tip.or_else(|| self.icon.is_some().then(|| self.title.clone()));
        let click = self.click.filter(|_| ready);
        let id = match &click {
            Some(click) => (self.id, click.key.clone()).into(),
            None => self.id,
        };
        let mut body = div()
            .id(id)
            .debug_selector(move || selector)
            .role(match self.switched {
                Some(_) => Role::Switch,
                None => Role::Button,
            })
            .when_some(self.switched, |s, on| s.aria_toggled(on.into()))
            .aria_label(self.name.unwrap_or_else(|| self.title.clone()))
            .when_some(self.off, |s, why| s.aria_description(why))
            .when_some(self.selected, |s, selected| s.aria_selected(selected))
            .when_some(tip, |s, tip| s.tooltip(Tip::view(tip)))
            .track_focus(&focus)
            // Otherwise GPUI would give it the focus, and the composer lose it.
            .on_any_mouse_down(|_, window, _| window.prevent_default())
            // A double click on a header makes the window larger.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            // The page may have its own use for Enter.
            .on_key_down(|event, _, cx| {
                let key = &event.keystroke;
                if matches!(key.key.as_str(), "enter" | "space") && !key.modifiers.modified() {
                    cx.stop_propagation();
                }
            })
            .relative()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .h(pt(height))
            // One of them is the border.
            .px(pt(side - 1.))
            .rounded(px(radius))
            .border_1()
            .border_color(Shade::Overlay(0x00000000, 0xffffffa0))
            .whitespace_nowrap()
            .text_size(pt(size))
            .font_weight(FontWeight::MEDIUM)
            .text_color(ink)
            .bg(rest)
            .when(ready, |s| {
                s.cursor_pointer().when(!still, |s| {
                    s.hover(move |s| s.bg(hover)).active(move |s| s.bg(pressed))
                })
            })
            .when(self.kind == Kind::Main, |s| {
                s.font_weight(FontWeight::SEMIBOLD)
            })
            .when(self.icon.is_some(), |s| s.w(pt(height)).px_0())
            .when(ringed, |s| s.child(ring(radius)));
        body = if !self.children.is_empty() {
            body.children(self.children)
        } else if let Some(icon) = self.icon {
            let ink = self.style.text.color.unwrap_or(ink.into());
            body.child(icon.draw(pt(16.), ink))
        } else {
            body.child(self.title)
        };
        body.style().refine(&self.style);
        #[expect(clippy::disallowed_methods, reason = "the subject is in the id")]
        body.when_some(click, |s, Click { act, .. }| {
            s.on_click(move |_, window, cx| act(window, cx))
        })
    }
}

/// Turns one thing on or off. Write its name beside it.
pub(crate) fn switch(id: &'static str, name: &'static str, on: bool) -> Button {
    let mut switch = button(id, name);
    switch.switched = Some(on);
    let knob = if on { ON_ACCENT } else { STRONG };
    let switch = match on {
        true => switch.justify_end(),
        false => switch.justify_start(),
    };
    // It stays this size when the text grows.
    switch
        .w(px(40.))
        .h(px(24.))
        .px(px(2.))
        .child(div().size(px(18.)).rounded_full().bg(knob))
}

/// Shows where the keyboard is, around an element that is `relative` and has a
/// border of one pixel.
pub(crate) fn ring(radius: f32) -> Div {
    div()
        .debug_selector(|| "focus-ring".into())
        .absolute()
        .inset(px(-4.))
        .rounded(px(radius + 3.))
        .border_2()
        .border_color(ACCENT)
}

/// The words that appear beside the pointer.
pub(crate) struct Tip(SharedString);

impl Tip {
    /// For `.tooltip(…)`.
    pub fn view(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView {
        let text = text.into();
        move |_, cx| cx.new(|_| Tip(text.clone())).into()
    }
}

impl Render for Tip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .debug_selector(|| "tip".into())
            .rounded(px(8.))
            .px(px(10.))
            .py(px(6.))
            .bg(FLOATING)
            .border_1()
            .border_color(BORDER)
            .max_w(px(320.))
            .text_color(STRONG)
            .font_family(text_font(cx))
            .text_size(px(12.))
            .child(self.0.clone())
    }
}

#[cfg(test)]
pub(crate) mod tests;
pub(crate) const BOARD_MENTION: Shade = Shade::Fixed(0xf0b2321c, 0xf0b23245);
pub(crate) const BOARD_AGENT: Shade = Shade::Fixed(0x325bc9ff, 0x2647a0ff);
pub(crate) const BOARD_NAME: Shade = Shade::Fixed(0xbccdffff, 0xe0e8ffff);
pub(crate) const BOARD_PILL: Shade = Shade::Fixed(0x3d6ae04d, 0x3d6ae075);
