use super::{Block, ConnectedTranscript};
use crate::shell::voice::read_aloud::{Reply, Visible};
use gpui::{Context, Entity, WeakEntity};
use t3_client::Message;

impl Block {
    pub(super) fn readable(&self) -> Option<&Message> {
        let message = self.entry.message()?;
        (message.role == "assistant" && message.complete() && !message.text.trim().is_empty())
            .then_some(message)
    }
}

impl ConnectedTranscript {
    pub(crate) fn latest_readable_reply(
        &self,
        view: WeakEntity<Self>,
        thread: &str,
    ) -> Option<Reply> {
        let message = self
            .blocks
            .iter()
            .rev()
            .filter_map(Block::readable)
            .find(|m| m.thread_id == thread)?;
        Some(Reply::Linked(
            view,
            message.thread_id.clone(),
            message.id.clone(),
        ))
    }

    fn reading_block(&self, thread: &str, id: &str) -> Option<&Block> {
        self.blocks.iter().rev().find(|b| {
            b.readable()
                .is_some_and(|m| m.thread_id == thread && m.id == id)
        })
    }

    pub(crate) fn reading_text(&self, thread: &str, id: &str) -> Option<(String, Entity<Visible>)> {
        let mounted = self.reading_visible.as_ref()?.upgrade()?;
        let message = self.reading_block(thread, id)?.readable()?;
        Some((message.text.clone(), mounted))
    }

    pub(crate) fn show_reading_word(
        &mut self,
        thread: &str,
        id: &str,
        offset: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(block) = self.reading_block(thread, id) else {
            return;
        };
        let Some(part) = block.body.part_at(offset) else {
            return;
        };
        self.list.scroll_to_reveal_item(block.first + part);
        cx.notify();
    }
}
