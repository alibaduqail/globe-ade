//! One review belongs to one checkout for its whole lifetime.
use globe_core::git::{self, Area, Change, Changes, Target};
use gpui::{prelude::*, *};
use gpui_component::input::{InputEvent, InputState};
use std::sync::Arc;

mod view;

pub(crate) struct Closed;
impl EventEmitter<Closed> for Review {}

pub(crate) struct Review {
    target: Target,
    focus: FocusHandle,
    message: Entity<InputState>,
    files: UniformListScrollHandle,
    lines: ListState,
    snapshot: Option<Snapshot>,
    phase: Phase,
    revision: usize,
    notice: Option<Result<&'static str, String>>,
    notice_scroll: ScrollHandle,
}

enum Phase {
    Ready,
    Confirm {
        job: Job,
        title: &'static str,
        question: String,
    },
    Reading,
    Writing,
}

#[derive(Clone)]
enum Job {
    Refresh,
    Select(Arc<Changes>, usize),
    Stage(Change),
    Unstage(Change),
    Discard(Change, Arc<str>),
    Commit(SharedString),
    Merge(String),
    Push(String),
}

struct Snapshot {
    changes: Arc<Changes>,
    staged: bool,
    index: usize,
    patch: Result<Patch, String>,
}

struct Patch {
    text: Arc<str>,
    rows: Arc<[(char, SharedString)]>,
}

impl Patch {
    fn new(text: String) -> Self {
        // Bound each layout even for a minified file. Keep the original for Git's discard check.
        let mut rows = Vec::new();
        for mut line in text.lines() {
            // The file and its two paths are already shown. Omit the full blob IDs.
            if line.starts_with("index ") || line.starts_with("diff --git ") {
                continue;
            }
            let marker = line.chars().next().unwrap_or(' ');
            loop {
                let end = line.floor_char_boundary(2048);
                rows.push((marker, line[..end].replace('\t', "    ").into()));
                if end == line.len() {
                    break;
                }
                line = &line[end..];
            }
        }
        Self {
            text: text.into(),
            rows: rows.into(),
        }
    }
}

impl Snapshot {
    fn load(target: &Target, job: &Job, previous: Option<&Change>) -> Result<Self, String> {
        let (changes, index) = if let Job::Select(changes, index) = job {
            (changes.clone(), *index)
        } else {
            let changes = git::changes(target)?;
            let index = previous
                .and_then(|old| {
                    changes
                        .files
                        .iter()
                        .position(|f| f.area == old.area && f.path == old.path)
                        .or_else(|| changes.files.iter().position(|f| f.path == old.path))
                })
                .unwrap_or(0);
            (Arc::new(changes), index)
        };
        let staged = changes.files.iter().any(|c| c.area == Area::Staged);
        let patch = match changes.files.get(index) {
            Some(file) => git::diff(target, file).map(Patch::new),
            None => Ok(Patch::new(String::new())),
        };
        Ok(Self {
            changes,
            staged,
            index,
            patch,
        })
    }

    fn file(&self) -> Option<&Change> {
        self.changes.files.get(self.index)
    }
}

impl Job {
    fn apply(&self, target: &Target) -> Option<Result<&'static str, String>> {
        Some(match self {
            Self::Refresh | Self::Select(..) => return None,
            Self::Stage(file) => git::stage(target, file).map(|_| "Staged file."),
            Self::Unstage(file) => git::unstage(target, file).map(|_| "Unstaged file."),
            Self::Discard(file, patch) => {
                git::discard(target, file, patch).map(|_| "Discarded unstaged changes.")
            }
            Self::Commit(message) => {
                git::commit(target, message).map(|_| "Committed staged changes.")
            }
            Self::Merge(head) => git::merge(target, head).map(|_| "Merged into the base branch."),
            Self::Push(head) => git::push(target, head).map(|_| "Pushed branch to origin."),
        })
    }

    fn confirmation(&self, target: &Target) -> Option<(&'static str, String)> {
        let branch = &target.tree.branch;
        Some(match self {
            Self::Discard(file, _) => (
                "Discard",
                format!("Permanently discard unstaged changes to {:?}?", file.path),
            ),
            Self::Merge(head) => (
                "Merge",
                format!(
                    "Merge {branch} at {} into {} in the original checkout?",
                    &head[..8],
                    target.tree.base.as_deref()?
                ),
            ),
            Self::Push(head) => (
                "Push",
                format!("Push {branch} at {} to origin/{branch}?", &head[..8]),
            ),
            _ => return None,
        })
    }
}

impl Review {
    pub fn new(target: Target, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let message = cx.new(|cx| InputState::new(window, cx).placeholder("Commit message"));
        cx.subscribe(&message, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        let mut review = Self {
            target,
            focus: cx.focus_handle(),
            message,
            files: UniformListScrollHandle::new(),
            lines: ListState::new(0, ListAlignment::Top, px(60.)),
            snapshot: None,
            phase: Phase::Ready,
            revision: 0,
            notice: None,
            notice_scroll: ScrollHandle::new(),
        };
        review.start(Job::Refresh, window, cx);
        review
    }

    pub fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }

    pub fn busy(&self) -> bool {
        matches!(self.phase, Phase::Writing)
    }

    fn set_phase(&mut self, phase: Phase, cx: &mut Context<Self>) {
        // Invalidate both GPUI's pressed button and its listener on every transition.
        self.revision += 1;
        self.phase = phase;
        cx.notify();
    }

    fn start(&mut self, job: Job, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.target.clone();
        let previous = self.snapshot.as_ref().and_then(Snapshot::file).cloned();
        self.notice = None;
        self.set_phase(
            match job {
                Job::Refresh | Job::Select(..) => Phase::Reading,
                _ => Phase::Writing,
            },
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let (notice, snapshot, job) = cx
                .background_spawn(async move {
                    let notice = job.apply(&target);
                    let snapshot = Snapshot::load(&target, &job, previous.as_ref());
                    (notice, snapshot, job)
                })
                .await;
            let _ = cx.update(|window, cx| {
                this.update(cx, |review, cx| {
                    if let Job::Commit(sent) = &job
                        && matches!(notice, Some(Ok(_)))
                        && &review.message.read(cx).value() == sent
                    {
                        review
                            .message
                            .update(cx, |input, cx| input.set_value("", window, cx));
                    }
                    review.notice = notice;
                    review.snapshot = match snapshot {
                        Ok(snapshot) => {
                            if snapshot.file().is_some() {
                                review
                                    .files
                                    .scroll_to_item(snapshot.index, ScrollStrategy::Nearest);
                            }
                            review
                                .lines
                                .reset(snapshot.patch.as_ref().map_or(0, |p| p.rows.len()));
                            Some(snapshot)
                        }
                        Err(error) => {
                            review.notice = Some(Err(error));
                            None
                        }
                    };
                    // A hook or remote ends what it prints with the reason.
                    review.notice_scroll.scroll_to_bottom();
                    review.set_phase(Phase::Ready, cx);
                })
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests;
