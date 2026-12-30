//! Display and Find use the same turn filter so a match always has a visible row.
use super::{Key, Live, is_step};
use crate::chat::activity::ToolCalls;
use globe_core::{
    readable::line,
    session::{BlockId, BlockState, Item, ItemContent, Session, Turn},
};
use gpui::{ListOffset, px};

pub(super) struct Filter<'a> {
    session: &'a Session,
    calls: ToolCalls,
    reply: Option<BlockId>,
}

impl<'a> Filter<'a> {
    pub(super) fn new(session: &'a Session, turn: &Turn, calls: ToolCalls) -> Self {
        Self {
            session,
            calls,
            reply: calls.final_reply(turn),
        }
    }

    pub(super) fn shows(&self, item: &Item) -> bool {
        match (self.calls, &item.content) {
            (ToolCalls::Zen, ItemContent::Text(_)) => {
                item.state == BlockState::Completed && Some(item.block) == self.reply
            }
            (ToolCalls::HideAll | ToolCalls::Zen, _) => !is_step(item),
            (ToolCalls::HideSuccessful, ItemContent::ToolCall(call)) if is_step(item) => {
                call.result.as_ref().is_none_or(|result| result.is_error)
                    || self
                        .session
                        .background()
                        .iter()
                        .any(|task| task.call.as_ref() == Some(&call.call))
            }
            _ => true,
        }
    }
}

pub(super) fn failure(item: &Item) -> Option<String> {
    let ItemContent::ToolCall(call) = &item.content else {
        return None;
    };
    let result = call.result.as_ref()?;
    if !result.is_error || call.refused() {
        return None;
    }
    let reason = line(&result.output);
    Some(if reason.is_empty() {
        "Tool failed".into()
    } else {
        reason
    })
}

pub(super) struct Anchor {
    key: Key,
    prompt: Option<Key>,
    offset: ListOffset,
}

impl Live {
    pub(super) fn reading_position(&self) -> Option<Anchor> {
        if self.list.is_following_tail() {
            return None;
        }
        let mut offset = self.list.logical_scroll_top();
        let i = self
            .sections
            .partition_point(|section| section.end() <= offset.item_ix);
        let section = self.sections.get(i)?;
        offset.item_ix = offset.item_ix.saturating_sub(section.start);
        let prompt = self.sections[..i]
            .iter()
            .rev()
            .map(|s| s.key)
            .find(|key| matches!(key, Key::Prompt(_)));
        Some(Anchor {
            key: section.key,
            prompt,
            offset,
        })
    }

    pub(super) fn restore_reading_position(&self, anchor: Anchor) {
        let mut offset = anchor.offset;
        if let Some(section) = self
            .sections
            .iter()
            .find(|s| s.key == anchor.key && s.end() > s.start)
        {
            offset.item_ix = (section.start + offset.item_ix).min(section.end() - 1);
        } else if let Some(prompt) = self.sections.iter().find(|s| Some(s.key) == anchor.prompt) {
            offset.item_ix = prompt.start;
            offset.offset_in_item = px(0.);
        } else {
            return;
        }
        self.list.scroll_to(offset);
    }
}
