//! What the agent may do without asking. The thread keeps it, and a change applies from the next prompt.
use super::{Changed, Chat, Picker, Provider};
use crate::{
    press::{Fixed, Press},
    shell::SpaceTip,
    theme::Accent,
};
use globe_core::runtime::Permissions;
use gpui::{prelude::*, *};
use gpui_component::menu::{PopupMenu, PopupMenuItem};

/// The width of the button without its label.
pub(super) const SMALL: Pixels = px(30.);
/// Space kept between the menu and the window's edge.
const MARGIN: Pixels = px(8.);
const WARNING: u32 = 0xffcc81;

const ASK: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><path d="M8 1.8l5 1.9v3.8c0 3.2-2.1 5.6-5 6.7-2.9-1.1-5-3.5-5-6.7V3.7z" fill="none" stroke="black" stroke-width="1.4" stroke-linejoin="round"/></svg>"##;
const REVIEW: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><path d="M8 1.8l5 1.9v3.8c0 3.2-2.1 5.6-5 6.7-2.9-1.1-5-3.5-5-6.7V3.7zM5.8 7.9l1.6 1.6 2.9-3.1" fill="none" stroke="black" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
const NEVER: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><path d="M5 2.9l3-1.1 5 1.9v3.8c0 1-.2 1.9-.6 2.7M10.9 12.3c-.8.8-1.8 1.5-2.9 1.9-2.9-1.1-5-3.5-5-6.7V4M2 2l12 12" fill="none" stroke="black" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
const CHOSEN: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><path d="M3.2 8.4l3.2 3.2 6.4-7" fill="none" stroke="black" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;

const CHOICES: [Permissions; 3] = [Permissions::Manual, Permissions::Auto, Permissions::Bypass];

fn name(permissions: Permissions) -> &'static str {
    match permissions {
        Permissions::Manual => "Manual",
        Permissions::Auto => "Auto",
        Permissions::Bypass => "Bypass permissions",
    }
}

fn detail(permissions: Permissions, provider: Provider) -> &'static str {
    match (permissions, provider) {
        (Permissions::Manual, Provider::Claude) => "Asks you before edits and most commands",
        (Permissions::Manual, Provider::Codex) => "Asks you before leaving its sandbox",
        (Permissions::Auto, Provider::Claude) => "Claude Code checks risky steps for you",
        (Permissions::Auto, Provider::Codex) => "Codex reviews its own requests for you",
        (Permissions::Bypass, _) => "Never asks, even outside this folder",
    }
}

fn mark(permissions: Permissions) -> Svg {
    let (icon, color) = match permissions {
        Permissions::Manual => (ASK, 0xbdb8cb),
        Permissions::Auto => (REVIEW, 0xbdb8cb),
        Permissions::Bypass => (NEVER, WARNING),
    };
    svg()
        .data(icon)
        .size(px(14.))
        .flex_shrink_0()
        .text_color(rgb(color))
}

impl Chat {
    /// A prompt on its way through the worktree check keeps what it was sent with.
    fn can_set_permissions(&self) -> bool {
        !self.archived() && self.checkout.preparing.is_none()
    }

    /// An agent keeps the permissions it started with, and can start a turn by itself. So one
    /// whose permissions aren't the button's ends as soon as it has no reply to finish.
    pub(super) fn retire_agent(&mut self) {
        let chosen = self.record.permissions;
        if !self.agent_active()
            && let Some(agent) = &self.agent
            && agent.settings.permissions != chosen
        {
            self.agent = None;
        }
    }

    /// The running reply's permissions, when the next prompt's are different.
    fn still_running_on(&self) -> Option<Permissions> {
        let agent = self.agent.as_ref().filter(|_| self.agent_active())?;
        let running = agent.settings.permissions;
        (running != self.record.permissions).then_some(running)
    }

    fn open_permissions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_set_permissions() {
            return;
        }
        let (current, provider) = (self.record.permissions, self.choice().provider);
        let chat = cx.entity().downgrade();
        let draft = self.draft(window, cx).focus_handle(cx);
        let room = window.viewport_size().width - MARGIN * 2.;
        let menu = PopupMenu::build(window, cx, |menu, _, _| {
            // Closing the menu gives the focus back.
            let menu = menu
                .action_context(draft)
                .accessibility_label("Permissions")
                .max_w(room);
            CHOICES.into_iter().fold(menu, |menu, choice| {
                let chat = chat.clone();
                let chosen = choice == current;
                // The menu's own check mark is an icon file, and Globe doesn't load those.
                let label = if chosen { ", selected" } else { "" };
                menu.item(
                    PopupMenuItem::element(move |_, cx| row(choice, provider, chosen, cx))
                        .accessibility_label(format!("{}{label}", name(choice)))
                        .on_click(move |_, _, cx| {
                            let _ = chat.update(cx, |chat, cx| chat.set_permissions(choice, cx));
                        }),
                )
            })
        });
        cx.subscribe(&menu, |this, menu, _: &DismissEvent, cx| {
            if matches!(&this.picker, Some(Picker::Permissions(open)) if *open == menu) {
                this.close_picker(cx);
            }
        })
        .detach();
        self.picker = Some(Picker::Permissions(menu));
        self.focus(window, cx);
        cx.notify();
    }

    fn set_permissions(&mut self, permissions: Permissions, cx: &mut Context<Self>) {
        if !self.can_set_permissions() || self.record.permissions == permissions {
            return;
        }
        self.record.permissions = permissions;
        // Queued prompts were written for the old ones.
        self.queue.paused = true;
        self.retire_agent();
        self.error = None;
        self.save(cx);
        cx.emit(Changed);
        cx.notify();
    }

    /// The button beside the model, which names what the next prompt runs with. It takes
    /// whether there is room for its label.
    pub(super) fn permissions_button(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl Fn(bool, &mut Window) -> Stateful<Div> + use<>> {
        if self.archived() {
            return None;
        }
        let permissions = self.record.permissions;
        let name = name(permissions);
        let running = self.still_running_on();
        let tip = SharedString::from(match running {
            Some(running) => format!(
                "This reply keeps {}. Stop it to end that",
                self::name(running)
            ),
            None => format!("{name}: {}", detail(permissions, self.choice().provider)),
        });
        let described = match running {
            Some(_) => format!("Permissions: {name}, from the next prompt"),
            None => format!("Permissions: {name}"),
        };
        let menu = match &self.picker {
            Some(Picker::Permissions(menu)) => Some(menu.clone()),
            _ => None,
        };
        let enabled = self.can_set_permissions();
        let chat = cx.entity();
        Some(move |labelled: bool, window: &mut Window| {
            let (tip, chat) = (tip.clone(), chat.clone());
            let next = running.map(|_| {
                div()
                    .debug_selector(|| "permissions-next".into())
                    .child(if labelled { "Next ·" } else { "Next" })
            });
            div()
                .id("choose-permissions")
                .debug_selector(|| "choose-permissions".into())
                .role(Role::Button)
                .aria_label(described.clone())
                .tooltip(move |_, cx| cx.new(|_| SpaceTip(tip.clone())).into())
                .relative()
                .flex_shrink_0()
                .h(px(30.))
                .min_w(SMALL)
                .flex()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .rounded_full()
                .text_size(px(13.))
                .text_color(rgb(if permissions == Permissions::Bypass {
                    WARNING
                } else {
                    0xbdb8cb
                }))
                .bg(rgba(if menu.is_some() {
                    0xffffff1a
                } else {
                    0xffffff0d
                }))
                .children(menu.as_ref().map(|menu| above(menu, window)))
                .child(mark(permissions))
                .when(labelled || next.is_some(), |button| {
                    button.pl(px(9.)).pr(px(11.))
                })
                .children(next)
                .when(labelled, |button| {
                    button.child(
                        div()
                            .debug_selector(|| "permissions-label".into())
                            .child(name),
                    )
                })
                .when(enabled, |button| {
                    button
                        .cursor_pointer()
                        .hover(|button| button.bg(rgba(0xffffff1a)))
                        .acts_on(Fixed)
                        .on_click(move |_, w, cx| {
                            chat.update(cx, |chat, cx| chat.open_permissions(w, cx));
                        })
                })
        })
    }
}

fn row(permissions: Permissions, provider: Provider, chosen: bool, cx: &App) -> Div {
    div()
        .debug_selector(move || format!("permissions-{permissions:?}").to_lowercase())
        .flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .gap(px(10.))
        .py(px(6.))
        .child(mark(permissions))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(name(permissions)),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(rgb(0xaaa7b7))
                        .child(detail(permissions, provider)),
                ),
        )
        .child(div().size(px(14.)).flex_shrink_0().when(chosen, |place| {
            let accent = cx.global::<Accent>().0;
            place.child(svg().data(CHOSEN).size(px(14.)).text_color(accent))
        }))
}

/// Opens `menu` above the element this is added to, which must be `relative`.
fn above(menu: &Entity<PopupMenu>, window: &Window) -> Div {
    let room = window.viewport_size();
    // The layer keeps the press that closes the menu from also reaching what is under it.
    let layer = anchored()
        .position(Point::default())
        .child(div().w(room.width).h(room.height).occlude());
    let menu = anchored()
        .anchor(Anchor::BottomLeft)
        .offset(point(px(0.), px(-8.)))
        .snap_to_window_with_margin(MARGIN)
        .child(
            div()
                .debug_selector(|| "permissions-menu".into())
                .child(menu.clone()),
        );
    div()
        .absolute()
        .top_0()
        .left_0()
        .child(deferred(div().child(layer).child(menu)).with_priority(1))
}
