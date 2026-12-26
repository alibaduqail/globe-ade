//! What a right click on a prompt offers: to write it again here, or to go on from
//! there in a new thread.
use super::{Chat, resend::prompt};
use globe_engine::{
    branch::{Branch, No},
    thread::Action,
};
use gpui::*;
use gpui_component::menu::{PopupMenu, PopupMenuItem};

/// The user wants a new thread that begins before this turn. The shell makes it.
pub(crate) struct BranchOff(pub usize);
impl EventEmitter<BranchOff> for Chat {}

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
            Err(No::NothingKept) => {
                PopupMenuItem::new("New thread from here (its files weren’t kept)").disabled(true)
            }
            Ok(()) => PopupMenuItem::new("New thread from here").disabled(this.branching),
        };
        let chat = chat.clone();
        menu.item(from_here.on_click(move |_, _, cx| {
            let _ = chat.update(cx, |_, cx| cx.emit(BranchOff(turn)));
        }))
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
    pub(crate) fn branch_off(&self, turn: usize, name: String) -> Option<Branch> {
        self.thread.read(|thread| thread.branch_off(turn, name))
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
