//! The turns of a copy, and what the other computer calls each of them.

use crate::thread::with_pictures;
use globe_core::session::{
    BlockId, BlockState, Item, ItemContent, Outcome, Session, ToolCall, ToolCallId, ToolInput,
    ToolResult, Turn, TurnState,
};
use globe_protocol::{self as protocol, Change, Content, ItemId, Progress, ToolState, TurnId};
use serde_json::Value;
use std::{collections::HashMap, sync::Arc};

/// One entry for each turn of the copy, in the same order. The ids of the other
/// computer are only looked up here. A block's own id is made here.
///
/// A message can have a hundred thousand turns or items, and the window waits
/// while they are taken in. So nothing here looks through all of them for one.
#[derive(Default)]
pub(super) struct Names {
    turns: Vec<Named>,
    /// Where each turn is.
    places: HashMap<TurnId, usize>,
    blocks: Blocks,
}

struct Named {
    id: TurnId,
    /// Where each item is. An item never moves, and none goes.
    items: HashMap<ItemId, usize>,
}

/// Hands out the ids of blocks.
#[derive(Default)]
struct Blocks(u64);

impl Blocks {
    fn newest(&self) -> BlockId {
        BlockId::new(self.0)
    }

    fn next(&mut self) -> BlockId {
        self.0 = self.0.saturating_add(1);
        self.newest()
    }
}

impl Named {
    fn new(id: TurnId) -> Self {
        Self {
            id,
            items: HashMap::new(),
        }
    }

    fn put(&mut self, blocks: &mut Blocks, items: &mut Vec<Arc<Item>>, new: protocol::Item) {
        let held = self.items.get(&new.id).and_then(|at| items.get_mut(*at));
        match held {
            Some(held) => *held = Arc::new(item(held.block, &new.id, new.content)),
            None => {
                let made = item(blocks.next(), &new.id, new.content);
                self.items.insert(new.id, items.len());
                items.push(Arc::new(made));
            }
        }
    }
}

impl Names {
    /// The turn that runs now, by its name there.
    pub fn running(&self, session: &Session) -> Option<TurnId> {
        let running = |turn: &Arc<Turn>| matches!(turn.state, TurnState::Running { .. });
        let index = session.turns().iter().rposition(running)?;
        Some(self.turns.get(index)?.id.clone())
    }

    /// Replaces every turn.
    pub fn replace(&mut self, session: &mut Session, turns: Vec<protocol::Turn>) {
        self.turns.clear();
        self.places.clear();
        *session = Session::new();
        self.put_before(session, turns);
    }

    /// Puts older turns in front. Returns how many.
    pub fn put_before(&mut self, session: &mut Session, turns: Vec<protocol::Turn>) -> usize {
        let (named, turns) = self.read(turns);
        let count = turns.len();
        self.turns.splice(..0, named);
        let places = self.turns.iter().enumerate();
        self.places = places.map(|(at, named)| (named.id.clone(), at)).collect();
        session.edit_copy(self.blocks.newest(), |held| {
            held.splice(..0, turns);
        });
        count
    }

    /// Makes turns of what came, without any that the copy has or that come
    /// twice.
    fn read(&mut self, turns: Vec<protocol::Turn>) -> (Vec<Named>, Vec<Arc<Turn>>) {
        let mut all = Vec::new();
        let mut made = Vec::new();
        for turn in turns {
            let id = turn.header.id;
            // The places are counted anew after this.
            if self.places.insert(id.clone(), 0).is_some() {
                continue;
            }
            let mut named = Named::new(id);
            let mut items = Vec::new();
            for item in turn.items {
                named.put(&mut self.blocks, &mut items, item);
            }
            all.push(named);
            made.push(Arc::new(Turn {
                items,
                ..new(turn.header.prompt, turn.header.pictures, turn.header.state)
            }));
        }
        (all, made)
    }

    /// Applies changes in order. Returns the block when all that happened is
    /// that its text grew. One that fits nothing here changes nothing.
    pub fn apply(&mut self, session: &mut Session, changes: Vec<Change>) -> Option<BlockId> {
        let Self {
            turns,
            places,
            blocks,
        } = self;
        let mut grew = None;
        let mut other = false;
        let mut news = |block: Option<BlockId>| match block {
            Some(block) if grew.is_none_or(|grown| grown == block) => grew = Some(block),
            _ => other = true,
        };
        let last = BlockId::new(blocks.0.saturating_add(changes.len() as u64));
        session.edit_copy(last, |held| {
            for change in changes {
                match change {
                    Change::PutTurn { turn: header } => {
                        news(None);
                        match places.get(&header.id).and_then(|at| held.get_mut(*at)) {
                            Some(turn) => {
                                let turn = Arc::make_mut(turn);
                                turn.prompt = with_pictures(header.prompt, header.pictures);
                                turn.state = state(header.state);
                            }
                            None => {
                                places.insert(header.id.clone(), held.len());
                                let turn = new(header.prompt, header.pictures, header.state);
                                held.push(Arc::new(turn));
                                turns.push(Named::new(header.id));
                            }
                        }
                    }
                    Change::PutItem { turn, item } => {
                        news(None);
                        let at = places.get(&turn).copied();
                        let Some((named, turn)) =
                            at.and_then(|at| Some((turns.get_mut(at)?, held.get_mut(at)?)))
                        else {
                            continue;
                        };
                        named.put(blocks, &mut Arc::make_mut(turn).items, item);
                    }
                    Change::Append { turn, item, text } => {
                        let found = places.get(&turn).and_then(|&at| {
                            let item = *turns.get(at)?.items.get(&item)?;
                            let items = &mut Arc::make_mut(held.get_mut(at)?).items;
                            items.get_mut(item).map(Arc::make_mut)
                        });
                        let Some(item) = found else {
                            continue;
                        };
                        if let ItemContent::Text(held) | ItemContent::Thinking(held) =
                            &mut item.content
                        {
                            held.push_str(&text);
                            news(Some(item.block));
                        }
                    }
                    Change::Unknown => {}
                }
            }
        });
        grew.filter(|_| !other)
    }
}

fn new(prompt: Option<String>, pictures: usize, now: protocol::TurnState) -> Turn {
    Turn {
        prompt: with_pictures(prompt, pictures),
        pictures: Vec::new(),
        state: state(now),
        reason: None,
        items: Vec::new(),
    }
}

fn state(state: protocol::TurnState) -> TurnState {
    let running = |interrupt_requested| TurnState::Running {
        interrupt_requested,
    };
    match state {
        protocol::TurnState::Queued => TurnState::Queued,
        protocol::TurnState::Running => running(false),
        protocol::TurnState::Stopping => running(true),
        protocol::TurnState::Completed => TurnState::Finished(Outcome::Completed),
        protocol::TurnState::Failed { errors } => TurnState::Finished(Outcome::Failed { errors }),
        protocol::TurnState::Interrupted => TurnState::Finished(Outcome::Interrupted),
        protocol::TurnState::Abandoned => TurnState::Finished(Outcome::Abandoned),
    }
}

fn item(block: BlockId, id: &ItemId, content: Content) -> Item {
    let progress = |state| match state {
        Progress::Streaming => BlockState::Streaming,
        Progress::Done => BlockState::Completed,
        Progress::Aborted => BlockState::Aborted,
    };
    let (state, content) = match content {
        Content::Text { text, state } => (progress(state), ItemContent::Text(text)),
        Content::Thinking { text, state } => (progress(state), ItemContent::Thinking(text)),
        Content::Tool { name, input, state } => {
            // The agent still writes a call that has no input yet.
            let writing = input.is_empty();
            let (block, result) = match state {
                ToolState::Running if writing => (BlockState::Streaming, None),
                ToolState::Running => (BlockState::Completed, None),
                ToolState::Aborted => (BlockState::Aborted, None),
                ToolState::Done { output, .. } => (BlockState::Completed, Some((output, false))),
                ToolState::Failed { output, .. } => (BlockState::Completed, Some((output, true))),
            };
            // A plain text, in which nothing finds the name of a file.
            let input = match writing {
                true => ToolInput::Partial(input),
                false => ToolInput::Complete(Value::String(input)),
            };
            let mut call = ToolCall::new(ToolCallId::new(id.as_str()), name, input);
            call.result = result.map(|(output, is_error)| ToolResult { output, is_error });
            (block, ItemContent::ToolCall(call))
        }
    };
    Item {
        block,
        state,
        content,
    }
}
