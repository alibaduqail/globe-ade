//! Reuse a prompt, branch before it, or fork through a completed reply.
mod rewind;

use super::{Chat, resend::prompt};
use crate::{
    live::Message,
    press::Fixed,
    ui::{self, button},
    usage,
};
use globe_core::session::{BlockId, ItemContent, Turn};
use globe_engine::{
    branch::{Branch, No},
    thread::{Action, Thread},
};
use gpui::{prelude::*, *};
use gpui_component::menu::{PopupMenu, PopupMenuItem};

/// The shell makes the copy. A choice from a menu stays on the reply that
/// was visible when the menu opened, even if another one finishes.
#[derive(Clone, Copy)]
pub(crate) enum BranchOff {
    Before(usize),
    After(Reply),
}
impl EventEmitter<BranchOff> for Chat {}

#[derive(Clone, Copy)]
pub(crate) struct Reply {
    turn: usize,
    block: BlockId,
}

impl Reply {
    pub(super) fn last_text(turn: &Turn) -> Option<BlockId> {
        turn.items
            .iter()
            .rev()
            .find_map(|item| match &item.content {
                ItemContent::Text(text) if !text.trim().is_empty() => Some(item.block),
                _ => None,
            })
    }

    fn valid(self, thread: &Thread) -> bool {
        thread
            .record()
            .session
            .turns()
            .get(self.turn)
            .and_then(|turn| Self::last_text(turn))
            == Some(self.block)
    }
}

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
    pub(super) fn message_menu(
        chat: &WeakEntity<Self>,
        message: Message,
        menu: PopupMenu,
        cx: &App,
    ) -> PopupMenu {
        let Some(this) = chat.upgrade() else {
            return menu;
        };
        let this = this.read(cx);
        let turn = match message {
            Message::Prompt(turn) => turn,
            Message::Reply(block, selection) => {
                let menu = this.reply_menu(chat, block, menu);
                return this.side_reply_menu(chat, block, selection, menu);
            }
        };
        let again = {
            let chat = chat.clone();
            PopupMenuItem::new("Use again").on_click(move |_, window, cx| {
                let _ = chat.update(cx, |chat, cx| chat.use_again(turn, window, cx));
            })
        };
        let menu = menu.separator().item(again);
        let prompt_actions = |menu| {
            let menu = this.edit_prompt_menu(chat, turn, menu, cx);
            let text = this
                .thread
                .read(|t| t.record().session.turns().get(turn)?.prompt.clone());
            crate::shell::prompt_links::sent_message_menu(menu, text)
        };
        let from_here = match this.thread.read(|thread| thread.can_branch_off(turn)) {
            Err(No::NotHere | No::Saving) => return prompt_actions(menu),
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
            let _ = chat.update(cx, |_, cx| cx.emit(BranchOff::Before(turn)));
        }));
        let menu = prompt_actions(menu);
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

    fn reply_menu(&self, chat: &WeakEntity<Self>, block: BlockId, menu: PopupMenu) -> PopupMenu {
        // This lookup runs once on right click. Individual live rows only
        // carry a block ID and never scan the rest of the transcript.
        let point = self.thread.read(|thread| {
            let record = thread.record();
            let turn = record
                .session
                .turns()
                .iter()
                .rposition(|turn| Reply::last_text(turn) == Some(block))?;
            Some((
                Reply { turn, block },
                thread.can_fork_after(turn),
                record.worktree().is_some(),
            ))
        });
        let Some((reply, available, copy)) = point else {
            return menu;
        };
        let title = match (available, copy) {
            (Err(No::NotHere), _) => return menu,
            (Err(No::Saving), _) => {
                return menu
                    .item(PopupMenuItem::new("Saving files for this reply…").disabled(true));
            }
            (Err(No::NothingKept(_)), _) => {
                return menu.item(
                    PopupMenuItem::new("Fork unavailable · No saved files for this reply")
                        .disabled(true),
                );
            }
            (Ok(()), true) => "Fork from this response",
            (Ok(()), false) => "Fork from this response · Keep current files",
        };
        let chat = chat.clone();
        menu.item(
            PopupMenuItem::new(title)
                .disabled(self.branching)
                .on_click(move |_, _, cx| {
                    let _ = chat.update(cx, |this, cx| this.fork_reply(reply, cx));
                }),
        )
    }

    pub(crate) fn latest_fork(&self) -> Result<Reply, &'static str> {
        if self.branching {
            return Err("Wait for the new thread to open.");
        }
        self.thread.read(|thread| {
            let turn = thread
                .last_completed_reply()
                .ok_or("Wait for a completed reply before forking.")?;
            thread.can_fork_after(turn).map_err(|reason| match reason {
                No::NotHere => "Open the saved conversation to fork this reply.",
                No::Saving => "Wait for Globe to finish saving the files for this reply.",
                No::NothingKept(_) => "There’s no saved copy of the worktree after this reply.",
            })?;
            let block = Reply::last_text(&thread.record().session.turns()[turn])
                .ok_or("This reply has no text.")?;
            Ok(Reply { turn, block })
        })
    }

    pub(crate) fn fork_reply(&self, reply: Reply, cx: &mut Context<Self>) {
        if !self.branching {
            cx.emit(BranchOff::After(reply));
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
            true => {
                format!("Continues “{title}” in a new worktree with the files saved at that point.")
            }
            false => format!("Continues “{title}” with the current files in the project folder."),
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

    pub(crate) fn branch_off(&self, point: BranchOff, taken: &[String]) -> Option<Branch> {
        if self.branching {
            return None;
        }
        self.thread.read(|thread| match point {
            BranchOff::Before(turn) => thread.branch_off(turn, taken),
            BranchOff::After(reply) if reply.valid(thread) => thread.fork_after(reply.turn, taken),
            BranchOff::After(_) => None,
        })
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
