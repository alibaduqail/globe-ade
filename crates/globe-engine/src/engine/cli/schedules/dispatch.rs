use super::super::{Accepted, RunStatus, Space, ThreadHandle, UNKNOWN, accepted, wait};
use super::{Destination, Engine, Run, Spec, Status, Task};
use crate::{
    engine::{SupervisedAction, SupervisedId, SupervisedLaunch},
    history::WorkspaceChoice,
    thread::Thread,
};
use globe_core::runtime::InteractionMode;
use sha2::{Digest, Sha256};
use uuid::Uuid;

const UNAVAILABLE: &str =
    "Open the original project and check its saved threads before running this task.";
const THREAD: &str = "Open the selected thread, with Supervised permissions, no session grants and the original model.";
const ENDED: &str = "This run is no longer active. Refresh the list.";

impl Thread {
    pub fn accepts_scheduled_prompts(&self) -> bool {
        let record = self.record();
        record.board_agent().is_none()
            && record.opened()
            && !record.unsent()
            && self.open()
            && self.supervised()
    }
}

impl Spec {
    /// Checked both at setup and just before delivery. The supervised endpoint
    /// repeats the model, project and permission checks under the thread lock.
    pub(super) fn target(&self, engine: &Engine) -> Result<(Space, Option<ThreadHandle>), String> {
        self.validate()?;
        engine.catalog().check_policy(&self.model)?;
        let space = engine
            .spaces()
            .into_iter()
            .find(|s| s.id() == self.project)
            .filter(|s| {
                engine.service_ready(&self.project)
                    && s.root.is_dir()
                    && s.root.canonicalize().as_ref().ok() == Some(&s.root)
            })
            .ok_or(UNAVAILABLE)?;
        let Destination::Thread { thread } = &self.destination else {
            return Ok((space, None));
        };
        let handle = engine.thread(thread).ok_or(THREAD)?;
        let _ = handle.opened().recv_blocking();
        if !handle
            .read_open(|t| {
                t.accepts_scheduled_prompts()
                    && t.record().project == space.root
                    && t.model(&engine.catalog()) == self.model
            })
            .unwrap_or(false)
        {
            return Err(THREAD.into());
        }
        Ok((space, Some(handle)))
    }
}

impl Task {
    fn receipt(&self, run: &Run) -> SupervisedId {
        SupervisedId {
            launched_by: None,
            project: self.spec.project.clone(),
            command: format!("orbit.schedule.{}.{}", self.id, run.id),
            message: Some(format!("orbit.schedule.message.{}", run.id)),
            fingerprint: Sha256::digest(self.spec.prompt.as_bytes()).into(),
            launch: matches!(self.spec.destination, Destination::New { .. }),
            images: Vec::new(),
        }
    }

    pub(super) fn deliver(&self, engine: &Engine) -> Run {
        let mut run = self.history[0].clone();
        let id = self.receipt(&run);
        let send = || {
            let (space, handle) = self.spec.target(engine)?;
            let text = &self.spec.prompt;
            let model = self.spec.model.clone();
            let pending = match &self.spec.destination {
                Destination::New { worktree, plan } => engine.launch_supervised(
                    &id,
                    SupervisedLaunch {
                        text,
                        title: &self.spec.title,
                        group: None,
                        model,
                        interaction: if *plan {
                            InteractionMode::Plan
                        } else {
                            InteractionMode::Default
                        },
                        workspace: if *worktree {
                            WorkspaceChoice::NewWorktree
                        } else {
                            WorkspaceChoice::Project
                        },
                    },
                    Vec::new(),
                ),
                Destination::Thread { .. } => {
                    handle
                        .ok_or(THREAD)?
                        .act_supervised(&space, &id, Vec::new(), |thread, _| {
                            Ok(if thread.record().session.turn_open() {
                                SupervisedAction::Queue { text, model }
                            } else {
                                SupervisedAction::Send { text, model }
                            })
                        })
                }
            };
            accepted(pending)
        };
        run.status = match send() {
            Ok(Accepted::ThreadStarted(thread)) => {
                run.thread = Some(thread);
                Status::Running
            }
            Ok(Accepted::Started) => Status::Running,
            Ok(Accepted::Queued) => Status::Queued,
            Ok(Accepted::Done) => Status::Unknown,
            Err(error) if error == UNKNOWN => Status::Unknown,
            Err(error) => Status::Failed(error.chars().take(512).collect()),
        };
        run
    }

    pub(super) fn observe(&self, engine: &Engine) -> Run {
        let mut run = self.history[0].clone();
        let id = self.receipt(&run);
        if run.thread.is_none()
            && let Some(Ok(Ok(Accepted::ThreadStarted(thread)))) = engine
                .supervised_outcome(&id)
                .map(|outcome| outcome.try_recv())
        {
            run.thread = Some(thread);
        }
        let handle = run
            .thread
            .as_deref()
            .and_then(|thread| engine.thread(thread));
        let (Some(handle), Ok(key)) = (handle, id.encode()) else {
            run.status = Status::Unknown;
            return run;
        };
        let _ = handle.opened().recv_blocking();
        run.status = handle
            .read_open(|thread| {
                if !thread.record().opened() {
                    return Status::Unknown;
                }
                let queued = thread
                    .queue()
                    .prompts()
                    .any(|(change, _)| change == Some(&key));
                if !queued
                    && !thread
                        .record()
                        .deliveries
                        .iter()
                        .any(|d| d.id == key && d.turn.is_some())
                {
                    return if run.status == Status::Starting {
                        Status::Unknown
                    } else {
                        Status::Stopped
                    };
                }
                match wait::outcome(thread, &key) {
                    None if queued => Status::Queued,
                    None => Status::Running,
                    Some(result) => match result.status {
                        RunStatus::Completed => Status::Completed,
                        RunStatus::Failed => Status::Failed(
                            result
                                .error
                                .unwrap_or_else(|| "The agent failed.".into())
                                .chars()
                                .take(512)
                                .collect(),
                        ),
                        RunStatus::Stopped => Status::Stopped,
                        RunStatus::Waiting => Status::Waiting,
                    },
                }
            })
            .unwrap_or(Status::Unknown);
        run
    }

    pub(super) fn cancel(&self, engine: &Engine, run_id: &str) -> Result<(), String> {
        let run = self
            .history
            .first()
            .filter(|run| run.id == run_id && run.status.active())
            .ok_or(ENDED)?;
        let key = self.receipt(run).encode().map_err(|_| ENDED)?;
        let handle = run
            .thread
            .as_deref()
            .and_then(|id| engine.thread(id))
            .ok_or(ENDED)?;
        let _ = handle.opened().recv_blocking();
        // Resolve the receipt under the same lock as queue removal. If it moved
        // into a turn, stop only that turn, never whatever followed it.
        let project = handle_project(&self.spec, engine)?;
        let turn = handle.client(|inner, catalog| {
            let thread = &mut inner.thread;
            if inner.closed || thread.record().project != project {
                return Err(ENDED);
            }
            let number = thread
                .queue()
                .prompts()
                .zip(thread.queue().previews())
                .find_map(|((id, _), (number, _, _))| (id == Some(&key)).then_some(number));
            if let Some(number) = number {
                thread
                    .remove_queued(catalog, number)
                    .map_err(|_| "The queued prompt is already being sent. Refresh and retry.")?;
                return Ok(None);
            }
            let index = thread
                .record()
                .deliveries
                .iter()
                .find(|d| d.id == key)
                .and_then(|d| d.turn)
                .ok_or(ENDED)?;
            Ok(Some(index))
        })?;
        if let Some(turn) = turn {
            accepted(engine.stop(&Uuid::new_v4().to_string(), handle.id(), turn))?;
        }
        Ok(())
    }
}

fn handle_project(spec: &Spec, engine: &Engine) -> Result<std::path::PathBuf, &'static str> {
    engine
        .spaces()
        .into_iter()
        .find(|space| space.id() == spec.project)
        .map(|space| space.root)
        .ok_or(UNAVAILABLE)
}
