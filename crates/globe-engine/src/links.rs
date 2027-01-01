//! Durable issue links and pull request watches. Only the host reads forge data.
use crate::models::Model;
use globe_core::{
    git::github::{Checks, Stage, WatchStatus},
    git::issues::Service,
    runtime::Permissions,
};
use serde::{Deserialize, Serialize};
use url::Url;
use uuid::Uuid;

pub mod guide;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Pull,
    Issue,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Edit {
    Link {
        kind: Kind,
        urls: Vec<String>,
    },
    LinkTracker {
        service: Service,
        repository: String,
        url: String,
    },
    Unlink {
        kind: Kind,
        urls: Vec<String>,
    },
    Watch {
        url: String,
        until_merged: Option<bool>,
    },
    Unwatch {
        url: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Item {
    pub kind: Kind,
    pub url: String,
    pub repository: String,
    pub number: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<WatchStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guide: Option<Box<guide::Guide>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) guide_failure: Option<Box<guide::Failure>>,
    // A process restart cancels work in flight. Only completed tours and failures survive.
    #[serde(skip)]
    pub(crate) guide_request: Option<Uuid>,
    #[serde(skip)]
    pub(crate) generating: Option<Box<guide::Run>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    watch: Option<Watch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) delivery: Option<(Model, Permissions)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pending: Option<Signal>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Watch {
    id: String,
    until_merged: bool,
    failures: u8,
    feedback: u8,
    initial: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Signal {
    Merged,
    Closed,
    ChecksPassed,
    ChecksFailed,
    Conflict,
    LeftQueue,
    Feedback,
    Unavailable,
    WrongProject,
}

impl Signal {
    pub(crate) fn notice(self) -> &'static str {
        match self {
            Self::Merged => "merged",
            Self::Closed => "closed",
            Self::ChecksPassed => "checks passed",
            Self::ChecksFailed => "checks failed or need approval",
            Self::Conflict => "a merge conflict appeared",
            Self::LeftQueue => "left the merge queue",
            Self::Feedback => "new review or comment",
            Self::Unavailable => "watch stopped after eight unsuccessful reads",
            Self::WrongProject => "watch stopped because the repository does not match the project",
        }
    }
}

const INVALID: &str = "Use the full http or https address of a pull request or issue.";

impl Item {
    /// The desktop sends only the non-secret target of its connected tracker.
    /// Check that target again in the engine before saving the link.
    pub fn tracker(service: Service, repository: &str, input: &str) -> Result<Self, &'static str> {
        let item = service.server_item(repository, input).ok_or(INVALID)?;
        let kind = if service == Service::BitbucketDataCenter {
            Kind::Pull
        } else {
            Kind::Issue
        };
        Ok(Self::new(kind, item.url, item.scope, item.number))
    }

    pub fn parse(kind: Kind, input: &str) -> Result<Self, &'static str> {
        let input = input.trim();
        if input.len() > 2048 || input.chars().any(|ch| ch.is_control() || ch == '\\') {
            return Err(INVALID);
        }
        let mut url = Url::parse(input).map_err(|_| INVALID)?;
        if !matches!(url.scheme(), "https" | "http")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || input.split_once("://").is_none_or(|(_, v)| {
                v.split('/')
                    .next()
                    .is_none_or(|a| a.is_empty() || a.contains('@'))
            })
        {
            return Err(INVALID);
        }
        // Linear, Jira and Azure DevOps name an issue by its team or project.
        if kind == Kind::Issue
            && let Some(item) = globe_core::git::issues::work_item(&url)
        {
            return Ok(Self::new(kind, item.url, item.scope, item.number));
        }
        let path = url.path().trim_end_matches('/');
        let mut parts: Vec<_> = path[1..].split('/').collect();
        if kind == Kind::Pull
            && matches!(
                parts.last(),
                Some(&("files" | "commits" | "checks" | "diffs" | "changes"))
            )
        {
            parts.pop();
        }
        let number = parts.pop().ok_or(INVALID)?;
        if !number.bytes().all(|c| c.is_ascii_digit()) {
            return Err(INVALID);
        }
        let number = number
            .parse::<u64>()
            .ok()
            .filter(|n| *n > 0 && *n <= i32::MAX as u64)
            .ok_or(INVALID)?;
        let marker = parts.pop().ok_or(INVALID)?;
        if !matches!(
            (kind, marker),
            (
                Kind::Pull,
                "pull" | "pulls" | "merge_requests" | "pull-requests"
            ) | (Kind::Issue, "issues")
        ) {
            return Err(INVALID);
        }
        let gitlab = parts.last() == Some(&"-");
        if gitlab {
            parts.pop();
        }
        if parts.len() < 2
            || parts.iter().any(|p| {
                p.is_empty()
                    || *p == "."
                    || *p == ".."
                    || !p
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            })
        {
            return Err(INVALID);
        }
        if url.host_str() == Some("github.com")
            && (parts.len() != 2 || gitlab || !matches!(marker, "pull" | "issues"))
        {
            return Err(INVALID);
        }
        let repository = parts.join("/");
        let route = if gitlab { "/-/" } else { "/" };
        let path = format!("/{repository}{route}{marker}/{number}");
        url.set_path(&path);
        url.set_fragment(None);
        url.set_query(None);
        Ok(Self::new(kind, url.to_string(), repository, number))
    }

    fn new(kind: Kind, url: String, repository: String, number: u64) -> Self {
        Self {
            url,
            repository,
            number,
            kind,
            status: None,
            guide: None,
            guide_failure: None,
            guide_request: None,
            generating: None,
            watch: None,
            delivery: None,
            pending: None,
        }
    }

    pub fn same(&self, other: &Self) -> bool {
        self.kind == other.kind
            && (self.url == other.url
                || (self.url.starts_with("https://github.com/")
                    && self.url.eq_ignore_ascii_case(&other.url)))
    }

    pub fn in_project(&self, repo: &str) -> bool {
        self.kind == Kind::Pull
            && self.url.starts_with("https://github.com/")
            && self.repository.eq_ignore_ascii_case(repo)
    }

    pub fn guide_status(&self) -> Option<guide::Status<'_>> {
        if let Some(run) = &self.generating {
            Some(guide::Status::Running(&run.head))
        } else if let Some(failure) = &self.guide_failure {
            Some(guide::Status::Failed {
                head: &failure.head,
                detail: &failure.detail,
            })
        } else {
            self.guide.as_ref().map(|_| guide::Status::Ready)
        }
    }

    pub fn watching(&self) -> bool {
        self.watch.is_some()
    }
    pub fn until_merged(&self) -> bool {
        self.watch.as_ref().is_some_and(|w| w.until_merged)
    }
    pub(crate) fn watch_id(&self) -> Option<&str> {
        self.watch.as_ref().map(|w| w.id.as_str())
    }
    pub fn working(&self) -> bool {
        self.watching()
            && (self.until_merged()
                || self
                    .status
                    .as_ref()
                    .is_none_or(|s| s.checks == Checks::Running))
    }

    pub(crate) fn start(&mut self, until_merged: bool) {
        if let Some(watch) = &mut self.watch {
            watch.until_merged = until_merged;
        } else {
            self.watch = Some(Watch {
                id: Uuid::new_v4().to_string(),
                until_merged,
                failures: 0,
                feedback: 0,
                initial: true,
            });
            self.pending = None;
        }
    }

    pub(crate) fn stop(&mut self) -> bool {
        let changed = self.watching() || self.pending.is_some();
        self.watch = None;
        self.delivery = None;
        self.pending = None;
        changed
    }

    pub(crate) fn wrong_project(&mut self) {
        self.watch = None;
        self.pending = Some(Signal::WrongProject);
    }

    pub(crate) fn observed(&mut self, read: Result<WatchStatus, ()>) -> Option<Signal> {
        let value = read.ok().filter(|s| {
            s.number == self.number
                && Item::parse(Kind::Pull, &s.url).is_ok_and(|url| self.same(&url))
        });
        let watch = self.watch.as_mut()?;
        let Some(now) = value else {
            watch.failures = watch.failures.saturating_add(1);
            if watch.failures < 8 {
                return None;
            }
            self.watch = None;
            return Some(Signal::Unavailable);
        };
        watch.failures = 0;
        let old = self.status.as_ref().filter(|_| !watch.initial);
        watch.initial = false;
        let signal = match now.stage {
            Stage::Merged => Some(Signal::Merged),
            Stage::Closed => Some(Signal::Closed),
            _ => old.and_then(|prev| {
                if now.mergeable == Some(false) && prev.mergeable != Some(false) {
                    Some(Signal::Conflict)
                } else if prev.in_merge_queue && !now.in_merge_queue {
                    Some(Signal::LeftQueue)
                } else if matches!(now.checks, Checks::Failed(_))
                    && (prev.head != now.head || prev.checks != now.checks)
                {
                    Some(Signal::ChecksFailed)
                } else if now.checks == Checks::Passed
                    && (prev.head != now.head || prev.checks != now.checks)
                {
                    Some(Signal::ChecksPassed)
                } else if (now.feedback_id.is_some() && now.feedback_id != prev.feedback_id)
                    || (now.review_decision.is_some()
                        && now.review_decision != prev.review_decision)
                {
                    Some(Signal::Feedback)
                } else {
                    None
                }
            }),
        };
        if signal == Some(Signal::Feedback) {
            watch.feedback = watch.feedback.saturating_add(1);
        } else if signal.is_some() {
            watch.feedback = 0;
        }
        if matches!(now.stage, Stage::Closed | Stage::Merged) || watch.feedback >= 10 {
            self.watch = None;
        }
        self.status = Some(now);
        signal
    }
}
