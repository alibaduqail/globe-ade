//! What a right click on a prompt offers: to write it again here, or to go on from
//! there in a new thread.
use super::{Chat, resend::prompt};
use crate::{
    press::Fixed,
    ui::{self, button},
    usage,
};
use globe_engine::{
    branch::{Branch, No},
    thread::Action,
};
use gpui::{prelude::*, *};
use gpui_component::menu::{PopupMenu, PopupMenuItem};

/// The user wants a new thread that begins before this turn. The shell makes it.
pub(crate) struct BranchOff(pub usize);
impl EventEmitter<BranchOff> for Chat {}

/// The user wants to see the thread that this one was begun from.
pub(crate) struct OpenParent;
impl EventEmitter<OpenParent> for Chat {}

/// One of several tries is in the project, and these others can go.
pub(crate) struct SettleOthers(pub Vec<String>);
impl EventEmitter<SettleOthers> for Chat {}

/// The user comes from a page that can push the branch or make a pull request.
pub(crate) struct Published;
impl EventEmitter<Published> for Chat {}

/// This work is in the project, and the user wants to go on with that of another thread.
pub(crate) struct ReviewNext;
impl EventEmitter<ReviewNext> for Chat {}

impl Chat {
    /// Adds what can be done with the prompt of a turn.
    pub(super) fn prompt_menu(
        chat: &WeakEntity<Self>,
        turn: usize,
        menu: PopupMenu,
        cx: &App,
    ) -> PopupMenu {
        let Some(this) = chat.upgrade() else {
            return menu;
        };
        let this = this.read(cx);
        let again = {
            let chat = chat.clone();
            PopupMenuItem::new("Use again").on_click(move |_, window, cx| {
                let _ = chat.update(cx, |chat, cx| chat.use_again(turn, window, cx));
            })
        };
        let menu = menu.separator().item(again);
        let from_here = match this.thread.read(|thread| thread.can_branch_off(turn)) {
            Err(No::NotHere) => return menu,
            Err(No::NothingKept(why)) => {
                let why = why.unwrap_or_else(|| "Its files weren’t kept.".into());
                let why = why.trim_end_matches('.');
                PopupMenuItem::new(format!("New thread from here · {why}")).disabled(true)
            }
            Ok(()) => {
                // Without a copy, both threads work in the same folder.
                let copy = this.thread.read(|t| t.record().worktree().is_some());
                let title = match copy {
                    true => "New thread from here",
                    false => "New thread from here · Your files stay as they are now",
                };
                PopupMenuItem::new(title).disabled(this.branching)
            }
        };
        let chat = chat.clone();
        let menu = menu.item(from_here.on_click(move |_, _, cx| {
            let _ = chat.update(cx, |_, cx| cx.emit(BranchOff(turn)));
        }));
        let sent = this.thread.read(|thread| {
            let from = thread.record().sources.get(&turn);
            from.and_then(|from| from.at_ms)
        });
        match sent.and_then(|at| usage::past(at, cx)) {
            Some(at) => {
                let sent = PopupMenuItem::new(format!("Sent {at}")).disabled(true);
                menu.separator().item(sent)
            }
            None => menu,
        }
    }

    /// What the user finds in a thread that was begun from another one, until the first
    /// message of its own.
    pub(super) fn begun_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        if !self.thread.read(|thread| thread.record().only_inherited()) || self.thread.busy() {
            return None;
        }
        let title = self.begun_from()?;
        let copy = self
            .thread
            .read(|thread| thread.record().worktree().is_some());
        let says = match copy {
            true => format!(
                "Goes on from “{title}”, with a copy of your files as they were before this message."
            ),
            false => format!(
                "Goes on from “{title}”. Your files stay as they are now, because that thread had no copy of its own."
            ),
        };
        Some(
            div()
                .debug_selector(|| "begun-bar".into())
                .flex()
                .flex_wrap()
                .flex_shrink_0()
                .items_center()
                .gap(px(6.))
                .text_size(ui::pt(12.))
                .text_color(ui::MUTED)
                .child(
                    ui::said("begun-says", Role::Label, &says)
                        .min_w(ui::pt(200.))
                        .flex_1()
                        .child(says.clone()),
                )
                .child(
                    button("open-parent", "Open that thread")
                        .small()
                        .acts_on(Fixed)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(OpenParent))),
                ),
        )
    }

    /// Puts an earlier prompt in the composer, before anything typed since.
    fn use_again(&mut self, turn: usize, window: &mut Window, cx: &mut Context<Self>) {
        let earlier = self
            .thread
            .read(|thread| prompt(thread.record().session.turns().get(turn)?));
        if let Some(earlier) = earlier {
            self.give_back(earlier, window, cx);
            self.focus_draft(window, cx);
        }
    }

    /// See [`globe_engine::thread::Thread::branch_off`].
    pub(crate) fn branch_off(&self, turn: usize, taken: &[String]) -> Option<Branch> {
        self.thread.read(|thread| thread.branch_off(turn, taken))
    }

    /// Says that a new thread is being made from this one.
    pub(crate) fn start_branching(&mut self, cx: &mut Context<Self>) {
        self.branching = true;
        cx.notify();
    }

    pub(crate) fn finish_branching(&mut self, failed: Option<String>, cx: &mut Context<Self>) {
        self.branching = false;
        if let Some(why) = failed {
            let _ = self.thread.desk(Action::Report(why));
        }
        cx.notify();
    }
}
