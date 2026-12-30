use super::{By, Lists, ThreadHandle, link, lock};
use crate::thread::{Acted, Action, Done, Message};

impl Lists {
    pub(super) fn remove_thread(&mut self, id: &str, parent: Option<&str>) {
        self.threads.remove(id);
        if let Some(parent) = parent
            && let Some(ids) = self.side_chats.get_mut(parent)
        {
            ids.remove(id);
            if ids.is_empty() {
                self.side_chats.remove(parent);
            }
        }
    }
}

impl ThreadHandle {
    /// Wait for the host to save a self-contained draft before the original
    /// composer is cleared. Call from a worker.
    pub fn start_side_chat(&self, draft: Message) -> Result<Self, String> {
        let _reservation = lock(&self.slot.starting_child);
        let engine = self.engine();
        if !engine.caught_up() {
            return Err("Wait for the local host to reconnect before starting a side chat.".into());
        }
        let (record, model, instructions) = {
            let parent = self.lock();
            if parent.closed {
                return Err("Open the parent thread first.".into());
            }
            let thread = &parent.thread;
            let record = thread.side_chat_record(&engine.catalog(), &draft)?;
            (
                record,
                thread.default_model().clone(),
                thread.instructions(),
            )
        };
        let child = engine.adopt(record, model);
        let mut expected = Message::default();
        let create = || -> Result<(), String> {
            if instructions.is_some() {
                child
                    .desk(Action::SetInstructions(instructions))
                    .map_err(|_| "Couldn’t apply the project’s instructions.")?;
            }
            child
                .desk(Action::Remember)
                .map_err(|_| "Couldn’t create the side chat.")?;
            let draft = self.copy_side_attachments(&child, draft)?;
            {
                let parent = self.lock();
                if parent.closed || !parent.thread.open() {
                    return Err("The parent thread closed before the side chat opened.".into());
                }
            }
            if draft != expected {
                child
                    .desk(Action::KeepDraft(draft.clone()))
                    .map_err(|_| "Couldn’t prepare the side chat draft.")?;
                expected = draft;
            }
            if engine.archive().is_some() {
                child.save_draft(expected.clone())?;
            }
            Ok(())
        };
        if let Err(error) = create() {
            let _ = child.discard_unused_side_chat(expected);
            return Err(error);
        }
        Ok(child)
    }

    /// Wait for earlier saves on the archive worker, off the UI thread.
    pub fn discard_unused_side_chat(&self, expected: Message) -> Result<(), String> {
        if self.engine.0.linked.is_some() {
            self.request_save(link::Save::DiscardSideChat(expected))?;
            self.close_copy();
            return Ok(());
        }
        let (record, archive) = {
            let mut inner = self.lock();
            let record = inner.thread.record();
            if inner.closed
                || record.side_chat_parent().is_none()
                || !record.unsent()
                || !record.queue.is_empty()
                || inner.thread.at_work()
                || record.draft_message() != expected
            {
                return Err("This side chat has changed. Its history was kept.".into());
            }
            let record = record.clone();
            inner.closed = true;
            // A late save completion must not re-create a discarded folder.
            (record, inner.thread.replace_archive(None))
        };
        if let Some(archive) = archive
            && let Err(error) = archive.discard_unused_side_chat(record)
        {
            let mut inner = self.lock();
            inner.thread.replace_archive(Some(archive));
            inner.closed = false;
            return Err(error);
        }
        self.close();
        Ok(())
    }

    pub fn side_chats(&self) -> Vec<Self> {
        let lists = lock(&self.engine.0.lists);
        lists
            .side_chats
            .get(self.id())
            .into_iter()
            .flatten()
            .filter_map(|id| lists.threads.get(id))
            .filter(|slot| slot.space == self.slot.space && slot.id != self.slot.id)
            .map(|slot| self.engine.handle(slot.clone()))
            .collect()
    }

    /// Finish the parent action and release its lock before visiting its children.
    pub(super) fn with_side_chats(
        &self,
        action: Action,
        perform: impl FnOnce(Action) -> Option<Acted>,
    ) -> Option<Acted> {
        let archive = match action {
            Action::Archive => true,
            Action::Unarchive => false,
            _ => return perform(action),
        };
        let acted = perform(action);
        if acted == Some(Ok(Done::Yes)) {
            for side in self.side_chats() {
                side.act(By::Engine, |inner| {
                    if !inner.closed {
                        inner.thread.follow_parent_archive(archive);
                    }
                });
            }
        }
        acted
    }
}
