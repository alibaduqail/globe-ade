//! History fills the front of a live subscription. It never advances the live
//! sequence or restores old approvals, questions, sessions or run state.
use crate::{
    Activity, Error, Message, MessageItem, Thread, direct::HistoryClient, projection::decode,
};
use async_channel::{Receiver, TryRecvError};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum History {
    #[default]
    Complete,
    Available,
    Loading,
    Failed(Error),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Metadata {
    history_cursor: Option<String>,
    #[serde(default)]
    has_more_history: bool,
    event_log_id: Option<String>,
    history_gap_cursor: Option<String>,
}

#[derive(Default)]
pub(super) struct Window {
    cursor: Option<String>,
    event_log: Option<String>,
    loaded: HashSet<String>,
    ancestors: HashSet<String>,
    rolled_back: Rollbacks,
}

#[derive(Default, PartialEq)]
struct Rollbacks {
    runs: HashSet<String>,
    prompts: HashSet<String>,
}

impl Rollbacks {
    fn insert(&mut self, run: &str, prompt: &str) {
        self.runs.insert(run.to_owned());
        self.prompts.insert(prompt.to_owned());
    }

    fn hides(&self, message: &Message) -> bool {
        match &message.run_id {
            Some(run) => self.runs.contains(run),
            None => self.prompts.contains(&message.id),
        }
    }

    fn prune(&self, view: &mut Thread) {
        view.messages
            .retain(|m| m.thread_id != view.id || !self.hides(m));
        view.activity.retain(|a| {
            a.thread_id != view.id || a.run_id.as_ref().is_none_or(|id| !self.runs.contains(id))
        });
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Page {
    #[serde(rename = "snapshotSequence")]
    _sequence: u64,
    next_cursor: Option<String>,
    has_more_history: bool,
    #[serde(default)]
    messages: Vec<Message>,
    items: Vec<Row>,
    #[serde(default)]
    detached: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Row {
    source_thread_id: String,
    source_item_id: Option<String>,
    #[serde(default)]
    visibility: Visibility,
    item: Value,
}

#[derive(Default, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Visibility {
    #[default]
    Local,
    Inherited,
    Synthetic,
}

#[derive(Deserialize)]
pub(super) struct Identity {
    pub id: String,
    #[serde(rename = "forkedFrom")]
    fork: Option<Value>,
    #[serde(default)]
    lineage: Value,
}

fn parent(fork: &Value) -> Option<&str> {
    if fork["type"] != "run" || fork["runId"].as_str()?.is_empty() {
        return None;
    }
    fork["threadId"].as_str().filter(|id| !id.is_empty())
}

impl Row {
    fn validate(&self, thread: &str, ancestors: &mut HashSet<String>) -> Result<(), Error> {
        let source = &self.source_thread_id;
        let owner = self.item["threadId"].as_str();
        if self
            .source_item_id
            .as_ref()
            .is_some_and(|id| self.item["id"] != *id)
        {
            return Err(Error::Protocol);
        }
        if self.visibility == Visibility::Local {
            return if source == thread && owner.is_none_or(|id| id == thread) {
                Ok(())
            } else {
                Err(Error::Protocol)
            };
        }
        let target = owner.ok_or(Error::Protocol)?;
        if self.source_item_id.is_none() || source == thread {
            return Err(Error::Protocol);
        }
        if self.item["type"] == "fork" {
            // A nested fork marker belongs to its target, but names the
            // preceding source. Pages arrive newest first across this seam.
            if self.item["targetThreadId"] != target
                || parent(&self.item["source"]) != Some(source.as_str())
                || (self.visibility == Visibility::Synthetic) != (target == thread)
                || (target == thread && !ancestors.contains(source))
                || (target != thread && !ancestors.contains(target))
                || source == target
            {
                return Err(Error::Protocol);
            }
            ancestors.insert(source.clone());
        } else if self.visibility != Visibility::Inherited
            || !ancestors.contains(source)
            || target != source
        {
            return Err(Error::Protocol);
        }
        Ok(())
    }
}

pub(super) struct Pending {
    thread_id: String,
    cursor: String,
    result: Receiver<Result<Page, Error>>,
}

impl Pending {
    pub(super) fn poll(&self) -> Option<Result<Page, Error>> {
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Closed) => Some(Err(Error::Unavailable)),
            Err(TryRecvError::Empty) => None,
        }
    }
}

fn check_cursor(cursor: &Option<String>, more: bool) -> Result<(), Error> {
    if cursor.is_some() != more
        || cursor.as_ref().is_some_and(|s| {
            s.trim().is_empty() || s.len() > 4096 || s.chars().any(char::is_control)
        })
    {
        return Err(Error::Protocol);
    }
    Ok(())
}

impl Window {
    pub(super) fn rollback(&mut self, view: &mut Thread, run: &str, prompt: &str) {
        self.rolled_back.insert(run, prompt);
        self.rolled_back.prune(view);
    }

    pub(super) fn discarded(&self, run: Option<&str>) -> bool {
        run.is_some_and(|id| self.rolled_back.runs.contains(id))
    }

    pub(super) fn discarded_message(&self, message: &Message) -> bool {
        self.rolled_back.hides(message)
    }

    pub(super) fn snapshot(
        &mut self,
        view: &mut Thread,
        (mut previous, mut work): (Vec<Arc<Message>>, Vec<Arc<Activity>>),
        metadata: Metadata,
        thread: Identity,
        mut visible: Vec<Row>,
        runs: &[crate::queue::Run],
    ) -> Result<(), Error> {
        check_cursor(&metadata.history_cursor, metadata.has_more_history)?;
        if metadata.history_gap_cursor.is_some() {
            return Err(Error::Protocol);
        }
        let mut discarded = Rollbacks::default();
        for (id, prompt) in runs.iter().filter_map(crate::queue::Run::rollback) {
            discarded.insert(id, prompt);
        }
        let same_runs = self.rolled_back == discarded;
        self.rolled_back = discarded;
        if !self.rolled_back.runs.is_empty() {
            self.rolled_back.prune(view);
        }
        let prior_ancestors = std::mem::take(&mut self.ancestors);
        if thread.lineage["sideChat"] != true
            && let Some(source) = thread.fork.as_ref().and_then(parent)
            && source != thread.id
        {
            self.ancestors.insert(source.to_owned());
        }
        // In a fork only visibleTurnItems carries the ancestor's messages.
        visible.retain(|row| row.visibility != Visibility::Local);
        if !visible.is_empty() {
            self.merge(view, visible, vec![])?;
        }
        // A host can publish a new bounded snapshot on every edit. Keep the
        // prefix only when a shared message proves the two windows overlap.
        if metadata.has_more_history
            && same_runs
            && self.event_log == metadata.event_log_id
            && self.ancestors.is_empty() == prior_ancestors.is_empty()
            && self.ancestors.is_subset(&prior_ancestors)
            && let Some(first) = view.messages.first()
            && let Some(index) = previous
                .iter()
                .position(|m| m.id == first.id && m.thread_id == first.thread_id)
            && (index > 0 || self.cursor == metadata.history_cursor)
        {
            self.ancestors = prior_ancestors;
            previous.truncate(index);
            previous.append(&mut view.messages);
            view.messages = previous;
            if let Some(first) = view.activity.first()
                && let Some(index) = work
                    .iter()
                    .position(|a| a.id == first.id && a.thread_id == first.thread_id)
            {
                work.truncate(index);
            } else if !view.activity.is_empty() && self.loaded.is_empty() {
                work.clear();
            }
            work.append(&mut view.activity);
            view.activity = work;
            return Ok(());
        }
        self.loaded.clear();
        self.event_log = metadata.event_log_id;
        self.cursor = metadata.history_cursor;
        view.history = if metadata.has_more_history {
            History::Available
        } else {
            History::Complete
        };
        Ok(())
    }

    pub(super) fn start(&self, client: HistoryClient, thread_id: String) -> Result<Pending, Error> {
        let cursor = self.cursor.clone().ok_or(Error::StaleSelection)?;
        let (tx, result) = async_channel::bounded(1);
        let pending = Pending {
            thread_id: thread_id.clone(),
            cursor: cursor.clone(),
            result,
        };
        std::thread::Builder::new()
            .name("t3-history".into())
            .spawn(move || {
                let page = client.read(&thread_id, &cursor, || tx.is_closed());
                let _ = tx.try_send(page);
            })
            .map_err(|_| Error::Unavailable)?;
        Ok(pending)
    }

    pub(super) fn accepts(&self, view: &Thread, request: &Pending) -> bool {
        view.history == History::Loading
            && view.id == request.thread_id
            && self.cursor.as_ref() == Some(&request.cursor)
    }

    pub(super) fn prepend(&mut self, view: &mut Thread, page: Page) -> Result<(), Error> {
        check_cursor(&page.next_cursor, page.has_more_history)?;
        if page.detached
            || page.next_cursor.as_ref().is_some_and(|next| {
                Some(next) == self.cursor.as_ref() || self.loaded.contains(next)
            })
        {
            return Err(Error::Protocol);
        }
        self.merge(view, page.items, page.messages)?;
        if let Some(cursor) = self.cursor.take() {
            self.loaded.insert(cursor);
        }
        self.cursor = page.next_cursor;
        view.history = if page.has_more_history {
            History::Available
        } else {
            History::Complete
        };
        Ok(())
    }

    fn merge(
        &mut self,
        view: &mut Thread,
        rows: Vec<Row>,
        records: Vec<Message>,
    ) -> Result<(), Error> {
        let mut ancestors = self.ancestors.clone();
        for row in rows.iter().rev() {
            row.validate(&view.id, &mut ancestors)?;
        }
        let mut indices = HashMap::new();
        for (i, message) in records.iter().enumerate() {
            if message.id.is_empty() {
                return Err(Error::Protocol);
            }
            indices.insert((message.thread_id.clone(), message.id.clone()), i);
        }
        let mut records: Vec<_> = records.into_iter().map(Some).collect();
        let mut messages = Vec::new();
        let mut activity = Vec::new();
        for mut row in rows {
            let source = row.source_thread_id;
            if source == view.id && self.discarded(row.item["runId"].as_str()) {
                continue;
            }
            let role = match row.item["type"].as_str() {
                Some("user_message") => "user",
                Some("assistant_message") => "assistant",
                Some("fork") => continue,
                _ => {
                    if let Some(item) = Activity::from_item(row.item, &source)? {
                        activity.push(item);
                    }
                    continue;
                }
            };
            let (id, item) = MessageItem::read(&row.item).ok_or(Error::Protocol)?;
            if id.is_empty() || row.item["threadId"] != source {
                return Err(Error::Protocol);
            }
            let mut message = if let Some(i) = indices.remove(&(source.clone(), id.to_owned())) {
                records[i].take().ok_or(Error::Protocol)?
            } else {
                if row.item["textOmitted"] == true {
                    if view
                        .messages
                        .iter()
                        .any(|m| m.thread_id == source && m.id == id)
                    {
                        continue;
                    }
                    return Err(Error::Protocol);
                }
                row.item["id"] = Value::String(id.to_owned());
                row.item["role"] = Value::String(role.into());
                if role == "user" {
                    row.item["streaming"] = Value::Bool(false);
                }
                decode(row.item)?
            };
            message.item = item;
            messages.push(message);
        }
        // Older native hosts also send records without a matching item.
        for message in records.into_iter().flatten() {
            if message.thread_id != view.id {
                return Err(Error::Protocol);
            }
            messages.push(message);
        }
        messages.retain(|m| m.thread_id != view.id || !self.discarded_message(m));
        self.ancestors = ancestors;
        prepend(&mut view.messages, messages, |m| (&m.thread_id, &m.id));
        prepend(&mut view.activity, activity, |a| (&a.thread_id, &a.id));
        Ok(())
    }
}

fn prepend<T>(live: &mut Vec<Arc<T>>, page: Vec<T>, id: fn(&T) -> (&str, &str)) {
    if page.is_empty() {
        return;
    }
    let mut seen: HashSet<_> = live.iter().map(|row| id(row)).collect();
    let page: Vec<_> = page.into_iter().map(Arc::new).collect();
    let mut joined: Vec<_> = page
        .iter()
        .filter(|&row| seen.insert(id(row)))
        .cloned()
        .collect();
    joined.append(live);
    *live = joined;
}
