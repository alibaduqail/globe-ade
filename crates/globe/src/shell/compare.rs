//! The reviewed draft stays on the left. Its new sibling uses the same space,
//! with the existing split, review and bring-to-project controls.
use super::{Page, Shell};
use crate::chat::{Chat, compare::Comparison};
use gpui::{Context, Entity, Window};

impl Shell {
    pub(super) fn compare_models(
        &mut self,
        source: &Entity<Chat>,
        pair: &Comparison,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let space = &self.spaces[self.active];
        if space.page != Page::Chat
            || self.overlaid()
            || self.panel.is_some()
            || self.chat_in_front(window, cx).as_ref() != Some(source)
            || space.threads[space.selected] != *source
            || !pair.current(source.read(cx), &space.project.root, cx)
        {
            return;
        }

        let Some(record) = pair.start_first(source, window, cx) else {
            return;
        };
        let sibling = self.list_first(self.active, record, window, cx);
        pair.start_second(&sibling, window, cx);
        // If the draft was already in a split, keep its other members together.
        self.spaces[self.active]
            .project
            .groups
            .detach(source.read(cx).id());
        self.split_with_current(sibling.entity_id(), window, cx);
    }
}

#[cfg(test)]
mod tests;
