//! A remote turn is a group of display blocks. IDs are opaque and local to the
//! current watch. In particular tool output never names a file on this machine.

use crate::live::chunks::Body;
use globe_protocol::{
    Change, Content, Item, ItemId, Progress, ToolState, Turn, TurnHeader, TurnId, TurnState,
};
use gpui::{ListAlignment, ListState, px};
use std::collections::HashMap;

type Result<T> = std::result::Result<T, &'static str>;
const TOO_BIG: &str = "This conversation is too large to keep here. Read it on the other computer.";
const INVALID: &str = "The conversation changed unexpectedly. Open the thread again.";
// Count the work since the last snapshot, including earlier pages and replaced
// blocks. A host cannot grow one item forever or send unlimited tiny items.
const BYTES: usize = 16 << 20;
const BLOCKS: usize = 16_384;

pub(super) struct Transcript {
    pub list: ListState,
    turns: Vec<Group>,
    places: HashMap<TurnId, usize>,
    bytes: usize,
    blocks: usize,
    serial: usize,
}

struct Group {
    id: TurnId,
    running: bool,
    blocks: Vec<Block>,
    items: HashMap<ItemId, usize>,
}

pub(super) struct Block {
    pub label: String,
    pub text: String,
    pub body: Body,
    pub first: usize,
    pub serial: usize,
    pub prompt: bool,
    appendable: bool,
}

impl Block {
    fn new(label: String, text: String, serial: usize) -> Self {
        let body = Body::plain(&text);
        Self {
            label,
            text,
            body,
            first: 0,
            serial,
            prompt: false,
            appendable: false,
        }
    }

    fn header(turn: TurnHeader, serial: usize) -> Self {
        let mut label = match turn.prompt {
            Some(_) => "You".to_owned(),
            None => "Agent turn".to_owned(),
        };
        if turn.pictures > 0 {
            label.push_str(&format!(" · {} attached", turn.pictures));
        }
        let state = match turn.state {
            TurnState::Queued => "Queued",
            TurnState::Running => "Running",
            TurnState::Stopping => "Stopping",
            TurnState::Completed => "",
            TurnState::Failed { .. } => "Failed",
            TurnState::Interrupted => "Stopped",
            TurnState::Abandoned => "Interrupted",
        };
        if !state.is_empty() {
            label.push_str(" · ");
            label.push_str(state);
        }
        let mut block = Self::new(label, turn.prompt.unwrap_or_default(), serial);
        block.prompt = true;
        block
    }

    fn item(content: Content, serial: usize) -> Self {
        let label = match content {
            Content::Text { .. } => "Assistant",
            Content::Thinking { .. } => "Thinking",
            Content::Tool { .. } => "Tool",
        };
        match content {
            Content::Text { text, state } | Content::Thinking { text, state } => {
                let suffix = match state {
                    Progress::Done => "",
                    Progress::Streaming => " · Writing",
                    Progress::Aborted => " · Interrupted",
                };
                let mut block = Self::new(format!("{label}{suffix}"), text, serial);
                block.appendable = true;
                block
            }
            Content::Tool { name, input, state } => {
                let label = match &state {
                    ToolState::Running => "Tool · Running",
                    ToolState::Aborted => "Tool · Interrupted",
                    ToolState::Done { .. } => "Tool",
                    ToolState::Failed { .. } => "Tool · Failed",
                };
                let mut text = format!("{name}\n{input}");
                if let ToolState::Done { output, shortened }
                | ToolState::Failed { output, shortened } = state
                {
                    text.push('\n');
                    text.push_str(&output);
                    if shortened {
                        text.push_str("\n[Output shortened by the host]");
                    }
                }
                Self::new(label.to_owned(), text, serial)
            }
        }
    }
}

impl Transcript {
    pub fn new(turns: Vec<Turn>) -> Result<Self> {
        let mut this = Self {
            list: ListState::new(0, ListAlignment::Top, px(80.)),
            turns: Vec::new(),
            places: HashMap::new(),
            bytes: 0,
            blocks: 0,
            serial: 0,
        };
        this.prepend(turns)?;
        this.list.scroll_to_end();
        Ok(this)
    }

    pub fn running(&self) -> Option<&TurnId> {
        self.turns.iter().rev().find(|t| t.running).map(|t| &t.id)
    }

    pub fn block(&self, index: usize) -> Option<&Block> {
        let group = self
            .turns
            .partition_point(|g| g.blocks.first().is_some_and(|b| b.first <= index));
        let blocks = &self.turns.get(group.checked_sub(1)?)?.blocks;
        let row = blocks.partition_point(|b| b.first <= index);
        let block = blocks.get(row.checked_sub(1)?)?;
        (index < block.first + block.body.len().max(1)).then_some(block)
    }

    fn charge(&mut self, bytes: usize, count: usize) -> Result<()> {
        self.bytes = self.bytes.saturating_add(bytes);
        self.blocks = self.blocks.saturating_add(count);
        if self.bytes > BYTES || self.blocks > BLOCKS {
            return Err(TOO_BIG);
        }
        self.serial += 1;
        Ok(())
    }

    fn add(&mut self, header: TurnHeader) -> Result<Group> {
        self.charge(header.prompt.as_ref().map_or(0, String::len), 1)?;
        Ok(Group {
            id: header.id.clone(),
            running: matches!(header.state, TurnState::Running),
            blocks: vec![Block::header(header, self.serial)],
            items: HashMap::new(),
        })
    }

    fn put(&mut self, item: Item) -> Result<(ItemId, Block)> {
        let bytes = match &item.content {
            Content::Text { text, .. } | Content::Thinking { text, .. } => text.len(),
            Content::Tool { name, input, state } => {
                let output = match state {
                    ToolState::Done { output, .. } | ToolState::Failed { output, .. } => {
                        output.len()
                    }
                    _ => 0,
                };
                name.len() + input.len() + output
            }
        };
        self.charge(bytes, 1)?;
        Ok((item.id, Block::item(item.content, self.serial)))
    }

    /// Preserve the top visible block when earlier turns arrive.
    pub fn prepend(&mut self, turns: Vec<Turn>) -> Result<()> {
        let mut groups = Vec::new();
        for turn in turns {
            let mut group = self.add(turn.header)?;
            for item in turn.items {
                let (id, block) = self.put(item)?;
                if group.items.insert(id, group.blocks.len()).is_some() {
                    return Err(INVALID);
                }
                group.blocks.push(block);
            }
            groups.push(group);
        }
        self.turns.splice(0..0, groups);
        self.places.clear();
        for (index, turn) in self.turns.iter().enumerate() {
            if self.places.insert(turn.id.clone(), index).is_some() {
                return Err(INVALID);
            }
        }
        let more = self.reindex(0, 0).saturating_sub(self.list.item_count());
        let mut top = self.list.logical_scroll_top();
        top.item_ix += more;
        self.list.splice(0..0, more);
        self.list.scroll_to(top);
        Ok(())
    }

    fn reindex(&mut self, group: usize, mut row: usize) -> usize {
        for turn in self.turns.iter_mut().skip(group) {
            for block in &mut turn.blocks {
                block.first = row;
                row += block.body.len().max(1);
            }
        }
        row
    }

    /// Updates use the host's turn and item IDs. Only the last chunk of a
    /// growing message needs to be split again.
    pub fn apply(&mut self, changes: Vec<Change>) -> Result<()> {
        let mut from = self.turns.len();
        let old = self.list.item_count();
        let mut first = old;
        let mut dirty = old;
        for change in changes {
            let index = match change {
                Change::PutTurn { turn } => {
                    if let Some(&index) = self.places.get(&turn.id) {
                        self.charge(turn.prompt.as_ref().map_or(0, String::len), 0)?;
                        let group = self.turns.get_mut(index).ok_or(INVALID)?;
                        group.running = matches!(turn.state, TurnState::Running);
                        let header = group.blocks.first_mut().ok_or(INVALID)?;
                        let mut replacement = Block::header(turn, self.serial);
                        dirty = dirty.min(header.first);
                        replacement.first = header.first;
                        *header = replacement;
                        index
                    } else {
                        let group = self.add(turn)?;
                        let index = self.turns.len();
                        self.places.insert(group.id.clone(), index);
                        self.turns.push(group);
                        index
                    }
                }
                Change::PutItem { turn, item } => {
                    let index = *self.places.get(&turn).ok_or(INVALID)?;
                    let (id, block) = self.put(item)?;
                    let group = self.turns.get_mut(index).ok_or(INVALID)?;
                    if let Some(&at) = group.items.get(&id) {
                        let previous = group.blocks.get_mut(at).ok_or(INVALID)?;
                        dirty = dirty.min(previous.first);
                        *previous = block;
                    } else {
                        if let Some(last) = group.blocks.last() {
                            dirty = dirty.min(last.first + last.body.len().max(1));
                        }
                        group.items.insert(id, group.blocks.len());
                        group.blocks.push(block);
                    }
                    index
                }
                Change::Append { turn, item, text } => {
                    self.charge(text.len(), 0)?;
                    let index = *self.places.get(&turn).ok_or(INVALID)?;
                    let group = self.turns.get_mut(index).ok_or(INVALID)?;
                    let at = *group.items.get(&item).ok_or(INVALID)?;
                    let block = group
                        .blocks
                        .get_mut(at)
                        .filter(|b| b.appendable)
                        .ok_or(INVALID)?;
                    dirty = dirty.min(block.first + block.body.len().saturating_sub(1));
                    block.text.push_str(&text);
                    block.body.extend(&block.text, false);
                    block.serial = self.serial;
                    index
                }
                Change::Unknown => return Err(INVALID),
            };
            if index < from {
                from = index;
                first = self
                    .turns
                    .get(index)
                    .and_then(|g| g.blocks.first())
                    .ok_or(INVALID)?
                    .first;
            }
        }
        let at_end = self.list.is_scrolled_to_end().unwrap_or(true);
        let total = self.reindex(from, first);
        let dirty = dirty.min(total);
        self.list.splice(dirty..old, total - dirty);
        if old == 0 || at_end {
            self.list.scroll_to_end();
        }
        Ok(())
    }
}
