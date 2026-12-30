use super::Shortcut;
use crate::{model_picker::PickerShortcut, shell::answer_keys::ChatWindow};
use gpui::{prelude::*, *};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, PartialEq, Action)]
#[action(no_json)]
enum Composer {
    Effort,
    IncreaseEffort,
    DecreaseEffort,
    EditQueued,
}

#[derive(Clone, Copy, PartialEq, Action)]
#[action(no_json)]
pub(in crate::shell) enum FollowUp {
    SteerQueued,
    Alternate,
}

pub(super) fn shortcuts() -> Vec<Shortcut<'static>> {
    let entry = |command, what, keys: &[&'static str], action: Box<dyn Action>| Shortcut {
        command,
        section: super::SECTIONS[0],
        what,
        keys: keys.to_vec(),
        action,
    };
    let mut entries = vec![
        entry(
            "composer.effort",
            "Choose effort",
            &["secondary-alt-e"],
            Box::new(Composer::Effort),
        ),
        entry(
            "composer.increaseEffort",
            "Increase effort",
            &["ctrl->"],
            Box::new(Composer::IncreaseEffort),
        ),
        entry(
            "composer.decreaseEffort",
            "Decrease effort",
            &["ctrl-<"],
            Box::new(Composer::DecreaseEffort),
        ),
        entry(
            "thread.editQueuedMessage",
            "Edit last queued message",
            &["alt-up"],
            Box::new(Composer::EditQueued),
        ),
        entry(
            "thread.steerQueuedMessage",
            "Steer with first queued message",
            &["secondary-shift-enter", "ctrl-enter"],
            Box::new(FollowUp::SteerQueued),
        ),
        entry(
            "composer.sendAlternate",
            "Steer with draft during a reply",
            &["secondary-enter"],
            Box::new(FollowUp::Alternate),
        ),
        entry(
            "modelPicker.previousProvider",
            "Previous provider in model picker",
            &["secondary-shift-up"],
            Box::new(PickerShortcut::PreviousProvider),
        ),
        entry(
            "modelPicker.nextProvider",
            "Next provider in model picker",
            &["secondary-shift-down"],
            Box::new(PickerShortcut::NextProvider),
        ),
    ];
    let models = [
        ("modelPicker.jump.1", "Choose model 1", "secondary-1"),
        ("modelPicker.jump.2", "Choose model 2", "secondary-2"),
        ("modelPicker.jump.3", "Choose model 3", "secondary-3"),
        ("modelPicker.jump.4", "Choose model 4", "secondary-4"),
        ("modelPicker.jump.5", "Choose model 5", "secondary-5"),
        ("modelPicker.jump.6", "Choose model 6", "secondary-6"),
        ("modelPicker.jump.7", "Choose model 7", "secondary-7"),
        ("modelPicker.jump.8", "Choose model 8", "secondary-8"),
        ("modelPicker.jump.9", "Choose model 9", "secondary-9"),
    ];
    entries.extend(
        models
            .into_iter()
            .enumerate()
            .map(|(slot, (id, what, key))| {
                entry(id, what, &[key], Box::new(PickerShortcut::Jump(slot)))
            }),
    );
    entries
}

pub(super) fn scope(command: &str) -> Option<&'static str> {
    match command {
        "modelPicker.previousProvider" | "modelPicker.nextProvider" => Some("ModelPicker > Input"),
        id if id.starts_with("modelPicker.jump.") => Some("ModelPicker > Input"),
        "thread.editQueuedMessage" | "composer.sendAlternate" => {
            Some("(Conversation > Input) && !ModelPicker && !QueueEdit")
        }
        "thread.steerQueuedMessage"
        | "composer.effort"
        | "composer.increaseEffort"
        | "composer.decreaseEffort" => {
            Some("!Terminal && !ModelPicker && !QueueEdit && (!Input || (Conversation > Input))")
        }
        _ => None,
    }
}

pub(in crate::shell) fn bind<V: ChatWindow>(root: Div, cx: &Context<V>) -> Div {
    root.on_action(cx.listener(|this, action: &Composer, window, cx| {
        let Some(chat) = this.key_target(window, cx) else {
            return cx.propagate();
        };
        let handled = chat.update(cx, |chat, cx| match action {
            Composer::Effort => chat.choose_effort(window, cx),
            Composer::IncreaseEffort => chat.step_effort(true, cx),
            Composer::DecreaseEffort => chat.step_effort(false, cx),
            Composer::EditQueued => chat.edit_last_queued(window, cx),
        });
        if !handled {
            cx.propagate();
        }
    }))
}

impl FollowUp {
    // Enter also answers requests. Resolve its bindings here so the request
    // handler gets first refusal and both share the same repeat protection.
    pub(in crate::shell) fn matches(self, key: &Keystroke, window: &Window, cx: &App) -> bool {
        let bindings = cx.key_bindings();
        let bindings = bindings.borrow();
        bindings.bindings_for_action(&self).any(|binding| {
            binding.match_keystrokes(std::slice::from_ref(key)) == Some(false)
                && binding
                    .predicate()
                    .is_none_or(|p| p.depth_of(&window.context_stack()).is_some())
        })
    }
}

impl PickerShortcut {
    pub(crate) fn label(self, cx: &App) -> String {
        super::label(&self, cx)
    }
}
