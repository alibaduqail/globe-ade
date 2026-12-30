//! A companion is temporary. It must not change the user's saved split groups.
use super::{Shell, Space};
use crate::chat::{
    Changed, Chat,
    activity::Preferences,
    side_chat::{OpenTarget, SideChat},
};
use globe_engine::thread::{Action, Message};
use gpui::*;

impl Space {
    fn side_pane_index(&self, id: EntityId, cx: &App) -> Option<usize> {
        let index = self
            .threads
            .iter()
            .position(|chat| chat.entity_id() == id)?;
        let chat = self.threads[index].read(cx);
        (chat.side_panel_available() && self.project.groups.members(chat.id()).is_none())
            .then_some(index)
    }

    fn set_side_panel(&mut self, pair: Option<(EntityId, EntityId)>, cx: &mut App) {
        let pair = pair.filter(|(parent, child)| {
            parent != child
                && self.side_pane_index(*parent, cx).is_some()
                && self.side_pane_index(*child, cx).is_some()
        });
        if pair == self.side_panel {
            return;
        }
        let old = self.side_panel.take();
        self.side_panel = pair;
        for (_, id) in old.into_iter().chain(pair) {
            if let Some(child) = self.threads.iter().find(|thread| thread.entity_id() == id) {
                let panel = pair.is_some_and(|(_, active)| active == id);
                child.update(cx, |chat, cx| chat.side_chat_placement(panel, cx));
            }
        }
    }

    pub(super) fn choose_subagent_panel(&mut self, index: usize, window: &Window, cx: &mut App) {
        let Some(child) = self.threads.get(index) else {
            return;
        };
        if self
            .side_panel
            .is_some_and(|(parent, _)| parent == child.entity_id())
        {
            return;
        }
        let chat = child.read(cx);
        let panel = Preferences::get(cx).side_thread_open_target == OpenTarget::Panel
            && !window.modifiers().secondary(cx);
        let parent = chat
            .parent_id()
            .filter(|id| panel && (chat.is_side_chat() || chat.delegated_from(id)));
        let pair = parent
            .and_then(|id| self.by_id(&id, cx))
            .map(|parent| (parent.entity_id(), child.entity_id()));
        self.set_side_panel(pair, cx);
    }

    pub(super) fn side_chat_panes(&self, cx: &App) -> Option<Vec<usize>> {
        let (parent, child) = self.side_panel?;
        let selected = self.threads.get(self.selected)?.entity_id();
        if selected != parent && selected != child {
            return None;
        }
        Some(vec![
            self.side_pane_index(parent, cx)?,
            self.side_pane_index(child, cx)?,
        ])
    }

    fn by_id(&self, id: &str, cx: &App) -> Option<Entity<Chat>> {
        self.threads.iter().find(|t| t.read(cx).id() == id).cloned()
    }
}

fn in_composer<T>(
    chat: &Entity<Chat>,
    main: &mut Window,
    cx: &mut App,
    action: impl FnOnce(&mut Chat, &mut Window, &mut Context<Chat>) -> T,
) -> Option<T> {
    let owner = chat.read(cx).side_chat_window();
    if let Some(owner) = owner.filter(|owner| *owner != main.window_handle()) {
        owner
            .update(cx, |_, w, cx| {
                chat.update(cx, |chat, cx| action(chat, w, cx))
            })
            .ok()
    } else {
        Some(chat.update(cx, |chat, cx| action(chat, main, cx)))
    }
}

impl Shell {
    pub(super) fn bind_side_chat(
        &self,
        chat: &Entity<Chat>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.subscribe_in(chat, window, Self::side_chat_action)
            .detach();
        if chat.read(cx).is_side_chat() {
            cx.subscribe(chat, |shell, child, _: &Changed, cx| {
                let Some(id) = child.read(cx).parent_id() else {
                    return;
                };
                if let Some(space) = shell.spaces.iter().find(|s| s.threads.contains(&child))
                    && let Some(parent) = space.by_id(&id, cx)
                {
                    parent.update(cx, |_, cx| cx.notify());
                }
            })
            .detach();
        }
    }

    fn side_chat_action(
        &mut self,
        source: &Entity<Chat>,
        action: &SideChat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.spaces.iter().position(|s| s.threads.contains(source)) else {
            return;
        };
        match action {
            SideChat::Start { draft, command } => {
                if !source.read(cx).can_start_side_chat() {
                    return;
                }
                let Some(parent) = self.engine.thread(source.read(cx).id()) else {
                    return;
                };
                let model = source.read(cx).model(cx);
                let same_provider = parent.read(|t| {
                    t.record()
                        .sources
                        .last_key_value()
                        .is_some_and(|(_, source)| source.model.same_provider(&model))
                });
                let draft = draft.clone();
                let command = command.clone();
                source.update(cx, |chat, cx| chat.start_branching(cx));
                let source = source.downgrade();
                let started = cx.background_spawn(async move { parent.start_side_chat(draft) });
                cx.spawn_in(window, async move |this, cx| {
                    let result = started.await;
                    let _ = this.update_in(cx, |shell, window, cx| {
                        let Some(source) = source.upgrade() else {
                            return;
                        };
                        let error = result.as_ref().err().cloned();
                        source.update(cx, |chat, cx| chat.finish_branching(error, cx));
                        let Ok(thread) = result else { return };
                        let Some(index) = shell
                            .spaces
                            .iter()
                            .position(|s| s.threads.contains(&source))
                        else {
                            return;
                        };
                        let focus = shell.popped(&source)
                            || shell.active == index
                                && shell.open_now().entity_id() == source.entity_id();
                        let child =
                            shell.spaces[index]
                                .by_id(thread.id(), cx)
                                .unwrap_or_else(|| {
                                    shell.list_first(index, thread.record(), window, cx)
                                });
                        let moved = source.read(cx).can_start_side_chat()
                            && thread.read(globe_engine::thread::Thread::open)
                            && command.as_ref().is_some_and(|command| {
                                in_composer(&source, window, cx, |chat, w, cx| {
                                    chat.take_side_command(command, w, cx)
                                })
                                .unwrap_or(false)
                            });
                        if focus && (command.is_none() || moved) {
                            shell.show_side_chat(index, &source, &child, false, window, cx);
                        }
                        // Keep the question in the child for review if the destination changed.
                        if moved
                            && same_provider
                            && source.read(cx).model(cx) == model
                            && child.read(cx).model(cx) == model
                        {
                            child.update(cx, |chat, cx| chat.send_side_question(window, cx));
                        }
                    });
                })
                .detach();
            }
            SideChat::Open { id, main } => {
                if let Some(child) = self.spaces[index].by_id(id, cx)
                    && child.read(cx).is_side_chat()
                    && child.read(cx).parent_id().as_deref() == Some(source.read(cx).id())
                {
                    self.show_side_chat(index, source, &child, *main, window, cx);
                }
            }
            SideChat::Main => {
                self.restore_popout(source.entity_id(), true, window, cx);
                self.open_thread(source, window, cx);
                self.spaces[index].set_side_panel(None, cx);
                window.activate_window();
                cx.notify();
            }
            SideChat::Back | SideChat::Add(_) | SideChat::Close(_) => {
                let context = matches!(action, SideChat::Back)
                    .then(|| source.read(cx).side_context_id())
                    .flatten();
                let Some(id) = context.or_else(|| source.read(cx).parent_id()) else {
                    return;
                };
                let parent = self.spaces[index].by_id(&id, cx).or_else(|| {
                    if matches!(action, SideChat::Back) {
                        self.spaces.iter().find_map(|space| space.by_id(&id, cx))
                    } else {
                        None
                    }
                });
                let Some(parent) = parent else {
                    self.error = Some("Open the project containing the original thread first.");
                    cx.notify();
                    return;
                };
                if matches!(action, SideChat::Add(_))
                    && parent.read(cx).summary().visibility == crate::history::Visibility::Archived
                {
                    self.error = Some("Restore the parent thread before adding this reply.");
                    cx.notify();
                    return;
                }
                if matches!(action, SideChat::Close(_)) && self.popped(source) {
                    self.restore_popout(source.entity_id(), true, window, cx);
                    if self.popped(source) {
                        return;
                    }
                }
                self.spaces[index].set_side_panel(None, cx);
                self.open_thread(&parent, window, cx);
                if !self.popped(&parent) {
                    window.activate_window();
                }
                match action {
                    SideChat::Add(reply) => {
                        in_composer(&parent, window, cx, |chat, w, cx| {
                            chat.add_side_reply(reply, w, cx)
                        });
                    }
                    SideChat::Close(Some(expected)) => {
                        self.discard_side_chat(source, &parent, expected.clone(), cx);
                    }
                    _ => {}
                }
            }
        }
    }

    fn show_side_chat(
        &mut self,
        index: usize,
        parent: &Entity<Chat>,
        child: &Entity<Chat>,
        main: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.popped(child) {
            self.restore_popout(child.entity_id(), true, window, cx);
            if self.popped(child) {
                return;
            }
        }
        self.open_thread(child, window, cx);
        if main || self.popped(parent) {
            self.spaces[index].set_side_panel(None, cx);
        }
        window.activate_window();
        cx.notify();
    }

    fn discard_side_chat(
        &self,
        child: &Entity<Chat>,
        parent: &Entity<Chat>,
        expected: Message,
        cx: &mut Context<Self>,
    ) {
        let Some(handle) = self.engine.thread(child.read(cx).id()) else {
            return;
        };
        let discard = cx.background_spawn(async move { handle.discard_unused_side_chat(expected) });
        let (child, parent) = (child.downgrade(), parent.downgrade());
        cx.spawn(async move |this, cx| {
            let result = discard.await;
            let _ = this.update(cx, |shell, cx| {
                let Some(parent) = parent.upgrade() else {
                    return;
                };
                if let Err(why) = result {
                    if let Some(thread) = shell.engine.thread(parent.read(cx).id()) {
                        let _ = thread.desk(Action::Report(why));
                    }
                } else if let Some(space) = shell
                    .spaces
                    .iter_mut()
                    .find(|s| s.threads.contains(&parent))
                    && let Some(index) = space
                        .threads
                        .iter()
                        .position(|t| t.entity_id() == child.entity_id())
                {
                    space.threads.remove(index);
                    if space.selected == index {
                        space.selected = space
                            .threads
                            .iter()
                            .position(|t| *t == parent)
                            .unwrap_or_default();
                    } else if space.selected > index {
                        space.selected -= 1;
                    }
                    shell.save();
                }
                parent.update(cx, |_, cx| cx.notify());
                cx.notify();
            });
        })
        .detach();
    }
}
