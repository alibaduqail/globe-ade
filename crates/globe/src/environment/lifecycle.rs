//! Only approved snapshots from the local profile enter these queues. The worker
//! checks the approval again after waiting for a terminal.
use super::{End, Environment, Note, RunPanel, Runner};
use crate::{
    press::Serial,
    runner::Slot,
    ui::{self, button},
};
use globe_core::{
    git::{Target, Workspace},
    readable::visible,
    runtime::{
        InteractionMode, Permissions,
        repositories::actions::{
            Approval, HandoffSetup, MAX_SCRIPTS, Prepared, worktree_variables,
        },
    },
};
use globe_engine::engine::ThreadHandle;
use gpui::{prelude::*, *};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::Arc,
};

const CHANGED: &str = "The thread or its approved worktree setup changed before launch.";

struct Handoff {
    plan: Arc<HandoffSetup>,
    thread: ThreadHandle,
    run: String,
    variables: String,
}

impl Handoff {
    // The host has saved the new workspace but can still be finishing setup.
    fn run(thread: &ThreadHandle, target: &Target) -> Option<String> {
        if !thread.engine().caught_up() {
            return None;
        }
        thread.read_open(|t| {
            let record = t.record();
            let turn = record.turn_count().checked_sub(1)?;
            (t.open()
                && !t.stopping()
                && !t.direct_checkout()
                && t.agent().is_none()
                && t.pending().is_none()
                && t.queue().is_empty()
                && t.save_error().is_none()
                && t.error().is_none()
                && record.origin.is_none()
                && record.permissions == Permissions::Bypass
                && record.interaction == InteractionMode::Default
                && record.prompt_id(turn).is_none()
                && record.draft.trim().is_empty()
                && record.draft_pictures.is_empty()
                && matches!(t.workspace(), Some(Workspace::Worktree(ref actual)) if actual == target))
            .then(|| record.run_id(turn))
        })?
    }

    fn matches(&self, saved: &Environment) -> bool {
        self.variables == saved.variables
            && self
                .plan
                .scripts()
                .eq(saved.actions.iter().filter(|s| s.run_on_worktree_create))
            && self.plan.scripts().all(|script| {
                let mut grants = saved
                    .automatic
                    .iter()
                    .filter(|a| a.script().name == script.name);
                grants.next().map(Approval::script) == Some(script) && grants.next().is_none()
            })
            && self.plan.background().all(|a| saved.automatic.contains(a))
    }

    fn current(&self, target: &Target) -> bool {
        Self::run(&self.thread, target).as_ref() == Some(&self.run)
    }

    fn prepare(
        &self,
        store: &Path,
        target: &Target,
        approval: &Approval,
    ) -> Result<Prepared, String> {
        let prepared = self.plan.prepare_background(store, target, approval)?;
        // Use the physical profile path. Joining an empty project subdirectory
        // adds a slash to the working directory but not to T3_WORKTREE_ROOT.
        let mut resolved = target.clone();
        resolved.root = prepared.folder.path().components().collect();
        if prepared.variables != worktree_variables(&resolved, &self.variables)?
            || !self.current(target)
        {
            return Err(CHANGED.into());
        }
        Ok(prepared)
    }
}

enum Creation {
    Pending,
    Automatic,
    Handoff(Arc<Handoff>),
    HandedOff,
}

struct Job {
    approval: Approval,
    settle: bool,
    runner: Entity<Runner>,
}

#[derive(Default)]
struct Queue {
    waiting: VecDeque<Approval>,
    slot: Option<Task<()>>,
}

pub(crate) struct Lifecycle {
    target: Target,
    store: PathBuf,
    settings: Entity<Environment>,
    setup: Queue,
    cleanup: Queue,
    creation: Creation,
    jobs: Vec<Job>,
    selected: Option<EntityId>,
    revision: usize,
}

impl Lifecycle {
    pub fn new(
        target: Target,
        store: PathBuf,
        settings: Entity<Environment>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&settings, |this, settings, cx| {
            if let Creation::Handoff(h) = &this.creation
                && !h.matches(settings.read(cx))
            {
                this.stop_handoff(cx);
            }
            let saved = settings.read(cx);
            let valid =
                |a: &Approval| saved.automatic.contains(a) && saved.actions.contains(a.script());
            for queue in [&mut this.setup, &mut this.cleanup] {
                queue.waiting.retain(valid);
                if queue.waiting.is_empty() {
                    queue.slot = None;
                }
            }
            let revoked: Vec<_> = this
                .jobs
                .iter()
                .filter(|j| (j.settle || !this.is_handoff()) && !valid(&j.approval))
                .map(|j| j.runner.clone())
                .collect();
            for runner in revoked {
                runner.update(cx, |r, cx| r.stop(cx));
            }
            this.pump(cx);
        })
        .detach();
        Self {
            target,
            store,
            settings,
            setup: Queue::default(),
            cleanup: Queue::default(),
            creation: Creation::Pending,
            jobs: Vec::new(),
            selected: None,
            revision: 0,
        }
    }

    fn queue(&mut self, settle: bool) -> &mut Queue {
        if settle {
            &mut self.cleanup
        } else {
            &mut self.setup
        }
    }

    fn enqueue(&mut self, settle: bool, cx: &mut Context<Self>) {
        let saved = self.settings.read(cx);
        let pending = saved
            .actions
            .iter()
            .take(MAX_SCRIPTS)
            .filter(|s| {
                if settle {
                    s.run_on_settle
                } else {
                    s.run_on_worktree_create && s.asynchronous
                }
            })
            .filter_map(|s| saved.automatic.iter().find(|a| a.script() == s).cloned())
            .collect();
        self.queue(settle).waiting = pending;
        self.pump(cx);
    }

    pub fn created(&mut self, cx: &mut Context<Self>) {
        if matches!(self.creation, Creation::Pending) {
            self.creation = Creation::Automatic;
            self.enqueue(false, cx);
        }
    }

    pub fn is_handoff(&self) -> bool {
        matches!(self.creation, Creation::Handoff(_) | Creation::HandedOff)
    }

    pub fn handoff_for(&self, thread: &ThreadHandle) -> bool {
        self.is_handoff() && thread.read(|t| {
            matches!(t.workspace(), Some(Workspace::Worktree(target)) if target == self.target)
        })
    }

    pub fn handoff(
        &mut self,
        target: &Target,
        plan: Arc<HandoffSetup>,
        thread: ThreadHandle,
        cx: &mut Context<Self>,
    ) -> Result<usize, String> {
        if target != &self.target || !matches!(self.creation, Creation::Pending) {
            return Err("This checkout changed or its setup has already started.".into());
        }
        let saved = self.settings.read(cx);
        let handoff = Handoff {
            run: Handoff::run(&thread, target).ok_or(CHANGED)?,
            thread,
            plan,
            variables: saved.variables.clone(),
        };
        if !handoff.matches(saved) {
            return Err(CHANGED.into());
        }
        self.setup.waiting = handoff.plan.background().cloned().collect();
        let count = self.setup.waiting.len();
        self.creation = Creation::Handoff(Arc::new(handoff));
        self.pump(cx);
        Ok(count)
    }

    pub fn check_handoff(&mut self, cx: &mut Context<Self>) {
        if let Creation::Handoff(h) = &self.creation
            && !h.current(&self.target)
        {
            self.stop_handoff(cx);
            self.pump(cx);
        }
    }

    fn cancel_queued(&mut self, cx: &mut Context<Self>) {
        if self.is_handoff()
            && let Some(approval) = self.setup.waiting.pop_front()
        {
            let runner = cx.new(|_| Runner::cancelled());
            self.selected = Some(runner.entity_id());
            self.jobs.push(Job {
                approval,
                settle: false,
                runner,
            });
        }
        self.setup = Queue::default();
    }

    fn stop_handoff(&mut self, cx: &mut Context<Self>) {
        self.cancel_queued(cx);
        for job in &self.jobs {
            if !job.settle {
                job.runner.update(cx, |r, cx| r.stop(cx));
            }
        }
        self.creation = Creation::HandedOff;
    }

    pub fn settle(&mut self, settled: bool, run_cleanup: bool, cx: &mut Context<Self>) {
        self.cleanup = Queue::default();
        if settled && self.is_handoff() {
            self.stop_handoff(cx);
        } else if settled {
            self.setup.waiting.retain(|a| !a.script().stop_on_settle);
            if self.setup.waiting.is_empty() {
                self.setup.slot = None;
            }
        }
        for job in &self.jobs {
            if job.settle || (settled && !self.is_handoff() && job.approval.script().stop_on_settle)
            {
                job.runner.update(cx, |r, cx| r.stop(cx));
            }
        }
        if settled && run_cleanup {
            self.enqueue(true, cx);
        } else {
            self.pump(cx);
        }
    }

    fn pump(&mut self, cx: &mut Context<Self>) {
        self.revision = self.revision.wrapping_add(1);
        if matches!(self.creation, Creation::Handoff(_))
            && self.setup.waiting.is_empty()
            && !self
                .jobs
                .iter()
                .any(|j| !j.settle && j.runner.read(cx).busy())
        {
            self.creation = Creation::HandedOff;
        }
        for settle in [false, true] {
            if settle
                && self.jobs.iter().any(|j| {
                    (j.settle || self.is_handoff() || j.approval.script().stop_on_settle)
                        && j.runner.read(cx).busy()
                })
            {
                continue;
            }
            let queue = self.queue(settle);
            if queue.slot.is_some() || queue.waiting.is_empty() {
                continue;
            }
            queue.slot = Some(cx.spawn(async move |this, cx| {
                let slot = Slot::acquire(settle).await;
                let _ = this.update(cx, |this, cx| {
                    if !settle
                        && let Creation::Handoff(h) = &this.creation
                        && !h.matches(this.settings.read(cx))
                    {
                        this.stop_handoff(cx);
                        return this.pump(cx);
                    }
                    let queue = this.queue(settle);
                    queue.slot = None;
                    if let Some(approval) = queue.waiting.pop_front() {
                        let runner = cx.new(Runner::new);
                        cx.subscribe(&runner, move |this, runner, end: &End, cx| {
                            if *end == End::Failed
                                || (*end == End::Stopped && !settle && this.is_handoff())
                            {
                                this.selected = Some(runner.entity_id());
                            } else {
                                this.jobs.retain(|j| j.runner != runner);
                            }
                            this.pump(cx);
                        })
                        .detach();
                        // Retain the most recent failures, never an unbounded history of terminals.
                        if this
                            .jobs
                            .iter()
                            .filter(|j| !j.runner.read(cx).busy())
                            .count()
                            >= 3
                            && let Some(i) =
                                this.jobs.iter().position(|j| !j.runner.read(cx).busy())
                        {
                            this.jobs.remove(i);
                        }
                        let store = this.store.clone();
                        let target = this.target.clone();
                        let handoff = match &this.creation {
                            Creation::Handoff(h) if !settle => Some(h.clone()),
                            _ => None,
                        };
                        runner.update(cx, |r, cx| {
                            r.automatic(
                                approval.clone(),
                                slot,
                                move |approval| match handoff {
                                    Some(h) => h.prepare(&store, &target, approval),
                                    None => approval.prepare(&store, &target),
                                },
                                cx,
                            )
                        });
                        this.jobs.push(Job {
                            approval,
                            settle,
                            runner,
                        });
                    }
                    this.pump(cx);
                });
            }));
        }
        cx.notify();
    }

    fn waiting(&self) -> usize {
        self.setup.waiting.len() + self.cleanup.waiting.len()
    }

    pub fn busy(&self, cx: &App) -> bool {
        self.waiting() > 0 || self.jobs.iter().any(|j| j.runner.read(cx).busy())
    }

    pub fn keeps_open(&self, cx: &App) -> bool {
        !self.cleanup.waiting.is_empty()
            || self
                .setup
                .waiting
                .iter()
                .any(|a| !a.script().stop_on_settle)
            || self.jobs.iter().any(|j| {
                (j.settle || !j.approval.script().stop_on_settle) && j.runner.read(cx).busy()
            })
    }

    pub fn note(&self, cx: &App) -> Option<Note> {
        if let Some(job) = self.jobs.iter().find(|j| j.runner.read(cx).busy()) {
            Some(Note::Running(format!(
                "{} running",
                visible(&job.approval.script().name)
            )))
        } else if self.waiting() > 0 {
            Some(Note::Running("Worktree actions queued".into()))
        } else {
            self.jobs.last().map(|j| {
                let end = if j.runner.read(cx).stopped() {
                    "stopped"
                } else {
                    "failed"
                };
                Note::Failed(format!("{} {end}", visible(&j.approval.script().name)))
            })
        }
    }

    fn selected(&self) -> Option<&Job> {
        self.jobs
            .iter()
            .find(|j| Some(j.runner.entity_id()) == self.selected)
            .or_else(|| self.jobs.last())
    }

    pub(super) fn output_focused(&self, window: &Window, cx: &App) -> bool {
        self.selected().is_some_and(|job| {
            let r = job.runner.read(cx);
            r.busy()
                && r.output()
                    .is_some_and(|o| o.read(cx).focus_handle().is_focused(window))
        })
    }
}

impl Render for Lifecycle {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div()
            .id("worktree-action-list")
            .max_h(relative(0.4))
            .overflow_y_scroll();
        if self.waiting() > 0 {
            list = list.child(
                button(
                    "cancel-worktree-queue",
                    format!("Cancel {} queued", self.waiting()),
                )
                .small()
                .acts_on(Serial(self.revision))
                .on_click(cx.listener(|this, rev, _, cx| {
                    if *rev == Serial(this.revision) {
                        this.cancel_queued(cx);
                        this.cleanup = Queue::default();
                        this.pump(cx);
                    }
                })),
            );
        }
        let selected = self.selected().map(|j| j.runner.clone());
        for (i, job) in self.jobs.iter().enumerate() {
            let id = job.runner.entity_id();
            let busy = job.runner.read(cx).busy();
            let state = if job.runner.read(cx).stopped() {
                "Stopped"
            } else if !busy {
                "Failed"
            } else if job.settle {
                "Cleanup"
            } else {
                "Setup"
            };
            let label = format!("{state} · {}", visible(&job.approval.script().name));
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        button(("worktree-output", i), label)
                            .small()
                            .quiet()
                            .flex_1()
                            .min_w_0()
                            .selected(selected.as_ref() == Some(&job.runner))
                            .acts_on(id)
                            .on_click(cx.listener(|this, id, _, cx| {
                                this.selected = Some(*id);
                                cx.notify();
                            })),
                    )
                    .child(
                        button(("worktree-stop", i), if busy { "Stop" } else { "Dismiss" })
                            .small()
                            .when(busy, |b| b.danger())
                            .acts_on((id, if busy { "stop" } else { "dismiss" }))
                            .on_click(cx.listener(move |this, (id, _), _, cx| {
                                if let Some(i) =
                                    this.jobs.iter().position(|j| j.runner.entity_id() == *id)
                                {
                                    if busy {
                                        this.jobs[i].runner.update(cx, |r, cx| r.stop(cx));
                                    } else {
                                        this.jobs.remove(i);
                                    }
                                    cx.notify();
                                }
                            })),
                    ),
            );
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(list)
            .when_some(selected, |v, r| v.child(div().flex_1().min_h_0().child(r)))
    }
}

impl RunPanel {
    pub fn attach_actions(&mut self, actions: Entity<Lifecycle>, cx: &mut Context<Self>) {
        cx.observe(&actions, |panel, actions, cx| {
            if actions.read(cx).is_handoff() {
                panel.missed = false;
            }
            if !panel.lifecycle_active(cx) {
                panel.show_lifecycle = false;
            }
            cx.notify();
        })
        .detach();
        self.lifecycle = Some(actions);
        cx.notify();
    }

    pub(super) fn lifecycle_button(&self, cx: &Context<Self>) -> Option<ui::Button> {
        let actions = self.lifecycle.as_ref()?;
        let count = actions.read(cx).waiting() + actions.read(cx).jobs.len();
        (count > 0).then(|| {
            button("worktree-actions", format!("Worktree actions ({count})"))
                .small()
                .acts_on(actions.entity_id())
                .on_click(cx.listener(|this, _, _, cx| {
                    this.show_lifecycle = true;
                    cx.notify();
                }))
        })
    }

    pub(super) fn lifecycle_active(&self, cx: &App) -> bool {
        self.lifecycle.as_ref().is_some_and(|actions| {
            let actions = actions.read(cx);
            actions.waiting() != 0 || !actions.jobs.is_empty()
        })
    }

    pub(super) fn lifecycle_view(&self, cx: &Context<Self>) -> Div {
        div()
            .debug_selector(|| "run-panel".into())
            .size_full()
            .flex()
            .flex_col()
            .p(px(16.))
            .gap(px(10.))
            .text_size(px(13.))
            .text_color(ui::TEXT)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child("Worktree actions")
                    .child(
                        button("worktree-back", "Back")
                            .small()
                            .acts_on(crate::press::Fixed)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_lifecycle = false;
                                cx.notify();
                            })),
                    ),
            )
            .children(
                self.lifecycle
                    .iter()
                    .cloned()
                    .map(|j| div().flex_1().min_h_0().child(j)),
            )
    }
}
