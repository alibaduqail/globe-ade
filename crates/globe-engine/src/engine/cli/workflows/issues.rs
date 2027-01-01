//! Tracker triggers start one run for each issue or pull request opened after
//! Globe's owner turned them on. Only the tracker read happens outside the
//! workflow lock. A run is saved in the same write as the receipt that keeps a
//! later look, a retry or a restart from starting it again.
use super::hooks::policy_check;
use super::source::{Opened, Opening};
use super::*;
use crate::engine::cli::forge::clean_tracker_text as clean;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use globe_core::git::{
    Stop, Workspace,
    github::Reader,
    issues::{Client, Filter, Host, Involvement, Issue, Service, Sort, Target},
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};

#[cfg(test)]
mod tests;

const LOOK_EVERY_MS: i64 = 60_000;
/// A search index can list an item minutes after it opened.
const LATE_MS: i64 = 10 * 60_000;
const RECEIPTS: usize = 256;
/// How many refused items a trigger names.
const REFUSED: usize = 3;
/// A hook's saved error can hold 2048 bytes.
const STATUS: usize = 1024;
const ISSUE_PAGE: usize = 50;
const ISSUE_PAGES: u32 = 2;
const PULL_PAGE: usize = 100;
const PULL_PAGES: usize = 3;
const CLOSED: &str = "Open this trigger's project in Globe so it can read the tracker.";
const ORDER: &str =
    "The tracker did not list issues newest first, so Globe could not tell which are new.";
const PAGES: &str = "GitHub said more pull requests follow but gave no way to read them.";

/// How far one trigger has read. It belongs to the owner's registration, so a
/// new definition version or a second trigger never shares it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Watch {
    /// Items opened before this were there when the owner turned the trigger on.
    floor_ms: i64,
    /// The latest opening among started items, never ahead of this computer's clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    newest_ms: Option<i64>,
    /// Items already started or turned down, by the hash in their run key.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    started: BTreeMap<String, i64>,
    /// The tracker the owner approved, such as `github.com/acme/app`. The
    /// first look after turning the trigger on reads it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    approved: Option<String>,
    /// The tracker that the pause message named. Resuming approves it and no other.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    moved: Option<String>,
    /// What started no run for good, shown until the owner resumes the trigger.
    #[serde(default, skip_serializing_if = "Passed::is_empty")]
    passed: Passed,
    /// In memory only: a failed read waits a minute, and a restart reads at once.
    #[serde(skip)]
    looked_ms: Option<i64>,
}

/// Why items were passed over. Each reason is said once, however often it recurs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Passed {
    /// The latest items the workflow refused, each with its address and why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    refused: Vec<String>,
    /// A look listed items whose opening time Globe could not read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    unread: bool,
    /// A look ended before it reached items older than the window.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    cut: bool,
    /// So many items opened at once that the receipts moved the floor.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    crowded: bool,
}

impl Passed {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    fn refuse(&mut self, url: &str, error: &str) {
        let text = line(&clean(&format!("{url} started no run. {error}"), 256), 256);
        if !text.trim().is_empty() {
            self.refused.push(text);
        }
        if self.refused.len() > REFUSED {
            self.refused.remove(0);
        }
    }

    fn lines(&self) -> Vec<String> {
        let mut lines = self.refused.clone();
        if self.unread {
            lines.push("Globe passed over items whose opening time it could not read.".into());
        }
        if self.cut {
            lines.push(
                "More items opened between two looks than one look reads, so older ones among them may have started no run."
                    .into(),
            );
        }
        if self.crowded {
            lines.push(format!(
                "More than {RECEIPTS} items opened within ten minutes, so any opened earlier that the tracker lists late start no run."
            ));
        }
        lines
    }
}

impl Watch {
    pub(super) fn new(now: Timestamp) -> Self {
        Self {
            floor_ms: now.as_millisecond(),
            newest_ms: None,
            started: BTreeMap::new(),
            approved: None,
            moved: None,
            passed: Passed::default(),
            looked_ms: None,
        }
    }

    /// Start over from `now`, as a resume or re-enabling does. Nothing opened
    /// before starts a run, and nothing that started runs again, even an item
    /// from a tracker whose clock is ahead of this one. A trigger paused by a
    /// move stays paused until its Resume, which then reads the tracker its
    /// message named.
    pub(super) fn restart(&mut self, now: Timestamp) {
        self.floor_ms = self.floor_ms.max(now.as_millisecond());
        let floor = self.floor_ms;
        self.started.retain(|_, opened| *opened >= floor);
        if let Some(moved) = self.moved.take() {
            self.approved = Some(moved);
        }
        self.passed = Passed::default();
        self.looked_ms = None;
    }

    pub(super) fn valid(&self) -> bool {
        let time = |ms: i64| Timestamp::from_millisecond(ms).is_ok();
        let tracker = |name: Option<&str>| name.is_none_or(|t| definition::label(t, 512));
        time(self.floor_ms)
            && self.newest_ms.is_none_or(time)
            && self.started.len() <= RECEIPTS
            && self.started.iter().all(|(receipt, opened)| {
                receipt.len() == 43
                    && receipt
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                    && time(*opened)
            })
            && tracker(self.approved.as_deref())
            && tracker(self.moved.as_deref())
            && self.passed.refused.len() <= REFUSED
            && self
                .passed
                .refused
                .iter()
                .all(|text| definition::label(text, 256))
    }

    /// Earlier items start nothing: they were there first, or a started item
    /// opened long enough after them that a late search result is ruled out.
    fn lower(&self) -> i64 {
        self.newest_ms
            .map_or(self.floor_ms, |newest| self.floor_ms.max(newest - LATE_MS))
    }

    /// When to read next. A read stamped ahead of the clock, as after the
    /// clock moved back, is due at once rather than when the clock catches up.
    fn next_look(&self, now: i64) -> i64 {
        match self.looked_ms {
            Some(at) if at <= now => at.saturating_add(LOOK_EVERY_MS),
            _ => 0,
        }
    }

    fn due(&self, now: i64) -> bool {
        self.next_look(now) <= now
    }

    fn is_fresh(&self, item: &Found) -> bool {
        item.opened_ms >= self.lower() && !self.started.contains_key(&item.receipt)
    }

    /// New items in the order they opened, each once.
    fn fresh(&self, found: Vec<Found>) -> Vec<Found> {
        let mut fresh: Vec<_> = found
            .into_iter()
            .filter(|item| self.is_fresh(item))
            .collect();
        fresh.sort_by(|a, b| {
            a.opened_ms
                .cmp(&b.opened_ms)
                .then_with(|| a.receipt.cmp(&b.receipt))
        });
        let mut seen = HashSet::new();
        fresh.retain(|item| seen.insert(item.receipt.clone()));
        fresh
    }

    /// Nothing in the look would change this trigger.
    fn settled_by(&self, look: &Look) -> bool {
        self.approved
            .as_deref()
            .is_some_and(|approved| same_tracker(approved, &look.tracker))
            && (!look.unread || self.passed.unread)
            && (!look.cut || self.passed.cut)
            && !look.found.iter().any(|item| self.is_fresh(item))
    }

    /// True when the receipts ran out and moved the floor past what they dropped.
    fn mark(&mut self, receipt: String, opened_ms: i64, now: i64) -> bool {
        self.started.insert(receipt, opened_ms);
        // A tracker clock ahead of this one must not hide what opens next.
        let opened = opened_ms.min(now);
        self.newest_ms = Some(self.newest_ms.map_or(opened, |n| n.max(opened)));
        let lower = self.lower();
        self.started.retain(|_, opened| *opened >= lower);
        let mut crowded = false;
        while self.started.len() > RECEIPTS {
            let Some(oldest) = self.started.values().min().copied() else {
                break;
            };
            // What leaves the receipts leaves the window with them, so it
            // never starts twice. An unseen item from that moment is passed over.
            self.started.retain(|_, opened| *opened > oldest);
            self.floor_ms = self.floor_ms.max(oldest.saturating_add(1));
            crowded = true;
        }
        crowded
    }
}

/// One listed item and the payload its run would get.
pub(super) struct Found {
    receipt: String,
    /// The latest moment it may have opened.
    opened_ms: i64,
    url: String,
    payload: Value,
}

impl Found {
    fn new(url: String, opened_ms: i64, payload: Value) -> Self {
        // Trackers ignore case in their addresses, so a remote renamed to
        // other capitals still names the same item.
        let identity = format!("opened:{}", url.to_ascii_lowercase());
        Self {
            receipt: URL_SAFE_NO_PAD.encode(Sha256::digest(identity.as_bytes())),
            opened_ms,
            url,
            payload,
        }
    }
}

/// What one read of a tracker found.
pub(super) struct Look {
    /// Where it read, such as `github.com/acme/app` or `jira:acme.atlassian.net/ENG`.
    tracker: String,
    found: Vec<Found>,
    /// It listed items whose opening time Globe could not read, and so could not place.
    unread: bool,
    /// It stopped at its page limit before it reached older items.
    cut: bool,
}

impl Look {
    fn new(tracker: String) -> Self {
        Self {
            tracker: line(&tracker, 512),
            found: Vec::new(),
            unread: false,
            cut: false,
        }
    }
}

/// A read to make outside the lock, with what it must still match afterwards.
pub(super) struct Job {
    id: String,
    revision: u64,
    project: String,
    opening: Opened,
    lower_ms: i64,
}

impl Book {
    /// Enabling workflows again starts nothing for what opened while they were off.
    pub(super) fn skip_disabled_openings(&mut self, now: Timestamp) {
        for watch in self
            .hooks
            .iter_mut()
            .filter_map(|entry| entry.watch.as_mut())
        {
            watch.restart(now);
        }
    }

    /// When the next tracker trigger in scope should read.
    pub(super) fn look_due(&self, project: Option<&str>, now: Timestamp) -> Option<i64> {
        if !self.enabled || policy_check().is_err() {
            return None;
        }
        let now = now.as_millisecond();
        self.hooks
            .iter()
            .filter(|entry| !entry.hook.paused && project.is_none_or(|p| p == entry.hook.project))
            .filter_map(|entry| entry.watch.as_ref())
            .map(|watch| watch.next_look(now))
            .min()
    }

    /// Show a look's problem and what the trigger passed over. True when it changed.
    fn noted(&mut self, index: usize, problem: Option<&str>) -> bool {
        let entry = &mut self.hooks[index];
        let Some(watch) = &entry.watch else {
            return false;
        };
        let shown = status(problem, watch);
        if entry.hook.error == shown {
            return false;
        }
        entry.hook.error = shown;
        true
    }

    /// Start a run for each new item the look found. True when anything changed.
    fn absorb(&mut self, index: usize, look: Look, now: Timestamp) -> Result<bool, String> {
        let hook = self.hooks[index].hook.clone();
        let Some(mut watch) = self.hooks[index].watch.clone() else {
            return Ok(false);
        };
        let Look {
            tracker,
            found,
            unread,
            cut,
        } = look;
        if let Some(approved) = watch.approved.clone()
            && !same_tracker(&approved, &tracker)
        {
            // The owner approved one tracker. Another one needs their Resume,
            // and that Resume approves only the one named here.
            let message = format!(
                "This trigger read {approved}, and its project now uses {tracker}. Resume it to read {tracker} instead."
            );
            watch.moved = Some(tracker);
            let entry = &mut self.hooks[index];
            entry.hook.paused = true;
            entry.hook.revision = entry
                .hook
                .revision
                .checked_add(1)
                .ok_or("This trigger changed too often.")?;
            entry.hook.tracker = Some(approved);
            entry.watch = Some(watch);
            self.noted(index, Some(message.as_str()));
            return Ok(true);
        }
        let approved = watch.approved.get_or_insert(tracker).clone();
        let definition = self.definition(&hook.workflow, Some(hook.version))?.clone();
        let ms = now.as_millisecond();
        let mut started = false;
        let mut waiting = None;
        for Found {
            receipt,
            opened_ms,
            url,
            payload,
        } in watch.fresh(found)
        {
            let key = format!("trigger:hook:{}:{receipt}", hook.id);
            if !self
                .runs
                .iter()
                .any(|run| run.key.as_deref() == Some(key.as_str()))
            {
                // A full history leaves the item for a later look.
                if let Err(error) = self.can_start() {
                    waiting = Some(error);
                    break;
                }
                match Entry::new(
                    self,
                    &definition,
                    StartScope::Project(Some(hook.project.clone())),
                    Some(key),
                    Some(url.clone()),
                    payload,
                    now,
                ) {
                    Ok(run) => {
                        self.runs.insert(0, run);
                        started = true;
                    }
                    // Passed over for good, so it doesn't hold back the ones after it.
                    Err(error) => watch.passed.refuse(&url, &error),
                }
            }
            let crowded = watch.mark(receipt, opened_ms, ms);
            watch.passed.crowded |= crowded;
        }
        watch.passed.unread |= unread;
        watch.passed.cut |= cut;
        let entry = &mut self.hooks[index];
        let shown = entry.hook.tracker.as_ref() != Some(&approved);
        entry.hook.tracker = Some(approved);
        let moved = entry.watch.as_ref() != Some(&watch);
        entry.watch = Some(watch);
        let noted = self.noted(index, waiting.as_deref());
        Ok(started || shown || moved || noted)
    }
}

impl Engine {
    /// Read the most overdue tracker. The host admits just one reader at a
    /// time, independently of agents, timers and cancellation deadlines.
    pub(super) fn look_for_openings(&self, now: Timestamp) -> Result<(), String> {
        if let Some(job) = self.due_look(now)? {
            let look = self.look(&job);
            self.settle_look(job, look, now)?;
        }
        Ok(())
    }

    /// The trigger in scope that waited longest, marked as read now.
    pub(super) fn due_look(&self, now: Timestamp) -> Result<Option<Job>, String> {
        let mut registry = lock(self.workflow_store()?);
        if registry.closed
            || lock(&self.0.lists).closed
            || !registry.book.enabled
            || policy_check().is_err()
        {
            return Ok(None);
        }
        let ms = now.as_millisecond();
        let scope = registry.hook_project.clone();
        let book = &mut registry.book;
        let Some((_, index)) = book
            .hooks
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| {
                let watch = entry.watch.as_ref()?;
                (!entry.hook.paused
                    && scope.as_deref().is_none_or(|p| p == entry.hook.project)
                    && watch.due(ms))
                .then_some((watch.looked_ms, index))
            })
            .min()
        else {
            return Ok(None);
        };
        let entry = &book.hooks[index];
        let job = book
            .definition(&entry.hook.workflow, Some(entry.hook.version))
            .ok()
            .and_then(|definition| definition.opening(&entry.hook.name))
            .zip(entry.watch.as_ref())
            .map(|(opening, watch)| Job {
                id: entry.hook.id.clone(),
                revision: entry.hook.revision,
                project: entry.hook.project.clone(),
                opening: opening.clone(),
                lower_ms: watch.lower(),
            });
        if let Some(watch) = &mut book.hooks[index].watch {
            watch.looked_ms = Some(ms);
        }
        Ok(job)
    }

    /// Read the tracker of the project the owner approved, as it is now: the
    /// one saved for the project on this computer, or else its remote's host.
    pub(super) fn look(&self, job: &Job) -> Result<Look, String> {
        let spaces = self.spaces();
        let space = spaces
            .iter()
            .find(|space| space.id() == job.project)
            .filter(|space| {
                self.service_ready(&job.project)
                    && space.root.is_dir()
                    && space.root.canonicalize().ok().as_ref() == Some(&space.root)
            })
            .ok_or(CLOSED)?;
        let workspace = Workspace::Project(space.root.clone());
        let title = clean(&space.name, 256);
        match job.opening.kind {
            Opening::Issues => {
                // Saved connections live in the profile beside the workflows.
                let profile = self
                    .0
                    .archive
                    .as_ref()
                    .and_then(|archive| archive.writable_root())
                    .ok_or(CLOSED)?;
                issues(&client(&workspace, profile, &space.root)?, job, &title)
            }
            Opening::PullRequests => pulls(&reader(&workspace, &space.root)?, job, &title),
        }
    }

    /// A trigger paused, resumed or removed while its tracker answered keeps nothing.
    pub(super) fn settle_look(
        &self,
        job: Job,
        look: Result<Look, String>,
        now: Timestamp,
    ) -> Result<(), String> {
        let mut registry = lock(self.workflow_store()?);
        if registry.closed
            || lock(&self.0.lists).closed
            || !registry.book.enabled
            || policy_check().is_err()
        {
            return Ok(());
        }
        let Some(index) = registry.book.hooks.iter().position(|entry| {
            entry.hook.id == job.id
                && entry.hook.revision == job.revision
                && !entry.hook.paused
                && entry.watch.is_some()
        }) else {
            return Ok(());
        };
        // Most looks find nothing new. Those change nothing and save nothing.
        let entry = &registry.book.hooks[index];
        let quiet = entry.watch.as_ref().is_some_and(|watch| match &look {
            Ok(look) => {
                watch.settled_by(look)
                    && entry.hook.tracker == watch.approved
                    && entry.hook.error == status(None, watch)
            }
            Err(error) => entry.hook.error == status(Some(error.as_str()), watch),
        });
        if quiet {
            return Ok(());
        }
        let mut next = registry.book.clone();
        let changed = match look {
            Ok(look) => next.absorb(index, look, now)?,
            Err(error) => next.noted(index, Some(error.as_str())),
        };
        if changed {
            let cleanup = next.hooks[index].hook.paused;
            registry.commit(next, now, cleanup)?;
        }
        Ok(())
    }
}

/// The project's own connection first, as its Issues view opens it.
#[cfg(not(test))]
fn client(workspace: &Workspace, profile: &Path, _: &Path) -> Result<Client, String> {
    match Client::connected(workspace, profile, globe_core::git::issues::curl)? {
        Some(client) => Ok(client),
        None => Client::open(workspace),
    }
}

#[cfg(not(test))]
fn reader(workspace: &Workspace, _: &Path) -> Result<Reader, String> {
    Reader::open(workspace, None)
}

// A test keeps its stand-in trackers beside the project, never inside it.
#[cfg(test)]
fn client(workspace: &Workspace, profile: &Path, root: &Path) -> Result<Client, String> {
    let beside = root.parent().ok_or(CLOSED)?;
    match Client::connected(workspace, profile, || Ok(beside.join("fixture-curl")))? {
        Some(client) => Ok(client),
        None => Client::with_program(workspace, beside.join("fixture-gh")),
    }
}

#[cfg(test)]
fn reader(workspace: &Workspace, root: &Path) -> Result<Reader, String> {
    Reader::with_program(workspace, root.parent().ok_or(CLOSED)?.join("fixture-gh"))
}

/// What a trigger shows: the look's own problem first, then what it passed over.
fn status(problem: Option<&str>, watch: &Watch) -> Option<String> {
    let lines: Vec<String> = problem
        .map(str::to_owned)
        .into_iter()
        .chain(watch.passed.lines())
        .collect();
    if lines.is_empty() {
        return None;
    }
    // Saved text must pass `hooks_valid`, or the whole file would not open.
    let text = line(&clean(&lines.join("\n"), STATUS), STATUS);
    Some(if text.trim().is_empty() {
        "The tracker could not be read.".to_owned()
    } else {
        text
    })
}

/// One line without control characters, as a saved hook field must be.
fn line(text: &str, limit: usize) -> String {
    let mut line: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    line.truncate(line.floor_char_boundary(limit));
    line
}

/// Tracker addresses ignore case, so a remote renamed to other capitals is the same tracker.
fn same_tracker(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// The tracker as the owner approves it. A saved connection is named by its
/// service, site and scope, never by its login.
fn tracker_name(target: &Target) -> String {
    match target.host {
        Host::Service(service) => format!("{}:{}", service.tracker(), target.repository),
        host => format!("{}/{}", host.domain(), target.repository),
    }
}

/// A time as written, and the latest moment it may stand for. GitHub writes
/// whole seconds, so an item from the second the owner turned the trigger on
/// still counts.
fn moment(text: &str) -> Option<(i64, i64)> {
    let written = text.parse::<Timestamp>().ok()?.as_millisecond();
    let whole = !text.contains(['.', ',']);
    Some((written, if whole { written + 999 } else { written }))
}

fn actor(login: &str) -> Value {
    json!({"login": clean(login, 128), "name": null, "avatarUrl": null})
}

/// Newest first, so the read stops at the first page that reaches older items.
fn issues(client: &Client, job: &Job, title: &str) -> Result<Look, String> {
    let target = client.target();
    if let Host::Service(service @ (Service::Bitbucket | Service::BitbucketDataCenter)) =
        target.host
    {
        return Err(format!(
            "This project's tracker is {}, which lists pull requests and no issues.",
            service.name()
        ));
    }
    let filter = Filter {
        // Closed ones too: an issue can open and close between two looks.
        state: None,
        sort: Sort::Created,
        involvement: Involvement::All,
        query: job.opening.query.clone().unwrap_or_default(),
        labels: job.opening.labels.clone(),
        assignee: String::new(),
    };
    let mut look = Look::new(tracker_name(target));
    let mut last = None;
    for page in 1..=ISSUE_PAGES {
        let listed = client.list(&filter, page, ISSUE_PAGE, &Stop::default())?;
        let mut older = false;
        for issue in &listed.issues {
            let Some((written, ms)) =
                moment(&issue.created_at).filter(|_| issue.url.starts_with("https://"))
            else {
                look.unread = true;
                continue;
            };
            // Stopping at the first older item is only safe when newer ones come first.
            if last.is_some_and(|last| written > last) {
                return Err(ORDER.into());
            }
            last = Some(written);
            if ms < job.lower_ms {
                older = true;
                continue;
            }
            look.found.push(Found::new(
                issue.url.clone(),
                ms,
                issue_payload(job, target, title, issue),
            ));
        }
        if older || !listed.more {
            break;
        }
        look.cut = page == ISSUE_PAGES;
    }
    client.verify()?;
    Ok(look)
}

fn issue_payload(job: &Job, target: &Target, title: &str, issue: &Issue) -> Value {
    let state = issue.state.name();
    let assignees: Vec<Value> = issue
        .assignees
        .iter()
        .take(20)
        .map(String::as_str)
        .map(actor)
        .collect();
    let labels: Vec<Value> = issue
        .labels
        .iter()
        .take(20)
        .map(|name| json!({"name": clean(name, 800), "color": null}))
        .collect();
    // A connected tracker's site is its host, and its scope is the team or project.
    let (host, scope) = match target.host {
        Host::Service(_) => (
            url::Url::parse(&issue.url)
                .ok()
                .and_then(|url| url.host_str().map(str::to_owned))
                .unwrap_or_default(),
            target
                .repository
                .rsplit_once('/')
                .map_or(target.repository.as_str(), |(_, scope)| scope),
        ),
        host => (host.domain().to_owned(), target.repository.as_str()),
    };
    json!({
        "projectId": job.project,
        "projectTitle": title,
        "tracker": target.host.tracker(),
        "host": clean(&host, 512),
        "scope": clean(scope, 512),
        "key": issue.number.to_string(),
        "displayKey": target.label(issue.number),
        "title": clean(&issue.title, 1024),
        "url": issue.url,
        "author": issue.author.as_deref().map(actor),
        "state": {"category": state, "name": clean(issue.status.as_deref().unwrap_or(state), 128)},
        "createdAt": clean(&issue.created_at, 64),
        "updatedAt": clean(&issue.updated_at, 64),
        "closedAt": issue.closed_at.as_deref().map(|at| clean(at, 64)),
        "assignees": assignees,
        "labels": labels,
        "commentCount": issue.comment_count,
    })
}

/// GitHub lists the most recently updated first. An item is never updated
/// before it opened, so the read stops at a page that reaches older updates.
fn pulls(reader: &Reader, job: &Job, title: &str) -> Result<Look, String> {
    let repository = reader.repository().to_owned();
    let mut look = Look::new(format!("github.com/{repository}"));
    let query = job
        .opening
        .query
        .as_deref()
        .map(|query| query.trim().to_lowercase())
        .filter(|query| !query.is_empty());
    let mut cursor: Option<String> = None;
    for page in 1..=PULL_PAGES {
        let data = reader.list("all", PULL_PAGE, cursor.as_deref())?;
        let viewer = data["viewer"]["login"].as_str();
        let list = &data["repository"]["pullRequests"];
        let mut older = false;
        for pr in list["nodes"].as_array().map_or(&[][..], Vec::as_slice) {
            older |= pr["updatedAt"]
                .as_str()
                .and_then(moment)
                .is_some_and(|(_, ms)| ms < job.lower_ms);
            let Some((_, ms)) = pr["createdAt"].as_str().and_then(moment) else {
                look.unread = true;
                continue;
            };
            // The query reads what GitHub wrote, before any line is redacted.
            if ms < job.lower_ms || query.as_deref().is_some_and(|q| !answers(pr, q)) {
                continue;
            }
            let Some(payload) = pull_payload(job, &repository, title, viewer, pr) else {
                look.unread = true;
                continue;
            };
            let url = payload["url"].as_str().unwrap_or_default().to_owned();
            look.found.push(Found::new(url, ms, payload));
        }
        let info = &list["pageInfo"];
        if older || !info["hasNextPage"].as_bool().ok_or(PAGES)? {
            break;
        }
        if page == PULL_PAGES {
            look.cut = true;
            break;
        }
        let next = info["endCursor"]
            .as_str()
            .filter(|next| !next.is_empty() && cursor.as_deref() != Some(*next))
            .ok_or(PAGES)?;
        cursor = Some(next.to_owned());
    }
    reader.verify()?;
    Ok(look)
}

fn pull_payload(
    job: &Job,
    repository: &str,
    title: &str,
    viewer: Option<&str>,
    pr: &Value,
) -> Option<Value> {
    let text = |value: &Value, limit: usize| value.as_str().map(|s| clean(s, limit));
    let number = pr["number"]
        .as_u64()
        .filter(|n| (1..=i32::MAX as u64).contains(n))?;
    let state = match pr["state"].as_str()? {
        "OPEN" => "open",
        "CLOSED" => "closed",
        "MERGED" => "merged",
        _ => return None,
    };
    let requested = viewer.is_some_and(|me| {
        pr["reviewRequests"]["nodes"]
            .as_array()
            .is_some_and(|nodes| {
                nodes.iter().any(|node| {
                    node["requestedReviewer"]["login"]
                        .as_str()
                        .is_some_and(|login| login.eq_ignore_ascii_case(me))
                })
            })
    });
    let mut payload = json!({
        "provider": "github",
        "host": "github.com",
        "projectId": job.project,
        "projectTitle": title,
        "repository": repository,
        "number": number,
        "title": text(&pr["title"], 1024)?,
        "url": format!("https://github.com/{repository}/pull/{number}"),
        "author": pr["author"]["login"].as_str().map(actor),
        "headBranch": text(&pr["headRefName"], 512)?,
        "baseBranch": text(&pr["baseRefName"], 512)?,
        "state": state,
        "isDraft": pr["isDraft"].as_bool()?,
        // GitHub listings give neither, as in T3 Code.
        "mergeability": "unknown",
        "additions": 0,
        "deletions": 0,
        "createdAt": text(&pr["createdAt"], 64)?,
        "updatedAt": text(&pr["updatedAt"], 64)?,
        "viewerReviewRequested": requested,
    });
    if let Some(me) = viewer {
        payload["viewer"] = json!(clean(me, 128));
    }
    let decision = match pr["reviewDecision"].as_str() {
        Some("APPROVED") => Some("approved"),
        Some("CHANGES_REQUESTED") => Some("changes-requested"),
        Some("REVIEW_REQUIRED") => Some("review-required"),
        _ => None,
    };
    if let Some(decision) = decision {
        payload["reviewDecision"] = json!(decision);
    }
    let checks = match pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["state"].as_str() {
        Some("SUCCESS") => Some("passing"),
        Some("FAILURE" | "ERROR") => Some("failing"),
        Some(_) => Some("pending"),
        None => None,
    };
    if let Some(checks) = checks {
        payload["checksState"] = json!(checks);
    }
    Some(payload)
}

/// The query matches as `pull_request_list` filters a page: a title, branch or
/// author that contains it, or the number it names.
fn answers(pr: &Value, query: &str) -> bool {
    let contains = |value: &Value| {
        value
            .as_str()
            .is_some_and(|s| s.to_lowercase().contains(query))
    };
    contains(&pr["title"])
        || contains(&pr["headRefName"])
        || contains(&pr["baseRefName"])
        || contains(&pr["author"]["login"])
        || pr["number"]
            .as_u64()
            .is_some_and(|n| query.trim_start_matches('#').parse::<u64>() == Ok(n))
}
