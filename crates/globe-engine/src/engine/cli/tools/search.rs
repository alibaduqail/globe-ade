use super::{Reply, Thread, ThreadHandle, independent};
use globe_core::{
    portable::shareable_text,
    session::{ItemContent, Turn, TurnState},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Search {
    query: String,
    limit: Option<usize>,
    offset: Option<usize>,
    project_id: Option<String>,
    environment_id: Option<String>,
}

impl Search {
    pub(super) fn run(self, parent: &ThreadHandle, key: &str) -> Result<Reply, String> {
        independent::require_history(parent)?;
        let active = || {
            parent.read_open(|t| t.permits_tools(key) && t.open() && t.shares_history())
                == Some(true)
        };
        if !active() {
            return Err("Search is unavailable for this session.".into());
        }
        let result = self.page(parent)?;
        if !active() {
            return Err("Search is unavailable for this session.".into());
        }
        Ok(Reply::Tool(result))
    }

    fn page(self, parent: &ThreadHandle) -> Result<Value, String> {
        let query = self.query.trim();
        let limit = self.limit.unwrap_or(20);
        if !(2..=200).contains(&query.encode_utf16().count()) || !(1..=50).contains(&limit) {
            return Err("Use a query of 2 to 200 characters and a limit from 1 to 50.".into());
        }
        let project = &parent.slot.space;
        if self.project_id.as_ref().is_some_and(|id| id != project)
            || self
                .environment_id
                .as_deref()
                .is_some_and(|id| id != "local")
        {
            return Err("Search only the current local project.".into());
        }
        let query = fold(&compact(query));
        let offset = self.offset.unwrap_or(0);
        let mut skip = offset;
        let mut matches = Vec::new();
        let mut others = parent.engine.slots();
        others.retain(|s| s.space == *project && s.id != parent.id());
        others.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        let handles = others.into_iter().map(|s| parent.engine.handle(s));
        for handle in std::iter::once(parent.clone()).chain(handles) {
            let Some((transcript, title_hit)) = handle
                .read_open(|thread| {
                    in_scope(parent, thread)
                        .then(|| (thread.transcript(), title_matches(thread, &query)))
                })
                .flatten()
            else {
                continue;
            };
            let session = transcript
                .read()
                .map_err(|_| "Could not read a conversation.")?;
            let mut turns = session
                .turns()
                .iter()
                .enumerate()
                .rev()
                .filter_map(|(index, turn)| {
                    let (source, snippet) = matching(turn, &query)?;
                    Some(Hit::Message {
                        index,
                        source,
                        snippet,
                    })
                })
                .peekable();
            // A title often repeats the first prompt. Prefer a link to the actual turn.
            let title = title_hit
                && turns.peek().is_none()
                && session
                    .turns()
                    .iter()
                    .any(|turn| matches!(turn.state, TurnState::Finished(_)));
            let mut page = Vec::new();
            for hit in turns.chain(title.then_some(Hit::Title)) {
                if skip > 0 {
                    skip -= 1;
                    continue;
                }
                page.push(hit);
                if matches.len() + page.len() > limit {
                    break;
                }
            }
            if page.is_empty() {
                continue;
            }
            handle.read_open(|thread| {
                if in_scope(parent, thread) {
                    let title = &thread.record().title;
                    let safe = if shareable_text(title) {
                        Thread::search_text(title, true)
                            .chars()
                            .take(120)
                            .collect::<String>()
                    } else {
                        "Conversation".into()
                    };
                    matches.extend(
                        page.into_iter()
                            .map(|hit| hit.render(thread, project, &safe)),
                    );
                }
            });
            if matches.len() > limit {
                break;
            }
        }
        let more = matches.len() > limit;
        matches.truncate(limit);
        Ok(
            json!({"currentThreadId":parent.id(),"matches":matches,"hasMore":more,
            "nextOffset":more.then(|| offset.saturating_add(limit))}),
        )
    }
}

enum Hit {
    Title,
    Message {
        index: usize,
        source: &'static str,
        snippet: String,
    },
}

impl Hit {
    fn render(self, thread: &Thread, project: &str, title: &str) -> Value {
        let id = thread.id();
        let address = format!("globe://threads/{project}/{id}");
        match self {
            Self::Title => json!({
                "threadId":id, "projectId":project, "title":title,
                "source":"title", "link":format!("[Open thread]({address})"),
            }),
            Self::Message {
                index,
                source,
                snippet,
            } => {
                let turn = index + 1;
                let at = thread
                    .record()
                    .sources
                    .get(&index)
                    .and_then(|s| s.at_ms)
                    .and_then(|ms| i64::try_from(ms).ok())
                    .and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok())
                    .map(|at| at.to_string());
                json!({
                    "threadId":id, "projectId":project, "title":title, "source":source,
                    "turn":turn, "snippet":snippet, "messageCreatedAt":at,
                    "link":format!("[Open turn {turn}]({address}?turn={turn})"),
                })
            }
        }
    }
}

fn title_matches(thread: &Thread, query: &str) -> bool {
    let record = thread.record();
    (!record.untitled() && snippet(&record.title, query, true).is_some())
        || record
            .worktree()
            .is_some_and(|w| snippet(&w.branch, query, false).is_some())
        || record
            .pull
            .as_ref()
            .is_some_and(|pr| format!("#{}", pr.number).contains(query))
}

fn in_scope(parent: &ThreadHandle, thread: &Thread) -> bool {
    thread.open()
        && thread.shares_history()
        && (thread.id() == parent.id()
            || thread.record().delegated_by() == Some(parent.id())
            || independent::owned(parent, thread, false).is_some())
}

impl ThreadHandle {
    /// Resolving a link is a separate user action. Grants may have changed since search.
    pub fn allows_thread_link(&self, target: &Self, turn: Option<usize>) -> bool {
        if self.slot.space != target.slot.space
            || !std::sync::Arc::ptr_eq(&self.engine.0, &target.engine.0)
            || self.read_open(|t| t.open() && t.shares_history()) != Some(true)
        {
            return false;
        }
        target.read_open(|t| {
            if !in_scope(self, t) {
                return false;
            }
            let record = t.record();
            turn.is_none_or(|number| {
                (1..=record.turn_count()).contains(&number)
                    && (!record.opened()
                        || matches!(
                            record.session.turns()[number - 1].state,
                            TurnState::Finished(_)
                        ))
            })
        }) == Some(true)
    }
}

fn compact(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn fold(text: &str) -> String {
    text.chars()
        .map(|c| c.to_lowercase().next().unwrap_or(c))
        .collect()
}

fn snippet(raw: &str, query: &str, prompt: bool) -> Option<String> {
    if raw.len() > 128 * 1024 {
        return None;
    }
    let text = Thread::search_text(raw, prompt);
    if !shareable_text(&text) {
        return None;
    }
    let line = compact(&text);
    let folded = fold(&line);
    let offset = folded.find(query).or_else(|| {
        let mut terms = query.split_whitespace();
        let first = folded.find(terms.next()?)?;
        terms.all(|word| folded.contains(word)).then_some(first)
    })?;
    let start = folded[..offset].chars().count().saturating_sub(16);
    let mut units = 0;
    Some(
        line.chars()
            .skip(start)
            .take_while(|c| {
                units += c.len_utf16();
                units <= 240
            })
            .collect(),
    )
}

fn matching(turn: &Turn, query: &str) -> Option<(&'static str, String)> {
    if !matches!(turn.state, TurnState::Finished(_)) {
        return None;
    }
    for (_, followups, item) in turn.entries().rev() {
        if let Some(item) = item
            && let ItemContent::Text(text) = &item.content
            && let Some(hit) = snippet(text, query, false)
        {
            return Some(("assistant", hit));
        }
        for index in followups.rev() {
            if let Some(hit) = snippet(&turn.followups[index].text, query, true) {
                return Some(("user", hit));
            }
        }
    }
    snippet(turn.prompt.as_deref()?, query, true).map(|hit| ("user", hit))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{engine::Engine, history::Record, models::Model};

    fn search(parent: &ThreadHandle, args: Value) -> Value {
        serde_json::from_value::<Search>(args)
            .unwrap()
            .page(parent)
            .unwrap()
    }

    #[test]
    fn title_matches_and_request_limits_use_the_callers_project() {
        let engine = Engine::new(None);
        let mut record = Record::new("/project".into());
        record.history_off = false;
        record
            .session
            .import_exchange("Public query".into(), "Done".into());
        record.title = "Gauge calibration".into();
        let parent = engine.adopt(record, Model::default());
        let page = search(
            &parent,
            json!({"projectId":parent.slot.space,"query":"  Gauge  "}),
        );
        assert_eq!(page["matches"][0]["source"], "title");
        assert_eq!(page["matches"][0]["title"], "Gauge calibration");
        assert!(
            !page["matches"][0]["link"]
                .as_str()
                .unwrap()
                .contains("?turn=")
        );
        for args in [
            json!({"query":"ab","projectId":"foreign"}),
            json!({"query":"ab","environmentId":"linked"}),
            json!({"query":"ab","threadId":parent.id()}),
            json!({"query":"ab","limit":0}),
            json!({"query":"ab","limit":51}),
            json!({"query":"ab","offset":-1}),
            json!({"query":"  x "}),
            json!({"query":"🍀".repeat(101)}),
        ] {
            assert!(
                serde_json::from_value::<Search>(args)
                    .ok()
                    .and_then(|r| r.page(&parent).ok())
                    .is_none()
            );
        }
    }

    #[test]
    fn accepted_followups_are_searchable_in_order_without_private_data() {
        use globe_core::session::{BlockContent, Command, Event, Outcome, Picture, ToolCallId};
        let engine = Engine::new(None);
        let mut record = Record::new("/project".into());
        record.history_off = false;
        record.draft = "unseen draft".into();
        record.queue = serde_json::from_value(json!([{
            "text":"unseen waiting in queue", "model":Model::default(), "permissions":record.permissions
        }])).unwrap();
        assert_eq!(record.queue.len(), 1);
        let call = ToolCallId::new("hidden");
        let block = |id: u64| serde_json::from_value(id.into()).unwrap();
        for event in [
            Event::Sent(Command::Prompt("Start here".into())),
            Event::BlockCompleted {
                block: block(1),
                content: BlockContent::Text("Working".into()),
                aborted: false,
            },
            Event::Attached {
                pictures: vec![Picture {
                    document: None,
                    file: "unseen.png".into(),
                    width: 2,
                    height: 2,
                }],
            },
            Event::Sent(Command::Steer {
                turn: "active".into(),
                text: "Use evergreen".into(),
            }),
            Event::BlockCompleted {
                block: block(2),
                content: BlockContent::Thinking("unseen thought".into()),
                aborted: false,
            },
            Event::BlockCompleted {
                block: block(3),
                content: BlockContent::ToolCall {
                    name: "Shell".into(),
                    call: call.clone(),
                    input: json!({"command":"unseen argument"}),
                },
                aborted: false,
            },
            Event::ToolFinished {
                call,
                output: "unseen output".into(),
                is_error: false,
            },
            Event::BlockCompleted {
                block: block(4),
                content: BlockContent::Text("Finished".into()),
                aborted: false,
            },
            Event::TurnFinished {
                outcome: Outcome::Completed,
            },
        ] {
            record.session.apply(event);
        }
        record.session.import_exchange(
            "Look @/unseen/pasted/pasted-2.txt".into(),
            "Authorization: Bearer unseen".into(),
        );
        let parent = engine.adopt(record, Model::default());
        let result = search(&parent, json!({"query":"evergreen"}));
        assert_eq!(result["matches"][0]["source"], "user");
        assert_eq!(result["matches"][0]["turn"], 1);
        let read = parent.read(|t| t.read_handoff(1, 0).unwrap());
        let messages = &read["messages"];
        assert_eq!(messages[1]["text"], "Working");
        assert_eq!(messages[2]["text"], "Use evergreen");
        assert_eq!(messages[2]["attachments"], 1);
        assert_eq!(messages[3]["role"], "activity");
        assert_eq!(messages[4]["text"], "Finished");
        assert!(!read.to_string().contains("unseen"));
        assert_eq!(
            search(&parent, json!({"query":"unseen"}))["matches"],
            json!([])
        );
    }

    #[test]
    fn only_the_callers_own_tasks_and_supervised_launches_are_in_scope() {
        use crate::{
            engine::SupervisedId,
            history::{Delegation, Delivered, Delivery, Parent, Visibility},
        };
        let engine = Engine::new(None);
        let home = || {
            let mut r = Record::new("/project".into());
            r.history_off = false;
            r.session.import_exchange("Find this".into(), "Done".into());
            r
        };
        let parent = engine.adopt(home(), Model::default());
        let unrelated = engine.adopt(home(), Model::default());
        let task = |owner: &ThreadHandle| {
            let mut r = home();
            r.parent = Some(Parent {
                thread: owner.id().into(),
                turn: 0,
                first: owner.id().into(),
                delegation: Some(Delegation {
                    run_id: "task".into(),
                    shared_root: None,
                }),
                side_chat: None,
                side_context: None,
            });
            r
        };
        let child = engine.adopt(task(&parent), Model::default());
        let launch = |owner: &ThreadHandle| {
            let mut record = home();
            record.permissions = globe_core::runtime::Permissions::Manual;
            let id = SupervisedId {
                project: owner.slot.space.clone(),
                command: "launch".into(),
                message: None,
                fingerprint: [0; 32],
                launch: true,
                launched_by: Some(owner.id().into()),
                images: vec![],
            };
            record.deliveries.push(Delivery {
                id: id.encode().unwrap(),
                turn: Some(0),
                followup: None,
                cancelled: false,
                asked: Delivered::Thread,
            });
            engine.adopt(record, Model::default())
        };
        let independent = launch(&parent);
        let foreign = launch(&unrelated);
        let mut hidden = task(&parent);
        hidden.history_off = true;
        let hidden = engine.adopt(hidden, Model::default());
        let mut archived = task(&parent);
        archived.visibility = Visibility::Archived;
        let archived = engine.adopt(archived, Model::default());
        let mut outside = task(&parent);
        outside.project = "/other".into();
        let outside = engine.adopt(outside, Model::default());
        engine.adopt(task(&unrelated), Model::default());
        engine.adopt(task(&child), Model::default());
        let find = |thread: &ThreadHandle| search(thread, json!({"query":"find"}));
        let found = find(&parent);
        let rows = found["matches"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["threadId"], parent.id());
        let second = search(&parent, json!({"query":"find","offset":1,"limit":2}));
        assert_eq!(second["matches"].as_array().unwrap(), &rows[1..]);
        for allowed in [&child, &independent] {
            assert!(rows.iter().any(|row| row["threadId"] == allowed.id()));
            assert!(parent.allows_thread_link(allowed, None));
            assert!(parent.allows_thread_link(allowed, Some(1)));
            assert!(!parent.allows_thread_link(allowed, Some(0)));
            assert!(!parent.allows_thread_link(allowed, Some(2)));
        }
        for denied in [&unrelated, &hidden, &outside, &archived, &foreign] {
            assert!(!parent.allows_thread_link(denied, None));
            assert!(!parent.allows_thread_link(denied, Some(1)));
        }
        let from_child = find(&child);
        assert!(!from_child.to_string().contains(parent.id()));
        assert!(!from_child.to_string().contains(unrelated.id()));
    }

    #[test]
    fn search_pages_by_matching_turn_and_links_to_the_excerpt() {
        let engine = Engine::new(None);
        let mut record = Record::new("/project".into());
        record.history_off = false;
        record
            .session
            .import_exchange("First needle".into(), "Done".into());
        record
            .session
            .import_exchange("Skip".into(), "Unrelated".into());
        record.session.import_exchange(
            "Last".into(),
            format!("{}Needle{}", "🍀".repeat(350), "x".repeat(300)),
        );
        let parent = engine.adopt(record, Model::default());
        let first = search(&parent, json!({"query":"NEEDLE","limit":1}));
        assert_eq!(first["currentThreadId"], parent.id());
        assert_eq!(first["matches"].as_array().unwrap().len(), 1);
        let row = &first["matches"][0];
        assert_eq!(row["source"], "assistant");
        assert_eq!(row["turn"], 3);
        assert_eq!(
            row["link"],
            format!(
                "[Open turn 3](globe://threads/{}/{}?turn=3)",
                parent.slot.space,
                parent.id()
            )
        );
        let snippet = row["snippet"].as_str().unwrap();
        assert!(snippet.contains("Needle") && snippet.encode_utf16().count() <= 240);
        assert_eq!(first["hasMore"], true);
        assert_eq!(first["nextOffset"], 1);
        let last = search(
            &parent,
            json!({"query":"needle","limit":1,"offset":first["nextOffset"]}),
        );
        assert_eq!(last["matches"][0]["turn"], 1);
        assert_eq!(last["matches"][0]["source"], "user");
        assert_eq!(last["hasMore"], false);
        assert!(last["nextOffset"].is_null());
    }
}
