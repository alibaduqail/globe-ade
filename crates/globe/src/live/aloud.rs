use super::{BlockId, BlockState, Jump, Key, Live, Section};
use crate::shell::voice::read_aloud::{Reply, Visible};
use gpui::{Context, Entity, WeakEntity};

impl Section {
    pub(super) fn readable(&self) -> Option<BlockId> {
        if let Key::Item(id) = self.key
            && self.details.is_none()
            && self.version?.state == BlockState::Completed
            && self.body.len() > 0
        {
            return Some(id);
        }
        None
    }
}

impl Live {
    pub(crate) fn latest_readable_reply(&self, view: WeakEntity<Self>) -> Option<Reply> {
        let id = self.sections.iter().rev().find_map(Section::readable)?;
        Some(Reply::Local(view, id))
    }

    pub(crate) fn reading_text(&self, block: BlockId) -> Option<(String, Entity<Visible>)> {
        let mounted = self.reading_visible.as_ref()?.upgrade()?;
        let section = self
            .sections
            .iter()
            .rev()
            .find(|s| s.readable() == Some(block))?;
        Some((section.body.source_text(), mounted))
    }

    pub(crate) fn show_reading_word(
        &mut self,
        block: BlockId,
        offset: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(section) = self
            .sections
            .iter()
            .rev()
            .find(|s| s.readable() == Some(block))
        else {
            return;
        };
        let Some(part) = section.body.part_at(offset) else {
            return;
        };
        let row = section.start + part;
        let drift = self.drift.borrow();
        let above = drift.start_of(row) - drift.offset();
        let height = f32::from(drift.viewport().size.height);
        let range = section.body.source_range(part);
        let within = (offset - range.start) as f32 / range.len().max(1) as f32;
        let y = above + drift.span(row..row + 1) * within;
        if y < 0. || y > height - 24. {
            self.jump = Some(Jump::Row {
                row,
                part: within,
                below: 0.35,
            });
            cx.notify();
        }
    }
}
