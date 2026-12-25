//! One review belongs to one checkout for its whole lifetime.
use globe_core::git::{self, Area, Change, Changes, Stop, Target};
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
    notice: Option<Result<String, String>>,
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
    Writing(Stop),
}

#[derive(Clone)]
enum Job {
    Refresh,
    Select(Arc<Changes>, usize),
    Stage(Vec<Change>),
    Unstage(Vec<Change>),
    Discard(Change),
    Commit(SharedString, Arc<Changes>),
    Merge(Arc<Changes>),
    Push(Arc<Changes>),
}

struct Snapshot {
    changes: Arc<Changes>,
    index: usize,
    patch: Result<Patch, String>,
}

struct Patch {
    rows: Arc<[(char, SharedString)]>,
}

impl Patch {
    fn new(text: String) -> Self {
        // Bound each layout even for a minified file.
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
        Self { rows: rows.into() }
    }
}

impl Snapshot {
    fn load(target: &Target, job: &Job, previous: Option<&Change>) -> Result<Self, String> {
        let (mut changes, index) = if let Job::Select(changes, index) = job {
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
        let patch = match changes.files.get(index) {
            Some(file) => git::diff(target, file).and_then(|preview| {
                // What is on screen now is what Stage and Discard may touch.
                Arc::make_mut(&mut changes).files[index] = preview.change;
                preview.patch.map(Patch::new)
            }),
            None => Ok(Patch::new(String::new())),
        };
        Ok(Self {
            changes,
            index,
            patch,
        })
    }

    /// The changes in this area that one button can stage or unstage. A conflict
    /// is for the user to resolve first.
    fn all(&self, area: Area) -> Vec<Change> {
        let files = self.changes.files.iter();
        files
            .filter(|file| file.area == area && file.kind != 'U')
            .cloned()
            .collect()
    }

    fn file(&self) -> Option<&Change> {
        self.changes.files.get(self.index)
    }
}

fn count(files: usize) -> String {
    match files {
        1 => "1 file".into(),
        _ => format!("{files} files"),
    }
}

/// A warning for a question, when these files still hold conflict markers.
fn marked(changes: &Changes, area: Area) -> String {
    let marked = changes.markers.iter().filter(|(place, _)| *place == area);
    let names: Vec<_> = marked.map(|(_, path)| path.display().to_string()).collect();
    if names.is_empty() {
        return String::new();
    }
    format!("Conflict markers are still in {}. ", names.join(", "))
}

impl Job {
    fn apply(&self, target: &Target, stop: &Stop) -> Option<Result<String, String>> {
        Some(match self {
            Self::Refresh | Self::Select(..) => return None,
            Self::Stage(files) => {
                git::stage(target, files).map(|_| format!("Staged {}.", count(files.len())))
            }
            Self::Unstage(files) => {
                git::unstage(target, files).map(|_| format!("Unstaged {}.", count(files.len())))
            }
            Self::Discard(file) => git::discard(target, file).map(|_| match file.kind {
                '?' => "Deleted the file.".into(),
                _ => "Discarded unstaged changes.".into(),
            }),
            Self::Commit(message, changes) => {
                let staged = changes.files.iter().filter(|f| f.area == Area::Staged);
                let staged = count(staged.count());
                git::commit(target, message, changes, stop).map(|_| format!("Committed {staged}."))
            }
            Self::Merge(changes) => {
                git::merge(target, changes, stop).map(|_| "Merged into the base branch.".into())
            }
            Self::Push(changes) => {
                git::push(target, changes, stop).map(|_| "Pushed branch to origin.".into())
            }
        })
    }

    fn confirmation(&self, target: &Target) -> Option<(&'static str, String)> {
        Some(match self {
            Self::Discard(file) if file.kind == '?' => (
                "Delete",
                format!("Permanently delete the new file {:?}?", file.path),
            ),
            Self::Discard(file) => (
                "Discard",
                format!("Permanently discard unstaged changes to {:?}?", file.path),
            ),
            Self::Commit(_, changes) => {
                let warning = marked(changes, Area::Staged);
                if warning.is_empty() {
                    return None;
                }
                ("Commit", format!("{warning}Commit anyway?"))
            }
            Self::Merge(changes) => (
                "Merge",
                format!(
                    "{}Merge {} at {} into {} in the original checkout?",
                    marked(changes, Area::Committed),
                    changes.branch.as_deref()?,
                    &changes.head[..8],
                    target.tree.base.as_deref()?
                ),
            ),
            Self::Push(changes) => {
                let branch = changes.branch.as_deref()?;
                (
                    "Push",
                    format!(
                        "{}Push {branch} at {} to origin/{branch}?",
                        marked(changes, Area::Committed),
                        &changes.head[..8]
                    ),
                )
            }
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
        matches!(self.phase, Phase::Writing(_))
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
        let stop = Stop::default();
        self.notice = None;
        self.set_phase(
            match job {
                Job::Refresh | Job::Select(..) => Phase::Reading,
                _ => Phase::Writing(stop.clone()),
            },
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let (notice, snapshot, job) = cx
                .background_spawn(async move {
                    let notice = job.apply(&target, &stop);
                    let snapshot = Snapshot::load(&target, &job, previous.as_ref());
                    (notice, snapshot, job)
                })
                .await;
            let _ = cx.update(|window, cx| {
                this.update(cx, |review, cx| {
                    if let Job::Commit(sent, _) = &job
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
