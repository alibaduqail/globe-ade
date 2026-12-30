//! The recent events of a thread, for a client that watches it or comes back.
//! It keeps no text of its own: a change is read from the session when it is asked for.

use crate::history::Record;
use globe_core::session::{
    BlockContent, BlockId, BlockState, Command, Event, Item, ItemContent, Session, TurnState,
};
use std::{
    collections::{HashMap, VecDeque},
    ops::Range,
    sync::Arc,
};

/// Minutes of a streaming reply, so that a phone that was away for a while
/// doesn't start over. That is about 1 MiB of small records.
const KEPT: usize = 20_000;
const KEPT_BYTES: usize = 1 << 20;
/// What the input or the output of a tool counts for at most. A phone is sent no
/// more of it, so one long output must not empty the log.
const TOOL_BYTES: usize = 4 << 10;

/// What a client shows above a turn's items.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnHeader {
    pub prompt: Option<String>,
    /// The change id of the message that sent the prompt, if a remote client did.
    pub prompt_id: Option<String>,
    /// How many pictures the prompt shows.
    pub pictures: usize,
    pub state: TurnState,
}

/// One small change to the turns a client holds. A turn goes by its position,
/// which never changes, and an item by its block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// Replaces the header of this turn, or adds an empty turn last.
    Turn { turn: usize, header: TurnHeader },
    /// Replaces the item with this block, or adds it last.
    Item { turn: usize, item: Arc<Item> },
    /// Adds to a text or thinking item.
    Append {
        turn: usize,
        block: BlockId,
        text: String,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Key {
    Turn(usize),
    Item(usize, BlockId),
}

struct Touch {
    /// The session's number for the event.
    seq: u64,
    key: Key,
    /// How much text it added, when that is all it did to the item.
    appended: Option<usize>,
    bytes: usize,
}

/// What a session looked like before an event, and what kind of event it was.
pub(super) struct Before {
    seq: u64,
    turns: usize,
    open: usize,
    part: Part,
    bytes: usize,
}

enum Part {
    /// The headers of the open turns may differ.
    Turns,
    Block(BlockId),
    Delta(BlockId),
    Tool(globe_core::session::ToolCallId),
    /// Turns ended, which cuts off what was still streaming.
    Ends,
    Nothing,
}

impl Before {
    pub fn new(event: &Event, session: &Session) -> Self {
        let turns = session.turns();
        let (part, bytes) = match event {
            Event::Sent(Command::Prompt(text) | Command::Steer { text, .. }) => {
                (Part::Turns, text.len())
            }
            Event::Sent(Command::Interrupt) | Event::TurnStarted { .. } | Event::TurnUnprompted => {
                (Part::Turns, 0)
            }
            Event::BlockStarted { block, .. } => (Part::Block(*block), 0),
            Event::BlockDelta { block, text } => (Part::Delta(*block), text.len()),
            Event::BlockCompleted { block, content, .. } => {
                let bytes = match content {
                    BlockContent::Text(text) | BlockContent::Thinking(text) => text.len(),
                    BlockContent::ToolCall { input, .. } => input.to_string().len().min(TOOL_BYTES),
                };
                (Part::Block(*block), bytes)
            }
            Event::ToolFinished { call, output, .. } => {
                (Part::Tool(call.clone()), output.len().min(TOOL_BYTES))
            }
            Event::TurnFinished { .. } | Event::ProcessExited { .. } => (Part::Ends, 0),
            _ => (Part::Nothing, 0),
        };
        Self {
            seq: session.event_count(),
            turns: turns.len(),
            open: turns
                .iter()
                .rposition(|turn| matches!(turn.state, TurnState::Finished(_)))
                .map_or(0, |last| last + 1),
            part,
            bytes,
        }
    }
}

pub(super) struct Log {
    /// The oldest event number that a client can continue from.
    floor: u64,
    touches: VecDeque<Touch>,
    bytes: usize,
}

impl Log {
    pub fn new(session: &Session) -> Self {
        Self {
            floor: session.event_count(),
            touches: VecDeque::new(),
            bytes: 0,
        }
    }

    pub fn push(&mut self, before: Before, session: &Session) {
        let turns = session.turns();
        let newest = |wanted: &dyn Fn(&Item) -> bool| {
            turns.iter().enumerate().rev().find_map(|(turn, t)| {
                let item = t.items.iter().rev().find(|item| wanted(item))?;
                Some(Key::Item(turn, item.block))
            })
        };
        let headers: Range<usize> = match before.part {
            Part::Turns | Part::Ends => before.open..turns.len(),
            // Any other event can start a turn that nobody prompted.
            _ => before.turns..turns.len(),
        };
        let mut keys: Vec<Key> = headers.map(Key::Turn).collect();
        let mut appended = None;
        match &before.part {
            Part::Block(block) => keys.extend(newest(&|item| item.block == *block)),
            Part::Delta(block) => {
                appended = Some(before.bytes);
                keys.extend(newest(&|item| item.block == *block));
            }
            Part::Tool(call) => keys.extend(newest(
                &|item| matches!(&item.content, ItemContent::ToolCall(c) if c.call == *call),
            )),
            Part::Ends => {
                for (turn, t) in turns.iter().enumerate().skip(before.open) {
                    // A call with no result will never get one now.
                    let cut = |item: &&Arc<Item>| {
                        item.state == BlockState::Aborted
                            || matches!(&item.content, ItemContent::ToolCall(c) if c.result.is_none())
                    };
                    keys.extend(t.items.iter().filter(cut).map(|i| Key::Item(turn, i.block)));
                }
            }
            Part::Turns | Part::Nothing => {}
        }
        for key in keys {
            let appended = appended.filter(|_| matches!(key, Key::Item(..)));
            self.bytes += before.bytes;
            self.touches.push_back(Touch {
                seq: before.seq,
                key,
                appended,
                bytes: before.bytes,
            });
        }
    }

    /// Forgets the oldest events. Call it once the watchers have their changes.
    pub fn trim(&mut self) {
        while self.touches.len() > KEPT || self.bytes > KEPT_BYTES {
            let Some(oldest) = self.touches.front().map(|touch| touch.seq) else {
                break;
            };
            while self.touches.front().is_some_and(|t| t.seq == oldest) {
                self.bytes -= self.touches.pop_front().map_or(0, |t| t.bytes);
            }
            self.floor = oldest + 1;
        }
    }

    /// What a client that has seen `seq` events is missing. Nothing when the log
    /// no longer goes back that far.
    pub fn since(&self, seq: u64, record: &Record) -> Option<Vec<Change>> {
        if seq < self.floor || seq > record.session.event_count() {
            return None;
        }
        let from = self.touches.partition_point(|touch| touch.seq < seq);
        // Each thing once, in the order it first changed, so a turn precedes its items.
        let mut order: Vec<(Key, Option<usize>)> = Vec::new();
        let mut at = HashMap::new();
        for touch in self.touches.iter().skip(from) {
            let index = *at.entry(touch.key).or_insert_with(|| {
                order.push((touch.key, Some(0)));
                order.len() - 1
            });
            let total = &mut order[index].1;
            *total = total.zip(touch.appended).map(|(a, b)| a + b);
        }
        let turns = record.session.turns();
        Some(
            order
                .into_iter()
                .filter_map(|(key, appended)| match key {
                    Key::Turn(turn) => Some(Change::Turn {
                        turn,
                        header: header(record, turn)?,
                    }),
                    Key::Item(turn, block) => {
                        let item = turns.get(turn)?.items.iter().rfind(|i| i.block == block)?;
                        let tail = appended.and_then(|length| match &item.content {
                            ItemContent::Text(text) | ItemContent::Thinking(text) => {
                                text.get(text.len().checked_sub(length)?..)
                            }
                            ItemContent::ToolCall(_) => None,
                        });
                        Some(match tail {
                            Some(text) => Change::Append {
                                turn,
                                block,
                                text: text.to_owned(),
                            },
                            None => Change::Item {
                                turn,
                                item: item.clone(),
                            },
                        })
                    }
                })
                .collect(),
        )
    }
}

/// The header of the turn at this position.
fn header(record: &Record, turn: usize) -> Option<TurnHeader> {
    let found = record.session.turns().get(turn)?;
    Some(TurnHeader {
        prompt: found.prompt.clone(),
        prompt_id: record.prompt_id(turn).map(str::to_owned),
        pictures: found
            .pictures
            .iter()
            .filter(|p| p.document.is_none())
            .count(),
        state: found.state.clone(),
    })
}
