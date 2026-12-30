use super::{Reply, Thread, ThreadHandle, Visibility, independent, output, tasks};
use crate::history::Record;
use globe_core::{
    portable::shareable_text,
    session::{BlockState, ItemContent, Outcome, TurnState},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{borrow::Cow, collections::VecDeque};

const UNAVAILABLE: &str = "That thread or item is no longer available.";

#[derive(Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
enum View {
    #[default]
    Messages,
    Activity,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Read {
    thread_id: String,
    turn: Option<usize>,
    item_id: Option<String>,
    text_offset: Option<usize>,
    after_position: Option<i64>,
    before_position: Option<usize>,
    limit: Option<usize>,
    run_limit: Option<usize>,
    max_chars_per_item: Option<usize>,
    #[serde(default)]
    view: View,
}

pub(super) fn run_status(state: &TurnState, waiting: bool) -> &'static str {
    match state {
        TurnState::Queued => "queued",
        TurnState::Running { .. } if waiting => "waiting",
        TurnState::Running { .. } => "running",
        TurnState::Finished(Outcome::Completed) => "completed",
        TurnState::Finished(Outcome::Interrupted) => "interrupted",
        TurnState::Finished(Outcome::Abandoned) => "cancelled",
        TurnState::Finished(Outcome::Failed { .. }) => "failed",
    }
}

impl Read {
    pub(super) fn latest(id: &str, limit: usize) -> Self {
        Self {
            thread_id: id.to_owned(),
            limit: Some(limit),
            ..Default::default()
        }
    }

    pub(super) fn run(self, parent: &ThreadHandle, key: &str) -> Result<Reply, String> {
        let id = &self.thread_id;
        let current = id == parent.id();
        let cursor = self.before_position.is_some() || self.after_position.is_some();
        if let Some(turn) = self.turn {
            if !current
                || cursor
                || self.limit.is_some()
                || self.item_id.is_some()
                || self.run_limit.is_some()
                || self.max_chars_per_item.is_some()
                || self.view != View::Messages
            {
                return Err(
                    "Read one saved turn from this conversation without page options.".into(),
                );
            }
            return parent
                .read_open(|t| {
                    if !t.permits_tools(key) || t.record().visibility == Visibility::Archived {
                        return Err(UNAVAILABLE.into());
                    }
                    t.read_handoff(turn, self.text_offset.unwrap_or_default())
                        .map(Reply::Tool)
                })
                .ok_or(UNAVAILABLE)?;
        }
        if self
            .after_position
            .is_some_and(|pos| pos < -1 || self.before_position.is_some())
            || self.item_id.is_some() && (cursor || self.limit == Some(0))
            || self.text_offset.is_some() && self.item_id.is_none()
            || self.max_chars_per_item == Some(0)
        {
            return Err(
                "Use one position cursor or an item ID. Text offsets require an item ID.".into(),
            );
        }
        let (target, child) = if current {
            (parent.clone(), false)
        } else if let Ok(target) = tasks::child(parent, id) {
            (target, true)
        } else {
            (independent::find(parent, id, false)?, false)
        };
        if !current && self.limit != Some(0) {
            let _ = target.opened().recv_blocking();
        }
        independent::actor(parent, key)?;
        let page = |t: &Thread| {
            self.page(
                t,
                child,
                super::questions::pending_ids(parent, key, t),
                parent.engine.thread_groups_enabled(),
            )
        };
        let result = if child {
            parent.read_task(&target, |t| {
                if !tasks::shared_with(t, parent) {
                    return Err(UNAVAILABLE.into());
                }
                page(t)
            })?
        } else {
            target
                .read_open(|t| {
                    if !(if current {
                        t.permits_tools(key)
                    } else {
                        independent::owned(parent, t, false).is_some()
                    }) {
                        return Err(UNAVAILABLE.into());
                    }
                    page(t).map(|(page, _)| page)
                })
                .ok_or(UNAVAILABLE)??
        };
        independent::actor(parent, key)?;
        Ok(result)
    }

    fn page(
        &self,
        t: &Thread,
        child: bool,
        questions: Vec<String>,
        groups: bool,
    ) -> Result<(Reply, bool), String> {
        if t.record().visibility == Visibility::Archived || t.record().board_agent().is_some() {
            return Err(UNAVAILABLE.into());
        }
        let limit = self.limit.unwrap_or(10).min(100);
        let Reply::Show(mut detail) = output::agent_detail(t, 0, groups)? else {
            unreachable!()
        };
        let waiting = !questions.is_empty();
        if detail.thread.waiting_for_input && !waiting {
            detail.thread.waiting_for_input = false;
            detail.thread.status = "running".into();
        }
        let id = t.id();
        let link = independent::link(&detail.thread.project_id, id);
        let mut page = json!({"threadId":id,"link":link,"status":detail.thread.status,
            "runId":detail.thread.latest_run_id,"thread":detail.thread,
            "error":detail.error.filter(|text| shareable_text(text)),
            "items":[],"messages":[],"recentRuns":[],"hasMore":false,"nextPosition":null,"earlierPosition":null});
        if child {
            page["taskId"] = json!(id);
        }
        page["thread"]["link"] = json!(link);
        page["thread"]["runCount"] = json!(t.record().turn_count());
        page["thread"]["pendingRequestCount"] = json!(questions.len());
        if waiting {
            page["thread"]["pendingQuestionRequestIds"] = json!(questions);
        }
        let model = t.active_choice();
        page["thread"]["providerInstanceId"] = json!(super::controls::instance(
            model.provider,
            model.backend.as_deref()
        ));
        page["thread"]["runtimeMode"] = json!(super::controls::runtime(t.record().permissions));
        if limit == 0 {
            return Ok((Reply::Tool(page), false));
        }
        let session = &t.record().session;
        let turns = session.turns();
        let current = turns.len().checked_sub(1);
        let active = current
            .filter(|_| session.turn_open())
            .map(|n| t.record().run_id(n));
        page["thread"]["activeRunId"] = json!(active);
        let run_count = self
            .run_limit
            .unwrap_or(
                if self.after_position.is_none() && self.before_position.is_none() {
                    5
                } else {
                    0
                },
            )
            .min(50);
        page["recentRuns"] = Value::Array(
            turns
                .iter()
                .enumerate()
                .rev()
                .take(run_count)
                .map(|(n, turn)| {
                    let status = run_status(&turn.state, Some(n)==current && waiting);
                    let source = t.record().sources.get(&n);
                    let started = source.and_then(|s|s.at_ms)
                        .and_then(|ms|i64::try_from(ms).ok())
                        .and_then(|ms|jiff::Timestamp::from_millisecond(ms).ok())
                        .map(|at|at.to_string());
                    let choice = source.map_or(model,|s| &s.model);
                    json!({"ordinal":n+1,"runId":t.record().run_id(n),"status":status,
                        "checkpointId":t.record().checkpoint_id(n),
                        "providerInstanceId":super::controls::instance(choice.provider,choice.backend.as_deref()),
                        "model":choice.id.as_deref().unwrap_or("default"),
                        "executedModel":source.map(|s|s.resolved.as_str()).filter(|s|!s.is_empty()),
                        "requestedAt":started,"startedAt":started,"completedAt":null})
                })
                .collect(),
        );
        let mut window = Page::new(self, t.record(), limit);
        window.collect(waiting);
        let delivered = window.render(&mut page)?;
        Ok((Reply::Tool(page), delivered))
    }
}

// Page offsets in T3 count UTF-16 code units. Never split an emoji, even
// when the caller asks for a single unit starting inside a surrogate pair.
fn fragment(text: &str, offset: usize, max: usize) -> (&str, Option<usize>) {
    let mut units = 0;
    let mut start = None;
    for (byte, c) in text.char_indices() {
        let width = c.len_utf16();
        if units + width > offset {
            let (first, base) = *start.get_or_insert((byte, units));
            if first != byte && units + width - base > max {
                return (&text[first..byte], Some(units));
            }
        }
        units += width;
    }
    (start.map_or("", |(first, _)| &text[first..]), None)
}

struct Row<'a> {
    position: usize,
    turn: usize,
    kind: &'static str,
    status: &'static str,
    text: Cow<'a, str>,
    workflow: Option<&'a str>,
}

struct Page<'a> {
    input: &'a Read,
    record: &'a Record,
    rows: VecDeque<Row<'a>>,
    limit: usize,
    count: usize,
    earlier: bool,
    later: bool,
    last_answer: Option<usize>,
}

impl<'a> Page<'a> {
    fn new(input: &'a Read, record: &'a Record, limit: usize) -> Self {
        Self {
            input,
            record,
            rows: VecDeque::with_capacity(limit),
            limit,
            count: 0,
            earlier: false,
            later: false,
            last_answer: None,
        }
    }

    fn collect(&mut self, waiting: bool) {
        let session = &self.record.session;
        for (n, turn) in session.turns().iter().enumerate() {
            self.last_answer = None;
            if let Some(text) = &turn.prompt {
                self.add(n, "user_message", "completed", text, None);
            }
            for (_, followups, item) in turn.entries() {
                for i in followups {
                    self.add(
                        n,
                        "user_message",
                        "completed",
                        &turn.followups[i].text,
                        None,
                    );
                }
                let Some(item) = item else { continue };
                let status = match item.state {
                    BlockState::Streaming => "running",
                    BlockState::Completed => "completed",
                    BlockState::Aborted => "interrupted",
                };
                match &item.content {
                    ItemContent::Text(text) => self.add(n, "assistant_message", status, text, None),
                    ItemContent::ToolCall(tool) => {
                        if tool.result.is_none()
                            && session
                                .requests()
                                .iter()
                                .enumerate()
                                .any(|(i, r)| r.call == tool.call && (!waiting || i != 0))
                        {
                            // Preserve later item positions without advertising private prompts.
                            self.count += 1;
                            continue;
                        }
                        let state = if tool.declined || tool.unanswered {
                            "cancelled"
                        } else if tool.result.is_none() && status == "completed" {
                            "pending"
                        } else {
                            status
                        };
                        self.add(n, "tool_call", state, &tool.name, None);
                    }
                    ItemContent::Thinking(_) => {}
                }
            }
        }
        if let Some(last) = session.turns().len().checked_sub(1) {
            for task in session.background().iter().filter(|task| task.workflow) {
                let id = task.id.as_str();
                if id.len() <= 256 && shareable_text(id) {
                    let title = if shareable_text(&task.description) {
                        task.description.as_str()
                    } else {
                        "Claude workflow"
                    };
                    self.add(last, "subagent", "running", title, Some(id));
                }
            }
        }
    }

    fn add(
        &mut self,
        turn: usize,
        kind: &'static str,
        status: &'static str,
        raw: &'a str,
        workflow: Option<&'a str>,
    ) {
        let p = self.count;
        self.count += 1;
        let user = kind == "user_message";
        let agent = kind == "assistant_message";
        if agent {
            self.last_answer = Some(p);
        }
        if !user && !agent && self.input.view != View::Activity {
            return;
        }
        if let Some(wanted) = &self.input.item_id
            && *wanted != self.id(turn, p)
        {
            return;
        }
        let fwd = self.input.after_position;
        let text = Thread::search_text(raw, user);
        if !shareable_text(&text) {
            return;
        }
        if fwd.is_some_and(|start| start >= p as i64) {
            self.earlier = true;
            return;
        }
        if self.input.before_position.is_some_and(|end| p >= end)
            || fwd.is_some() && self.rows.len() == self.limit
        {
            self.later = true;
            return;
        }
        if self.rows.len() == self.limit {
            self.rows.pop_front();
            self.earlier = true;
        }
        self.rows.push_back(Row {
            position: p,
            turn,
            kind,
            status,
            text,
            workflow,
        });
    }

    fn id(&self, turn: usize, position: usize) -> String {
        format!("{}:item:{position}", self.record.run_id(turn))
    }

    fn render(&self, page: &mut Value) -> Result<bool, String> {
        if self.input.item_id.is_some() && self.rows.is_empty() {
            return Err(UNAVAILABLE.into());
        }
        let mut items = Vec::with_capacity(self.rows.len());
        let mut messages = Vec::new();
        let mut delivered = false;
        let mut truncated = false;
        let mut budget = 120_000usize;
        let forward = self.input.after_position.is_some();
        let iter = (0..self.rows.len())
            .map(|i| &self.rows[if forward { i } else { self.rows.len() - 1 - i }]);
        for row in iter {
            if budget == 0 {
                break;
            }
            let limit = self
                .input
                .max_chars_per_item
                .unwrap_or(4_000)
                .min(20_000)
                .min(budget);
            let (text, offset) = fragment(&row.text, self.input.text_offset.unwrap_or(0), limit);
            budget = budget.saturating_sub(text.encode_utf16().count());
            let item_id = self.id(row.turn, row.position);
            let run_id = self.record.run_id(row.turn);
            let user = row.kind == "user_message";
            let mut value = json!({
                "itemId":item_id,"position":row.position,"runId":run_id,
                "type":row.kind,"text":text,"status":row.status,
                "createdBy":if user{"user"}else{"agent"},"textTruncated":offset.is_some(),
            });
            if let Some(next) = offset {
                value["nextTextOffset"] = json!(next);
                truncated = true;
            }
            if let Some(workflow) = row.workflow {
                value["subagentId"] = json!(workflow);
                value["title"] = json!("Claude workflow");
            }
            if user || row.kind == "assistant_message" {
                value["messageId"] = json!(item_id);
                let mut message =
                    json!({"role":if user{"user"}else{"assistant"},"text":text,"runId":run_id});
                if !user && let Some(id) = self.record.checkpoint_id(row.turn) {
                    message["checkpointId"] = json!(id);
                    value["checkpointId"] = json!(id);
                }
                messages.push(message);
            }
            if Some(row.position) == self.last_answer && !text.is_empty() && offset.is_none() {
                delivered = true;
            }
            items.push(value);
        }
        if !forward {
            items.reverse();
            messages.reverse();
        }
        let omitted = items.len() < self.rows.len();
        page["thread"]["itemCount"] = json!(self.count);
        if self.earlier || omitted && !forward {
            page["earlierPosition"] = items
                .first()
                .map(|v| v["position"].clone())
                .unwrap_or_default();
        }
        page["nextPosition"] = items
            .last()
            .map(|v| v["position"].clone())
            .unwrap_or_default();
        page["hasMore"] = json!(self.later || omitted && forward);
        if truncated {
            page["note"] =
                json!("Continue a cut-off item with its itemId and nextTextOffset as textOffset.");
        }
        page["messages"] = Value::Array(messages);
        page["items"] = Value::Array(items);
        Ok(delivered)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn page_offsets_match_javascript_across_surrogate_pairs() {
        assert_eq!(fragment("A😀z", 0, 2), ("A", Some(1)));
        assert_eq!(fragment("A😀z", 1, 1), ("😀", Some(3)));
        assert_eq!(fragment("A😀z", 2, 1), ("😀", Some(3)));
        assert_eq!(fragment("A😀z", 3, 1), ("z", None));
        assert_eq!(fragment("A😀z", usize::MAX, 1), ("", None));
    }
    #[test]
    fn only_a_page_returning_the_final_answer_marks_a_child_delivered() {
        let mut read = Read {
            thread_id: "thread".into(),
            ..Default::default()
        };
        for (before, max, delivered) in [(None, 2, false), (Some(1), 20, false), (None, 20, true)] {
            read.before_position = before;
            read.max_chars_per_item = Some(max);
            let record = Record::new(Default::default());
            let mut rows = Page::new(&read, &record, 1);
            rows.add(0, "user_message", "completed", "first", None);
            rows.add(0, "tool_call", "completed", "tool", None);
            rows.add(0, "assistant_message", "completed", "answer", None);
            let mut page = json!({"thread":{}});
            assert_eq!(rows.render(&mut page).unwrap(), delivered);
            assert_eq!(
                page["items"][0]["position"],
                if before.is_some() { 0 } else { 2 }
            );
        }
    }
}
