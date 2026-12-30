//! Composer shortcuts act on the focused chat, including the right side of a split.
use super::{Page, Shell, answer_keys::ChatWindow};
use gpui::{prelude::*, *};

actions!(
    globe,
    [ChooseModel, ChoosePermissions, ToggleWorkspace, TogglePlan]
);

impl Shell {
    pub(super) fn control_bindings(&self, root: Div, cx: &Context<Self>) -> Div {
        if self.panel.is_some() || self.overlaid() || self.spaces[self.active].page != Page::Chat {
            return root;
        }
        let root = root.on_action(cx.listener(
            |this, _: &super::stash::StashPrompt, window, cx| {
                if let Some(chat) = this.chat_in_front(window, cx) {
                    this.prompt_stash(chat, super::stash::Request::Shortcut, window, cx);
                }
            },
        ));
        composer_keys(root, cx)
    }
}

pub(super) fn composer_keys<V: ChatWindow>(root: Div, cx: &Context<V>) -> Div {
    let root = super::shortcuts::composer::bind(root, cx);
    root.on_action(cx.listener(|this, _: &ChooseModel, window, cx| {
        let Some(chat) = this.key_target(window, cx) else {
            return;
        };
        chat.update(cx, |chat, cx| {
            if chat.can_open_tool(cx) {
                chat.choose_model(window, cx);
            }
        });
    }))
    .on_action(cx.listener(|this, _: &ChoosePermissions, window, cx| {
        let Some(chat) = this.key_target(window, cx) else {
            return;
        };
        chat.update(cx, |chat, cx| {
            if chat.can_change_permissions(cx) {
                chat.choose_permissions(window, cx);
            }
        });
    }))
    .on_action(cx.listener(|this, _: &ToggleWorkspace, window, cx| {
        let Some(chat) = this.key_target(window, cx) else {
            return;
        };
        chat.update(cx, |chat, cx| {
            if chat.can_open_tool(cx) {
                chat.toggle_workspace(window, cx);
            }
        });
    }))
    .on_action(cx.listener(|this, _: &TogglePlan, window, cx| {
        let Some(chat) = this.key_target(window, cx) else {
            return;
        };
        chat.update(cx, |chat, cx| {
            if chat.can_toggle_plan(cx) {
                chat.toggle_plan(cx);
            }
        });
    }))
}
