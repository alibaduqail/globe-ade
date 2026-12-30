//! Select a range before cloning any message bodies. A cursor names the first
//! item already held, so appending a new turn cannot move an earlier page.
use super::{Exchange, Fault, ItemContent, Part, Work, timeline};
use std::ops::Range;
use uuid::Uuid;

type Position = (usize, usize);
pub(super) const REQUEST: usize = usize::MAX;
pub(super) const ANSWER: usize = usize::MAX / 2;

struct Entry {
    position: Position,
    bytes: usize,
}

pub(super) struct Window {
    positions: Range<Position>,
    pub(super) ordinal: usize,
    pub(super) latest: Option<usize>,
    pub(super) cursor: Option<String>,
}

impl Window {
    pub(super) fn check_export(
        exchanges: &[Exchange],
        work: Option<&Work>,
        pending: bool,
        mut limit: usize,
    ) -> Result<(), Fault> {
        for entry in Self::entries(exchanges, work, pending) {
            // Even an empty public item needs its ID, timestamps and envelope.
            limit = limit
                .checked_sub(entry.bytes.saturating_add(128))
                .ok_or(Fault::Invalid)?;
        }
        Ok(())
    }
    pub(super) fn includes(&self, turn: usize, slot: usize) -> bool {
        self.positions.contains(&(turn, slot))
    }

    pub(super) fn contains_turn(&self, turn: usize) -> bool {
        (turn, REQUEST) >= self.positions.start && (turn, 0) < self.positions.end
    }

    fn entries(exchanges: &[Exchange], work: Option<&Work>, pending: bool) -> Vec<Entry> {
        let mut entries = Vec::new();
        for (index, exchange) in exchanges.iter().enumerate() {
            if let Some(prompt) = &exchange.turn.prompt {
                entries.push(Entry {
                    position: (index, 0),
                    bytes: prompt.len(),
                });
            }
            for (slot, entry) in timeline(&exchange.turn).enumerate() {
                let bytes = match entry {
                    Part::Followup(part) => exchange.turn.followups[part].text.len(),
                    Part::Item(part) => match &exchange.turn.items[part].content {
                        ItemContent::Text(text) => text.len(),
                        ItemContent::ToolCall(_)
                            if work.is_some_and(|w| w.visible(index, part)) =>
                        {
                            0
                        }
                        _ => continue,
                    },
                };
                entries.push(Entry {
                    position: (index, slot + 1),
                    bytes,
                });
            }
            for (part, answer) in exchange.answers().iter().enumerate() {
                let labels = answer.answers.iter().map(String::len).sum::<usize>();
                let metadata = answer
                    .files
                    .iter()
                    .map(|file| file.name.len() + 384)
                    .sum::<usize>();
                entries.push(Entry {
                    position: (index, ANSWER + part),
                    bytes: labels.saturating_add(metadata),
                });
            }
        }
        if pending && let Some(last) = exchanges.len().checked_sub(1) {
            entries.push(Entry {
                position: (last, REQUEST),
                bytes: 0,
            });
        }
        entries
    }

    // Item IDs are only hints for choosing the range to render. The caller
    // also verifies the exact public ID after projection, including live requests.
    pub(super) fn one(
        thread: &str,
        exchanges: &[Exchange],
        work: Option<&Work>,
        pending: bool,
        item: &str,
    ) -> Self {
        let position = item
            .strip_prefix(&format!("orbit:{thread}:"))
            .and_then(|tail| {
                let mut parts = tail.split(':');
                let kind = parts.next()?;
                let turn: usize = parts.next()?.split('.').next()?.parse().ok()?;
                let role = parts.next()?;
                let part = parts.next()?.parse::<usize>().ok()?;
                let position = |entry| {
                    timeline(&exchanges.get(turn)?.turn)
                        .position(|candidate| candidate == entry)?
                        .checked_add(1)
                };
                let slot = match (kind, role) {
                    ("message", "user") if part == 0 => 0,
                    ("message", "user") => position(Part::Followup(part - 1))?,
                    ("message", "assistant") | ("run", "tool") => position(Part::Item(part))?,
                    ("run", "answer") => ANSWER.checked_add(part)?,
                    _ => return None,
                };
                Some((turn, slot))
            })
            .or_else(|| Some((exchanges.len().checked_sub(1)?, REQUEST)));
        let entries = Self::entries(exchanges, work, pending);
        let ordinal = entries
            .iter()
            .position(|entry| Some(entry.position) == position)
            .unwrap_or(entries.len());
        let boundary = |i| {
            entries
                .get(i)
                .map_or((usize::MAX, 0), |entry: &Entry| entry.position)
        };
        Self {
            positions: boundary(ordinal)..boundary(ordinal + 1),
            ordinal,
            latest: entries.len().checked_sub(1),
            cursor: None,
        }
    }

    pub(super) fn select(
        environment: &str,
        thread: &str,
        exchanges: &[Exchange],
        work: Option<&Work>,
        pending: bool,
        cursor: Option<&str>,
    ) -> Result<Self, Fault> {
        let entries = Self::entries(exchanges, work, pending);
        let marker = |index: usize| {
            let (turn, slot) = entries[index].position;
            let identity = format!("{environment}/{thread}/{turn}/{slot}");
            format!(
                "{index}.{}",
                Uuid::new_v5(&Uuid::NAMESPACE_URL, identity.as_bytes())
            )
        };
        let (end, turns, rows, budget) = if let Some(cursor) = cursor {
            let end = cursor
                .split_once('.')
                .and_then(|(index, _)| index.parse::<usize>().ok())
                .filter(|&index| index > 0 && index < entries.len() && marker(index) == cursor)
                .ok_or(Fault::Invalid)?;
            (end, 40, 1000, 2 * 1024 * 1024usize)
        } else {
            (entries.len(), 10, 500, 1024 * 1024usize)
        };
        let mut first = end;
        let mut prompts = 0;
        let mut remaining = budget;
        for entry in entries[..end].iter().rev() {
            // A snapshot repeats message text in the message, turn item and
            // visible row. Leave room for the envelopes. Always make progress.
            let size = entry.bytes.saturating_mul(3).saturating_add(2500);
            if first != end && (remaining < size || prompts >= turns || end - first >= rows) {
                break;
            }
            remaining = remaining.saturating_sub(size);
            first -= 1;
            prompts += usize::from(entry.position.1 == 0);
        }
        let boundary = |index| {
            entries
                .get(index)
                .map_or((usize::MAX, 0), |entry: &Entry| entry.position)
        };
        Ok(Self {
            positions: boundary(first)..boundary(end),
            ordinal: first,
            latest: entries.len().checked_sub(1),
            cursor: (first > 0).then(|| marker(first)),
        })
    }
}
