//! The pull requests of the threads. GitHub says nothing by itself, so the window asks
//! when the user comes back, when a reply has ended, and while checks run.
use super::Shell;
use globe_core::git::github::{self, Asked, Checks, PullRequest};
use globe_engine::thread::Action;
use gpui::{prelude::*, *};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    time::{Duration, Instant},
};

/// How often to ask again while checks run.
const AGAIN: Duration = Duration::from_secs(60);
/// The least time between two questions about a project, and after one that failed, as
/// with no network or without a sign-in.
const REST: Duration = Duration::from_secs(20);
const FAILED: Duration = Duration::from_secs(5 * 60);
/// GitHub needs a moment before a new pull request has checks. So often it is asked again
/// after something can have made one.
const FRESH: usize = 3;

/// What GitHub says about these branches of a project. Nothing without a repository there.
type Answer = Result<BTreeMap<String, Option<PullRequest>>, String>;

fn ask(project: PathBuf, branches: Vec<Asked>, executor: &BackgroundExecutor) -> Task<Answer> {
    executor.spawn(async move {
        match github::hosts(&project) {
            true => github::requests(&project, &branches),
            false => Ok(BTreeMap::new()),
        }
    })
}

struct Poll {
    revision: u64,
    rest_until: Instant,
}

pub(super) struct Pulls {
    /// Publishing can start another poll before the last one finishes.
    latest: HashMap<PathBuf, Poll>,
    /// Projects that somebody wanted to ask about during the rest period.
    postponed: HashSet<PathBuf>,
    fresh: usize,
    ask: fn(PathBuf, Vec<Asked>, &BackgroundExecutor) -> Task<Answer>,
}

impl Default for Pulls {
    fn default() -> Self {
        Self {
            latest: HashMap::new(),
            postponed: HashSet::new(),
            fresh: 0,
            ask,
        }
    }
}

/// Why somebody looks.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Why {
    /// The user is back, or checks still run.
    Time,
    /// A reply ended, or the thread is on another branch.
    Reply,
    /// The user comes from a page that pushes and makes pull requests.
    Published,
}

impl Shell {
    pub(super) fn follow_pulls(window: &mut Window, cx: &mut Context<Self>) {
        cx.observe_window_activation(window, |shell, window, cx| {
            if window.is_window_active() {
                shell.look_for_pulls(Why::Time, cx);
            }
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(AGAIN).await;
                let asked = this.update_in(cx, |shell, window, cx| {
                    let fresh = shell.pulls.fresh > 0;
                    let changes = |pull: &PullRequest| {
                        let soon = fresh && pull.checks == Checks::None;
                        pull.open() && (pull.checks == Checks::Running || soon)
                    };
                    let mut threads = shell.spaces.iter().flat_map(|space| &space.threads);
                    let waits = threads.any(|chat| {
                        chat.read(cx).with_summary(|chat| {
                            chat.open() && chat.pull.as_deref().is_some_and(changes)
                        })
                    });
                    if window.is_window_active() && (waits || fresh) {
                        shell.pulls.fresh = shell.pulls.fresh.saturating_sub(1);
                        shell.look_for_pulls(Why::Time, cx);
                    }
                });
                if asked.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Asks about the branches of every open thread that has one of its own, one question
    /// for each project.
    pub(super) fn look_for_pulls(&mut self, why: Why, cx: &mut Context<Self>) {
        if why != Why::Time {
            self.pulls.fresh = FRESH;
        }
        for index in 0..self.spaces.len() {
            self.look_for_pulls_in(index, why == Why::Published, cx);
        }
    }

    fn look_for_pulls_in(&mut self, index: usize, at_once: bool, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let space = &self.spaces[index];
        let project = space.project.root.clone();
        let threads = space.threads.iter().filter_map(|chat| {
            let chat = chat.read(cx);
            chat.with_summary(|summary| {
                let branch = summary.branch.as_deref().filter(|_| summary.open())?;
                let known = summary.pull.as_deref().is_some_and(PullRequest::open);
                let asked = (branch.to_owned(), known);
                Some((summary.used_ms, chat.id().to_owned(), asked))
            })
        });
        let mut threads: Vec<_> = threads.collect();
        if threads.is_empty() {
            return;
        }
        let poll = self.pulls.latest.entry(project.clone()).or_insert(Poll {
            revision: 0,
            rest_until: now,
        });
        if !at_once && now < poll.rest_until {
            // Once, however often it is wanted until then.
            if self.pulls.postponed.insert(project.clone()) {
                let until = poll.rest_until;
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(until - now).await;
                    let _ = this.update(cx, |shell, cx| {
                        shell.pulls.postponed.remove(&project);
                        let mut spaces = shell.spaces.iter();
                        let index = spaces.position(|space| space.project.root == project);
                        if let Some(index) = index {
                            shell.look_for_pulls_in(index, false, cx);
                        }
                    });
                })
                .detach();
            }
            return;
        }
        poll.revision += 1;
        poll.rest_until = now + REST;
        let revision = poll.revision;
        threads.sort_by_key(|(used, ..)| std::cmp::Reverse(*used));
        let branches: Vec<_> = threads.iter().map(|(.., asked)| asked.clone()).collect();
        let asked = (self.pulls.ask)(project.clone(), branches, cx.background_executor());
        cx.spawn(async move |this, cx| {
            let found = asked.await;
            let _ = this.update(cx, |shell, cx| {
                let Some(latest) = shell.pulls.latest.get_mut(&project) else {
                    return;
                };
                if latest.revision != revision {
                    return;
                }
                let Ok(found) = found else {
                    // What was known stays. It is old, and better than nothing.
                    latest.rest_until = cx.background_executor().now() + FAILED;
                    return;
                };
                for (_, id, (branch, _)) in threads {
                    // Nobody asked about a branch that isn't in the answer.
                    if let Some(pull) = found.get(&branch)
                        && let Some(thread) = shell.engine.thread(&id)
                        && thread.read(|t| t.branch_name() == Some(&*branch))
                    {
                        let _ = thread.desk(Action::NotePull(pull.clone()));
                    }
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests;
