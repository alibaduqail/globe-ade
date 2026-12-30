//! A review tour belongs to one live thread's PR link. GitHub is read-only here.
use super::{Environment, INVALID, Reader, Reply, STALE, ThreadHandle, Workspace, github};
use crate::{
    engine::{cli::tools, lock},
    links::{
        Item, Kind,
        guide::{Failure, Guide, Run, Stop},
    },
    thread::Thread,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use uuid::Uuid;

#[cfg(test)]
mod tests;

const LINK: &str = "Choose a pull request linked to this thread on its GitHub origin.";
const REPLACED: &str = "A newer guide request has replaced this one.";
const BATCH_FULL: &str = "No time left to start this guide. Retry it in a smaller batch.";
// The write transport allows 450s. Leave time for the reply, and only start a
// reader with room for its 55s budget plus a final 30s GitHub CLI call.
const BATCH_BUDGET: Duration = Duration::from_secs(430);
const READER_BUDGET: Duration = Duration::from_secs(85);
const SAVE: &str =
    "Globe could not confirm that the tour was saved. Read the guide before retrying.";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadGuide {
    environment_id: Option<Environment>,
    #[serde(flatten)]
    target: Target,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WriteGuides {
    environment_id: Option<Environment>,
    pull_requests: Vec<Target>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    url: Option<String>,
    host: Option<String>,
    repository: Option<String>,
    number: Option<u64>,
}

impl Target {
    fn check_size(&self) -> Result<(), String> {
        if self.url.as_ref().is_some_and(|s| s.len() > 2048)
            || self.repository.as_ref().is_some_and(|s| s.len() > 256)
            || self.host.as_ref().is_some_and(|s| s.len() > 256)
        {
            return Err(
                "Use a PR URL up to 2048 bytes and host and repository names up to 256 bytes."
                    .into(),
            );
        }
        Ok(())
    }

    fn resolve(&self, repo: &str, fallback: Option<u64>) -> Result<Item, String> {
        let item = if let Some(url) = &self.url {
            Item::parse(Kind::Pull, url)?
        } else {
            let number = self
                .number
                .or(fallback)
                .ok_or("Supply the linked PR number or URL.")?;
            Item::parse(
                Kind::Pull,
                &format!("https://github.com/{repo}/pull/{number}"),
            )?
        };
        if !item.url.starts_with("https://github.com/")
            || self
                .host
                .as_ref()
                .is_some_and(|s| !s.eq_ignore_ascii_case("github.com"))
            || self
                .repository
                .as_ref()
                .is_some_and(|s| !s.eq_ignore_ascii_case(&item.repository))
            || self.number.is_some_and(|n| n != item.number)
        {
            return Err(LINK.into());
        }
        Ok(item)
    }

    fn failed(&self, detail: String) -> Value {
        json!({"host":self.host.as_deref().unwrap_or_default(),
            "repository":self.repository.as_deref().unwrap_or_default(),
            "number":self.number.unwrap_or_default(),
            "url":self.url.as_deref().unwrap_or_default(),"outcome":"failed","detail":detail})
    }
}

fn identity(item: &Item) -> Value {
    json!({"url":item.url, "host":"github.com","repository":item.repository,"number":item.number})
}

struct Session<'a> {
    parent: &'a ThreadHandle,
    key: &'a str,
    workspace: Workspace,
    turn: usize,
    write: bool,
}

impl<'a> Session<'a> {
    fn open(parent: &'a ThreadHandle, key: &'a str, write: bool) -> Result<Self, String> {
        let session = Self {
            parent,
            key,
            write,
            workspace: super::active(parent, key)?,
            turn: parent.read(|t| t.record().turn_count()),
        };
        session.read(|_| Ok(()))?;
        Ok(session)
    }

    fn check(&self, thread: &Thread) -> Result<(), String> {
        let record = thread.record();
        let running = thread.agent_modes().ok_or(STALE)?;
        if !thread.permits_tools(self.key)
            || !thread.open()
            || thread.session_lost()
            || thread.stopping()
            || record.board_agent().is_some()
            || crate::engine::space_id(&record.project) != self.parent.slot.space
            || record.turn_count() != self.turn
            || !record.session.turn_open()
            || thread.workspace().as_ref() != Some(&self.workspace)
            || (self.write
                && (tools::is_plan(thread)
                    || thread.held()
                    || record.origin.is_some()
                    || running != (record.permissions, record.interaction)))
        {
            return Err(STALE.into());
        }
        let policy = globe_core::policy::current();
        policy.check_mode(record.permissions)?;
        policy.check_mode(running.0)?;
        self.parent
            .engine
            .catalog()
            .check_policy(thread.active_choice())?;
        let lists = lock(&self.parent.engine.0.lists);
        if !lists
            .spaces
            .iter()
            .any(|s| s.root == record.project && self.parent.in_project(&lists, s))
        {
            return Err(STALE.into());
        }
        Ok(())
    }

    fn read<T>(&self, read: impl FnOnce(&Thread) -> Result<T, String>) -> Result<T, String> {
        self.parent
            .read_open(|t| {
                self.check(t)?;
                read(t)
            })
            .ok_or(STALE)?
    }

    fn reader(&self) -> Result<Reader, String> {
        #[cfg(not(test))]
        {
            Reader::open(&self.workspace, None)
        }
        #[cfg(test)]
        Reader::with_program(
            &self.workspace,
            self.workspace
                .path()
                .parent()
                .ok_or(STALE)?
                .join("fixture-gh"),
        )
    }

    fn linked(&self, item: &Item) -> Result<(), String> {
        self.read(|t| {
            t.links()
                .iter()
                .any(|i| i.same(item))
                .then_some(())
                .ok_or_else(|| LINK.into())
        })
    }

    fn write_one(
        &self,
        reader: &Reader,
        item: &Item,
        deadline: Instant,
    ) -> Result<&'static str, String> {
        use async_io::{Timer, block_on};
        use futures_lite::future::FutureExt;

        if !item.in_project(reader.repository()) {
            return Err(LINK.into());
        }
        // Claim the metadata read before it can block. Keep the active tour until a
        // different revision is confirmed, including when another writer joins it.
        let id = Uuid::new_v4();
        {
            let mut inner = self.parent.lock();
            if inner.closed {
                return Err(STALE.into());
            }
            self.check(&inner.thread)?;
            inner.thread.guide_target(item).ok_or(LINK)?.guide_request = Some(id);
        }
        let pull = reader.pull(Some(item.number), false)?;
        let (head, base) = revision(&pull)?;
        let run = Run {
            head: head.into(),
            base: base.into(),
            started: jiff::Timestamp::now().to_string(),
            id,
        };
        let started = self
            .parent
            .act(crate::engine::By::Engine, |inner| -> Result<_, String> {
                if inner.closed {
                    return Err(STALE.into());
                }
                self.check(&inner.thread)?;
                let link = inner.thread.guide_target(item).ok_or(LINK)?;
                if link
                    .generating
                    .as_ref()
                    .is_some_and(|r| r.head == run.head && r.base == run.base)
                {
                    return Ok(false);
                }
                if link.guide_request != Some(id) {
                    return Err(REPLACED.into());
                }
                link.generating = Some(Box::new(run.clone()));
                inner.thread.guide_changed();
                Ok(true)
            })?;
        if !started {
            return Ok("running");
        }

        let generated = self.generate(&pull, &run, item);
        let (send, saved) = async_channel::bounded(1);
        let outcome = self
            .parent
            .act(crate::engine::By::Engine, |inner| -> Result<_, String> {
                let authorized = if inner.closed {
                    Err(STALE.into())
                } else {
                    self.check(&inner.thread)
                };
                let link = inner.thread.guide_target(item).ok_or(LINK)?;
                if link.generating.as_ref().is_none_or(|r| r.id != run.id) {
                    return Err(REPLACED.into());
                }
                link.generating = None;
                if let Err(error) = authorized {
                    inner.thread.guide_changed();
                    return Err(error);
                }
                let outcome = match generated {
                    Ok(guide) => {
                        link.guide = Some(Box::new(guide));
                        link.guide_failure = None;
                        Ok("started")
                    }
                    Err(error) => {
                        let detail = super::clean_tracker_text(&error, 512);
                        link.guide_failure = Some(Box::new(Failure {
                            head: run.head,
                            failed: jiff::Timestamp::now().to_string(),
                            detail: detail.clone(),
                        }));
                        Err(detail)
                    }
                };
                inner.thread.guide_changed();
                let saving = inner.thread.begin_save().ok_or(SAVE)?;
                self.parent
                    .wait_for(crate::engine::Reply::Save(saving, Some(send)));
                Ok(outcome)
            })?;
        block_on(async {
            async { saved.recv().await.map_err(|_| SAVE)?.map_err(|_| SAVE) }
                .or(async {
                    Timer::at(deadline).await;
                    Err(SAVE)
                })
                .await
        })?;
        self.linked(item)?;
        outcome
    }

    fn generate(
        &self,
        pull: &github::Inspection<'_>,
        run: &Run,
        item: &Item,
    ) -> Result<Guide, String> {
        let count = pull.data()["changedFiles"].as_u64().ok_or(INVALID)?;
        let mut stops = Vec::new();
        for page in 0..count.div_ceil(github::FILES_PER_PAGE).min(4) {
            self.linked(item)?;
            // Inspection::files rechecks both GitHub revisions after fetching a page.
            let changes = pull.files(page)?;
            stops.extend(
                changes
                    .into_iter()
                    .filter_map(|c| Stop::from_change(c, page)),
            );
        }
        Guide::build(run, count, stops)
    }
}

fn revision<'a>(pull: &'a github::Inspection<'_>) -> Result<(&'a str, &'a str), String> {
    let head = pull.data()["headRefOid"].as_str().ok_or(INVALID)?;
    let base = pull.data()["baseRefOid"]
        .as_str()
        .filter(|s| matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or(INVALID)?;
    Ok((head, base))
}

impl ReadGuide {
    pub(in crate::engine::cli) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
    ) -> Result<Reply, String> {
        self.target.check_size()?;
        let session = Session::open(parent, key, false)?;
        let reader = session.reader()?;
        let branch = self.target.url.is_none() && self.target.number.is_none();
        let cached = session.read(|t| {
            if !t
                .links()
                .iter()
                .any(|item| item.in_project(reader.repository()))
            {
                return Err(LINK.into());
            }
            Ok(t.record().pull.as_ref().map(|p| p.number))
        })?;
        let fallback = if branch && cached.is_none() {
            Some(reader.branch_number()?)
        } else {
            cached
        };
        let item = self.target.resolve(reader.repository(), fallback)?;
        if !item.in_project(reader.repository()) {
            return Err(LINK.into());
        }
        session.linked(&item)?;
        let detail = reader.pull(Some(item.number), false)?;
        let (head, base) = revision(&detail)?;
        session.read(|thread| {
            if branch && thread.record().pull.as_ref().map(|p| p.number) != cached {
                return Err(STALE.into());
            }
            let link = thread.links().iter().find(|i| i.same(&item)).ok_or(LINK)?;
            let guide = link.guide.as_deref();
            let mut result = identity(link);
            result["currentHeadSha"] = json!(head);
            result["stale"] = json!(guide.is_some_and(|g| g.head != head || g.base != base));
            result["guide"] = guide.map_or(Value::Null, Guide::wire);
            result["run"] = if let Some(run) = &link.generating {
                json!({"_tag":"Running","headSha":run.head,"startedAt":run.started})
            } else if let Some(failure) = &link.guide_failure {
                json!({"_tag":"Failed","headSha":failure.head,"failedAt":failure.failed,"detail":failure.detail})
            } else { Value::Null };
            Ok(Reply::Tool(result))
        })
    }
}

impl WriteGuides {
    pub(in crate::engine::cli) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
    ) -> Result<Reply, String> {
        if !(1..=20).contains(&self.pull_requests.len()) {
            return Err("Choose 1 to 20 linked pull requests.".into());
        }
        for target in &self.pull_requests {
            target.check_size()?;
        }
        let session = Session::open(parent, key, true)?;
        self.write(&session, Instant::now() + BATCH_BUDGET)
    }

    fn write(self, session: &Session<'_>, deadline: Instant) -> Result<Reply, String> {
        let mut repository = None;
        let mut guides = Vec::new();
        for target in self.pull_requests {
            if deadline.saturating_duration_since(Instant::now()) < READER_BUDGET {
                guides.push(target.failed(BATCH_FULL.into()));
                continue;
            }
            let result = session.reader().and_then(|reader| {
                // A changed origin must not redirect number-only targets mid-batch.
                let repo = repository.get_or_insert_with(|| reader.repository().to_owned());
                if !repo.eq_ignore_ascii_case(reader.repository()) {
                    return Err(LINK.into());
                }
                target.resolve(repo, None).map(|item| (reader, item))
            });
            let (reader, item) = match result {
                Ok(pair) => pair,
                Err(detail) => {
                    guides.push(target.failed(detail));
                    continue;
                }
            };
            let mut result = identity(&item);
            let (outcome, detail) = match session.write_one(&reader, &item, deadline) {
                Ok(outcome) => (outcome, None),
                Err(detail) => ("failed", Some(detail)),
            };
            result["outcome"] = json!(outcome);
            result["detail"] = json!(detail);
            guides.push(result);
        }
        session.read(|_| Ok(Reply::Tool(json!({"guides":guides}))))
    }
}
