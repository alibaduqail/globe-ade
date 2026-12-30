//! Local issue and pull request links. Only an explicit watch contacts GitHub.
use super::{Reply, Thread, ThreadHandle};
use crate::{
    history::Visibility,
    links::{Edit, Item, Kind},
    thread::Refusal,
};
use globe_core::git::github::{self, Checks, Stage, WatchStatus};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use url::Url;

#[cfg(test)]
mod tests;

const STALE: &str = "The active thread or checkout changed.";
const TARGET: &str = "Choose a full URL, or a positive number in a GitHub repository.";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Op {
    LinkPullRequest,
    LinkPullRequests,
    ListThreadPullRequests,
    UnlinkPullRequest,
    UnlinkPullRequests,
    WatchPullRequest,
    UnwatchPullRequest,
    LinkIssue,
    UnlinkIssue,
    ListThreadIssues,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Input {
    environment_id: Option<String>,
    project_id: Option<String>,
    thread_id: Option<String>,
    url: Option<String>,
    urls: Option<Vec<String>>,
    host: Option<String>,
    repository: Option<String>,
    key: Option<String>,
    number: Option<u64>,
    until: Option<String>,
    states: Option<Vec<String>>,
    cursor: Option<String>,
    limit: Option<usize>,
}

fn failure(r: Refusal) -> String {
    match r {
        Refusal::Failed(s) => s,
        Refusal::Settled | Refusal::Archived => "Reopen the thread first.".into(),
        _ => STALE.into(),
    }
}

fn host(i: &Item) -> String {
    Url::parse(&i.url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .unwrap_or_default()
}

fn identity(i: &Item, project: &str) -> Value {
    let h = host(i);
    match i.kind {
        Kind::Pull => json!({"url":i.url,"host":h,"repository":i.repository,"number":i.number}),
        Kind::Issue => {
            let tracker = if h == "github.com" {
                "github"
            } else if i.url.contains("/-/issues/") {
                "gitlab"
            } else {
                "external"
            };
            json!({"url":i.url,"host":h,"projectId":project,"scope":i.repository,"tracker":tracker,"key":i.number.to_string(),"displayKey":format!("#{}",i.number)})
        }
    }
}

fn state(i: &Item) -> Option<&'static str> {
    i.status.as_ref().map(|s| match s.stage {
        Stage::Merged => "merged",
        Stage::Closed => "closed",
        Stage::Open | Stage::Draft => "open",
    })
}

fn checks(i: &Item) -> Option<&'static str> {
    i.status.as_ref().map(|s| match s.checks {
        Checks::None => "none",
        Checks::Running => "pending",
        Checks::Passed => "passing",
        Checks::Failed(_) => "failing",
    })
}

fn entry(i: &Item, project: &str) -> Value {
    let mut value = identity(i, project);
    value["source"] = json!("explicit");
    if i.kind == Kind::Pull {
        value["watching"] = json!(i.watching());
        value["state"] = json!(state(i));
        value["checksState"] = json!(checks(i));
        if let Some(status) = &i.status {
            value["head"] = json!(status.head);
            value["mergeable"] = json!(status.mergeable);
            value["inMergeQueue"] = json!(status.in_merge_queue);
            value["reviewDecision"] = json!(status.review_decision);
        }
        if i.watching() {
            value["until"] = json!(if i.until_merged() { "merged" } else { "checks" });
        }
    }
    value
}

fn validate_states(states: &[String]) -> Result<(), String> {
    if states
        .iter()
        .all(|s| matches!(s.as_str(), "open" | "closed" | "merged"))
    {
        Ok(())
    } else {
        Err("Choose open, closed or merged.".into())
    }
}

type Group = (String, String, Option<&'static str>);
fn grouped(items: Vec<&Item>, by_state: bool) -> Value {
    let mut groups = BTreeMap::<Group, Vec<u64>>::new();
    for i in items {
        let stage = if by_state { state(i) } else { None };
        let numbers = groups
            .entry((host(i), i.repository.clone(), stage))
            .or_default();
        if !numbers.contains(&i.number) {
            numbers.push(i.number);
        }
    }
    Value::Array(
        groups
            .into_iter()
            .map(|((host, repo, stage), numbers)| {
                let mut value = json!({"host":host,"repository":repo,"numbers":numbers});
                if let Some(stage) = stage {
                    value["state"] = json!(stage);
                }
                value
            })
            .collect(),
    )
}

impl Input {
    fn authorize(&self, thread: &str, project: &str) -> Result<(), String> {
        if self.thread_id.as_deref().is_some_and(|id| id != thread)
            || self
                .environment_id
                .as_deref()
                .is_some_and(|id| id != "local")
            || self.project_id.as_deref().is_some_and(|id| id != project)
        {
            return Err("Choose the current thread and project on the local host.".into());
        }
        Ok(())
    }

    fn target(
        &self,
        kind: Kind,
        origin: Option<&str>,
        fallback: Option<u64>,
    ) -> Result<Item, String> {
        let key = self
            .key
            .as_deref()
            .map(|k| {
                k.strip_prefix('#')
                    .unwrap_or(k)
                    .parse::<u64>()
                    .map_err(|_| TARGET)
            })
            .transpose()?;
        if key.is_some() && self.number.is_some() && key != self.number {
            return Err(TARGET.into());
        }
        let number = self.number.or(key);
        let item = if let Some(url) = &self.url {
            Item::parse(kind, url)?
        } else {
            let repo = self.repository.as_deref().or(origin).ok_or(TARGET)?;
            let number = number.or(fallback).ok_or(TARGET)?;
            let marker = if kind == Kind::Pull { "pull" } else { "issues" };
            let encoded = format!("https://github.com/{repo}/{marker}/{number}");
            let item = Item::parse(kind, &encoded)?;
            if item.repository != repo || item.number != number || item.url != encoded {
                return Err(TARGET.into());
            }
            item
        };
        if number.is_some_and(|n| n != item.number)
            || self
                .host
                .as_ref()
                .is_some_and(|h| !host(&item).eq_ignore_ascii_case(h))
            || self
                .repository
                .as_ref()
                .is_some_and(|r| !item.repository.eq_ignore_ascii_case(r))
        {
            return Err("URL and target details disagree.".into());
        }
        Ok(item)
    }

    fn list(&self, items: &[Item], kind: Kind, project: &str) -> Result<Value, String> {
        let states = self.states.as_deref().unwrap_or_default();
        validate_states(states)?;
        let start = self
            .cursor
            .as_ref()
            .map(|s| s.parse::<usize>().map_err(|_| "Invalid cursor."))
            .transpose()?
            .unwrap_or(0);
        let limit = self.limit.unwrap_or(100);
        if !(1..=100).contains(&limit) || start > 100 {
            return Err("Choose a page size between 1 and 100 and a valid cursor.".into());
        }
        let mut rows = items
            .iter()
            .filter(|i| {
                i.kind == kind
                    && (states.is_empty()
                        || state(i).is_some_and(|s| states.iter().any(|x| x == s)))
            })
            .skip(start);
        let values: Vec<_> = rows
            .by_ref()
            .take(limit)
            .map(|i| entry(i, project))
            .collect();
        let next = rows.next().map(|_| (start + limit).to_string());
        Ok(if kind == Kind::Pull {
            json!({"pullRequests":values,"chains":[],"nextCursor":next})
        } else {
            json!({"issues":values})
        })
    }

    fn batch(&self, t: &mut Thread) -> Result<Value, String> {
        let urls = self
            .urls
            .as_deref()
            .filter(|u| !u.is_empty() && u.len() <= 100)
            .ok_or("Pass 1 to 100 URLs.")?;
        let mut targets = Vec::new();
        let mut invalid = Vec::new();
        for url in urls {
            match Item::parse(Kind::Pull, url) {
                Ok(i) => {
                    if !targets.iter().any(|target| i.same(target)) {
                        targets.push(i);
                    }
                }
                Err(_) => invalid.push(url),
            }
        }
        let (old, new): (Vec<_>, Vec<_>) = targets
            .iter()
            .partition(|item| t.links().iter().any(|i| i.same(item)));
        if !new.is_empty() {
            t.edit_links(Edit::Link {
                kind: Kind::Pull,
                urls: new.iter().map(|i| i.url.clone()).collect(),
            })
            .map_err(failure)?;
        }
        Ok(
            json!({"linkedCount":new.len(),"linked":grouped(new,false),"alreadyLinked":grouped(old,false),"invalidUrls":invalid}),
        )
    }

    fn remove_states(&self, t: &mut Thread) -> Result<Value, String> {
        let states = self
            .states
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or("Choose one or more states.")?;
        validate_states(states)?;
        let remove: Vec<_> = t
            .links()
            .iter()
            .filter(|i| {
                i.kind == Kind::Pull && state(i).is_some_and(|s| states.iter().any(|x| x == s))
            })
            .collect();
        let urls: Vec<_> = remove.iter().map(|v| v.url.clone()).collect();
        let count = urls.len();
        let unlinked = grouped(remove, true);
        if count > 0 {
            t.edit_links(Edit::Unlink {
                kind: Kind::Pull,
                urls,
            })
            .map_err(failure)?;
        }
        Ok(
            json!({"unlinked":unlinked,"unlinkedCount":count,"remaining":t.links().iter().filter(|i|i.kind==Kind::Pull).count()}),
        )
    }

    fn one(
        &self,
        t: &mut Thread,
        op: Op,
        item: &Item,
        project: &str,
        initial: Option<WatchStatus>,
    ) -> Result<Value, String> {
        let prior = t.links().iter().find(|i| i.same(item));
        let watching = prior.is_some_and(Item::watching);
        let linked = prior.is_some();
        let kind = item.kind;
        let mut result = identity(item, project);
        let url = item.url.clone();
        let edit = match op {
            Op::LinkPullRequest | Op::LinkIssue => {
                result["alreadyLinked"] = json!(linked);
                Edit::Link {
                    kind,
                    urls: vec![url],
                }
            }
            Op::UnlinkPullRequest | Op::UnlinkIssue => {
                result["wasLinked"] = json!(linked);
                Edit::Unlink {
                    kind,
                    urls: vec![url],
                }
            }
            Op::WatchPullRequest => {
                let until_merged = match self.until.as_deref() {
                    None => None,
                    Some("checks") => Some(false),
                    Some("merged") => Some(true),
                    _ => return Err("Choose checks or merged.".into()),
                };
                Edit::Watch { url, until_merged }
            }
            Op::UnwatchPullRequest => Edit::Unwatch { url },
            _ => return Err(TARGET.into()),
        };
        t.edit_links(edit).map_err(failure)?;
        if matches!(op, Op::WatchPullRequest | Op::UnwatchPullRequest) {
            if !watching && let Some(status) = initial {
                t.review_baseline(item, status);
            }
            result["wasWatching"] = json!(watching);
            result["watching"] = json!(false);
            if let Some(i) = t.links().iter().find(|i| i.same(item)) {
                result["watching"] = json!(i.watching());
                result["checksState"] = json!(checks(i));
                result["state"] = json!(state(i));
                if i.watching() {
                    result["next"] = json!(
                        "End this turn after handling existing feedback. The host will report later changes. A notification does not authorize a merge."
                    );
                }
            }
        }
        Ok(result)
    }

    pub(super) fn run(self, op: Op, parent: &ThreadHandle, key: &str) -> Result<Reply, String> {
        let project = &parent.slot.space;
        self.authorize(parent.id(), project)?;
        let valid = |t: &Thread| {
            t.permits_tools(key)
                && t.record().visibility != Visibility::Archived
                && t.record().board_agent().is_none()
        };
        let (root, branch, child) = parent.read(|t| {
            (
                t.working_directory(),
                t.record().pull.as_ref().map(|p| p.number),
                t.record().delegation().is_some(),
            )
        });
        let watch = op == Op::WatchPullRequest;
        if watch && child {
            return Err("The parent thread watches delegated pull requests.".into());
        }
        let single = !matches!(
            op,
            Op::LinkPullRequests
                | Op::UnlinkPullRequests
                | Op::ListThreadIssues
                | Op::ListThreadPullRequests
        );
        let kind = if matches!(op, Op::LinkIssue | Op::UnlinkIssue | Op::ListThreadIssues) {
            Kind::Issue
        } else {
            Kind::Pull
        };
        let origin = if watch || (single && self.url.is_none() && self.repository.is_none()) {
            github::origin_name(&root).ok()
        } else {
            None
        };
        let target = if single {
            Some(self.target(
                kind,
                origin.as_deref(),
                if watch || op == Op::UnwatchPullRequest {
                    branch
                } else {
                    None
                },
            )?)
        } else {
            None
        };
        let mut initial = None;
        if watch && let Some(i) = &target {
            if !origin.as_deref().is_some_and(|repo| i.in_project(repo)) {
                return Err("Watch a pull request on the current GitHub origin.".into());
            }
            if !parent.read(|t| t.links().iter().any(|old| old.same(i) && old.watching())) {
                let status = github::watch_status(&root, i.number)?;
                if status.number != i.number
                    || !Item::parse(Kind::Pull, &status.url).is_ok_and(|other| i.same(&other))
                {
                    return Err(STALE.into());
                }
                initial = Some(status);
            }
        }
        parent.client(|inner, _| {
            let t = &mut inner.thread;
            if inner.closed || !valid(t) || t.working_directory() != root {
                return Err(STALE.into());
            }
            let value = match op {
                Op::LinkPullRequests => self.batch(t)?,
                Op::UnlinkPullRequests => self.remove_states(t)?,
                Op::ListThreadIssues | Op::ListThreadPullRequests => {
                    self.list(t.links(), kind, project)?
                }
                _ => self.one(t, op, target.as_ref().ok_or(TARGET)?, project, initial)?,
            };
            Ok(Reply::Tool(value))
        })
    }
}

pub(super) fn show(items: &[Item], project: &str) -> Reply {
    Reply::Tool(json!({"items":items.iter().map(|i|entry(i,project)).collect::<Vec<_>>()}))
}

pub(super) fn manage(handle: &ThreadHandle, edit: Option<Edit>) -> Result<Reply, String> {
    let root = if let Some(Edit::Watch { url, .. }) = &edit {
        let item = Item::parse(Kind::Pull, url)?;
        let root = handle
            .read(|t| t.supervised().then(|| t.working_directory()))
            .ok_or("Choose a supervised thread before watching from the command line.")?;
        let repo = github::origin_name(&root)?;
        if !item.in_project(&repo) {
            return Err("Watch a pull request on the current GitHub origin.".into());
        }
        Some(root)
    } else {
        None
    };
    handle.client(|inner, _| {
        if inner.closed
            || root.is_some_and(|r| {
                !inner.thread.supervised() || inner.thread.working_directory() != r
            })
        {
            return Err(STALE.into());
        }
        if let Some(edit) = edit {
            inner.thread.edit_links(edit).map_err(failure)?;
        }
        Ok(show(inner.thread.links(), &handle.slot.space))
    })
}
