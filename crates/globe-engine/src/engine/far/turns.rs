//! The turns of a copy, and what the other computer calls each of them.

use globe_core::session::{
    BlockId, BlockState, Item, ItemContent, Outcome, Session, ToolCall, ToolCallId, ToolInput,
    ToolResult, Turn, TurnState,
};
use globe_protocol::{self as protocol, Change, Content, ItemId, Progress, ToolState, TurnId};
use serde_json::Value;
use std::{collections::HashMap, sync::Arc};

struct Named {
    id: TurnId,
    blocks: HashMap<ItemId, BlockId>,
}

/// One entry for each turn of the copy, in the same order. The ids of the other
/// computer are only looked up here. A block's own id is made here.
#[derive(Default)]
pub(super) struct Names {
    turns: Vec<Named>,
    newest: u64,
}

impl Names {
    /// The turn that runs now, by its name there.
    pub fn running(&self, session: &Session) -> Option<TurnId> {
        let running = |turn: &Arc<Turn>| matches!(turn.state, TurnState::Running { .. });
        let index = session.turns().iter().rposition(running)?;
        Some(self.turns.get(index)?.id.clone())
    }

    fn turn(&self, id: &TurnId) -> Option<usize> {
        self.turns.iter().rposition(|turn| turn.id == *id)
    }

    /// Replaces every turn.
    pub fn replace(&mut self, session: &mut Session, turns: Vec<protocol::Turn>) {
        self.turns.clear();
        let (named, turns) = self.read(turns);
        self.turns = named;
        *session = Session::new();
        session.edit_copy(BlockId::new(self.newest), |held| *held = turns);
    }

    /// Puts older turns in front. Returns how many.
    pub fn put_before(&mut self, session: &mut Session, turns: Vec<protocol::Turn>) -> usize {
        let (named, turns) = self.read(turns);
        let count = turns.len();
        self.turns.splice(..0, named);
        session.edit_copy(BlockId::new(self.newest), |held| {
            held.splice(..0, turns);
        });
        count
    }

    /// Makes turns of what came, without any that the copy has or that come
    /// twice.
    fn read(&mut self, turns: Vec<protocol::Turn>) -> (Vec<Named>, Vec<Arc<Turn>>) {
        let mut all: Vec<Named> = Vec::new();
        let mut made = Vec::new();
        for turn in turns {
            let id = turn.header.id;
            if self.turn(&id).is_some() || all.iter().any(|named| named.id == id) {
                continue;
            }
            let mut named = Named {
                id,
                blocks: HashMap::new(),
            };
            let mut items = Vec::new();
            for item in turn.items {
                self.put_item(&mut named, &mut items, item);
            }
            all.push(named);
            made.push(Arc::new(Turn {
                prompt: turn.header.prompt,
                state: state(turn.header.state),
                items,
            }));
        }
        (all, made)
    }

    fn put_item(&mut self, named: &mut Named, items: &mut Vec<Arc<Item>>, new: protocol::Item) {
        let held = named.blocks.get(&new.id).copied();
        let block = held.unwrap_or_else(|| {
            self.newest = self.newest.saturating_add(1);
            BlockId::new(self.newest)
        });
        let made = Arc::new(item(block, &new.id, new.content));
        let place = held.and_then(|_| items.iter_mut().rfind(|item| item.block == block));
        match place {
            Some(place) => *place = made,
            None => {
                items.push(made);
                named.blocks.insert(new.id, block);
            }
        }
    }

    /// Applies changes in order. Returns the block when all that happened is
    /// that its text grew. One that fits nothing here changes nothing.
    pub fn apply(&mut self, session: &mut Session, changes: Vec<Change>) -> Option<BlockId> {
        // A turn is taken out while its items change, so that both can.
        let mut turns = std::mem::take(&mut self.turns);
        let mut grew = None;
        let mut other = false;
        let mut news = |block: Option<BlockId>| match block {
            Some(block) if grew.is_none_or(|grown| grown == block) => grew = Some(block),
            _ => other = true,
        };
        let last = BlockId::new(self.newest.saturating_add(changes.len() as u64));
        session.edit_copy(last, |held| {
            for change in changes {
                match change {
                    Change::PutTurn { turn: header } => {
                        news(None);
                        let at = turns.iter().rposition(|named| named.id == header.id);
                        match at.and_then(|at| held.get_mut(at)) {
                            Some(turn) => {
                                let turn = Arc::make_mut(turn);
                                turn.prompt = header.prompt;
                                turn.state = state(header.state);
                            }
                            None => {
                                held.push(Arc::new(Turn {
                                    prompt: header.prompt,
                                    state: state(header.state),
                                    items: Vec::new(),
                                }));
                                turns.push(Named {
                                    id: header.id,
                                    blocks: HashMap::new(),
                                });
                            }
                        }
                    }
                    Change::PutItem { turn, item } => {
                        news(None);
                        let at = turns.iter().rposition(|named| named.id == turn);
                        let Some((named, turn)) =
                            at.and_then(|at| Some((turns.get_mut(at)?, held.get_mut(at)?)))
                        else {
                            continue;
                        };
                        self.put_item(named, &mut Arc::make_mut(turn).items, item);
                    }
                    Change::Append { turn, item, text } => {
                        let at = turns.iter().rposition(|named| named.id == turn);
                        let found = at.and_then(|at| {
                            let block = *turns.get(at)?.blocks.get(&item)?;
                            let items = &mut Arc::make_mut(held.get_mut(at)?).items;
                            let item = items.iter_mut().rfind(|item| item.block == block)?;
                            Some((block, Arc::make_mut(item)))
                        });
                        let Some((block, item)) = found else {
                            continue;
                        };
                        if let ItemContent::Text(held) | ItemContent::Thinking(held) =
                            &mut item.content
                        {
                            held.push_str(&text);
                            news(Some(block));
                        }
                    }
                    Change::Unknown => {}
                }
            }
        });
        self.turns = turns;
        grew.filter(|_| !other)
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
            let call = ToolCall {
                call: ToolCallId::new(id.as_str()),
                name,
                // A plain text, in which nothing finds the name of a file.
                input: match writing {
                    true => ToolInput::Partial(input),
                    false => ToolInput::Complete(Value::String(input)),
                },
                result: result.map(|(output, is_error)| ToolResult { output, is_error }),
                declined: false,
            };
            (block, ItemContent::ToolCall(call))
        }
    };
    Item {
        block,
        state,
        content,
    }
}
