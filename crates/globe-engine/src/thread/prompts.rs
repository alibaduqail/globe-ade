//! Sending a prompt to an agent, starting one if need be, and stopping it.

use super::{
    Agent, Effect, Message, Refusal, Thread,
    checkout::{Preparation, Purpose},
    submission::{Confirmed, Submission, comparison_model},
};
use crate::{
    accounts::Provider,
    history::Delivered,
    models::{Catalog, Model},
};
use globe_core::{
    git::{Checked, Pin},
    login_shell,
    runtime::{self, ACCOUNTS, Order, Permissions},
    session::Command,
};

/// A prompt that needs a new agent waits for what the old one left running.
pub(super) const LEFT_RUNNING: &str = "Something still runs in the background with the model, \
    effort, permissions, instructions or skills you had before. Stop it, or pick those again, to send this.";

fn not_installed(provider: Provider) -> String {
    let name = provider.name();
    format!("{name} isn’t installed. You can set it up under {ACCOUNTS}.")
}

impl Message {
    /// Globe stores long pastes in the original thread. A sibling can't read them.
    pub fn comparison_text(&self) -> bool {
        let pasted = self.text.split("/pasted/pasted-").skip(1).any(|tail| {
            tail.split_once(".txt").is_some_and(|(number, _)| {
                !number.is_empty() && number.bytes().all(|c| c.is_ascii_digit())
            })
        });
        !self.is_blank() && self.pictures.is_empty() && !pasted
    }
}

impl Thread {
    /// The comparison picker also checks Git and any tools running in the window.
    pub fn can_compare(&self) -> bool {
        self.open()
            && !self.at_work()
            && self.agent.is_none()
            && self.record.opened()
            && self.record.unsent()
            && self.record.worktree().is_none()
            && self.record.comparison.is_none()
            && self.record.origin.is_none()
            && self.record.parent().is_none()
            && self.queue().is_empty()
    }

    /// A failed or interrupted first send keeps its base for an individual retry.
    pub fn comparison_pin(&self) -> Option<&Pin> {
        self.record.comparison.as_ref()
    }

    pub(super) fn submit_comparison(
        &mut self,
        catalog: &Catalog,
        message: Message,
        model: Model,
        effort: Option<String>,
        pin: Pin,
    ) -> Result<(), Refusal> {
        if self.held() {
            return Err(Refusal::Held);
        }
        if !self.can_compare() || self.record.has_draft() && self.record.draft_message() != message
        {
            return Err(Refusal::Outdated);
        }
        if !message.comparison_text() {
            return Err(self.fail_folder(
                "Compare models with text only. Remove pictures and pasted files.".into(),
            ));
        }
        if self.record.permissions == Permissions::Bypass
            || comparison_model(catalog, &model, effort.as_deref()).is_none()
        {
            return Err(Refusal::SettingsChanged);
        }
        self.forget_lost_permissions();
        self.record.permissions = Permissions::Manual;
        self.record.model = Some(model);
        self.record.effort = effort;
        self.record.comparison = Some(pin);
        self.begin_submission(catalog, message, None)
    }

    /// What pressing Send means. During a reply the text joins the queue.
    /// Otherwise it goes to the model, effort and permissions selected now.
    pub fn submit(
        &mut self,
        catalog: &Catalog,
        message: impl Into<Message>,
    ) -> Result<(), Refusal> {
        self.submit_as(catalog, message.into(), None)
    }

    /// [`Thread::submit`] with the change id of the remote client that asked.
    pub(crate) fn submit_as(
        &mut self,
        catalog: &Catalog,
        message: Message,
        id: Option<(String, Delivered)>,
    ) -> Result<(), Refusal> {
        if self.can_queue() && !self.held() {
            let id = id.map(|(id, _)| (id, Delivered::Queued));
            return self.enqueue_as(catalog, message, id);
        }
        if self.busy() {
            return Err(Refusal::Busy);
        }
        if self.held() {
            return Err(Refusal::Held);
        }
        if message.is_blank() {
            return Err(Refusal::Empty);
        }
        if self.comparison_pin().is_some() {
            if !message.comparison_text() {
                return Err(self.fail_folder(
                    "Remove pictures and pasted files to retry this comparison.".into(),
                ));
            }
            if self.record.permissions != Permissions::Manual
                || comparison_model(catalog, self.choice(), self.record.effort.as_deref()).is_none()
            {
                return Err(self.fail_folder(
                    "Choose a listed model and Manual permissions to retry this comparison.".into(),
                ));
            }
        }
        self.begin_submission(catalog, message, id)
    }

    fn begin_submission(
        &mut self,
        catalog: &Catalog,
        message: Message,
        id: Option<(String, Delivered)>,
    ) -> Result<(), Refusal> {
        self.clear_error();
        let model = self.model(catalog);
        if let Err(error) = model.validate() {
            self.error = Some(error.clone());
            return Err(Refusal::Failed(error));
        }
        if self.comparison_pin().is_some() {
            self.keep_draft(message.clone());
        }
        if !self.can_launch(model.provider) {
            if self.comparison_pin().is_some() {
                self.save();
            }
            return Err(self.missing_provider());
        }
        // The model on the button must not move under a prompt that is already on its way.
        if self.record.unsent() || self.choice().id.is_none() {
            self.record.model = Some(model);
        }
        // Should it fail on its way, the thread is where the user looks for it.
        self.record.settled = false;
        self.effects.push(Effect::Taken { queued: false });
        let mut submission = Submission::new(self, catalog, message);
        submission.id = id;
        self.send_prompt(catalog, submission)
    }

    /// Sends as soon as the folder for it has been checked.
    pub(super) fn send_prompt(
        &mut self,
        catalog: &Catalog,
        mut submission: Submission,
    ) -> Result<(), Refusal> {
        if !self.record.opened() {
            self.open_transcript();
            self.preparing = Some(Preparation::Opening(Some(submission)));
            self.changed();
            return Ok(());
        }
        if let Some((id, asked)) = submission.id.take() {
            return self.record_delivery(id, asked, Purpose::Prompt(submission));
        }
        // On disk before the agent has it, or a crash would make Resume send it
        // twice without a word.
        if self.comparison_pin().is_some() || self.record.queue.sending && self.archive.is_some() {
            return self.record_first(Purpose::Prompt(submission));
        }
        match self.in_workspace(Purpose::Prompt(submission))? {
            Some((cwd, Purpose::Prompt(submission))) => self.submit_in(catalog, cwd, submission),
            _ => Ok(()),
        }
    }

    pub(super) fn submit_in(
        &mut self,
        catalog: &Catalog,
        cwd: Checked,
        submission: Submission,
    ) -> Result<(), Refusal> {
        let Some(Confirmed {
            message,
            model,
            mut settings,
        }) = submission.confirm(self, catalog)
        else {
            self.pause_queue();
            self.error = Some(
                "Model, effort or permissions changed during checkout. Review the message before sending."
                    .into(),
            );
            if let Some(flight) = self.flight.take() {
                self.forget(&flight);
                self.delivered = Some((flight.id, Err(Refusal::SettingsChanged)));
            }
            return Err(Refusal::SettingsChanged);
        };
        if model.provider == Provider::Codex
            && let Some(agent) = &self.agent
        {
            // Its thread keeps what it started with, so a new answer is no reason to end it.
            settings.instructions = agent.settings.instructions;
        }
        if self
            .agent
            .as_ref()
            .is_some_and(|agent| agent.model != model || agent.settings != settings)
        {
            // A new agent takes the place of this one, and all it runs ends with it.
            if self.left_running() {
                return Err(self.fail_folder(LEFT_RUNNING.into()));
            }
            self.agent = None;
        }
        if self.agent.is_none() {
            let Some(program) = self.executable.clone().or_else(|| model.provider.program()) else {
                self.pause_queue();
                return Err(self.missing_provider());
            };
            let resume = self.record.resume(&model);
            let started = match &self.archive {
                Some(archive) => archive.note_agent().map_err(|why| self.fail_folder(why))?,
                None => Box::new(|_| Ok(())),
            };
            let (runtime, updates) = match model.provider {
                Provider::Claude => runtime::start_claude(
                    program,
                    cwd,
                    &self.record.session,
                    resume,
                    settings.clone(),
                    started,
                ),
                Provider::Codex => runtime::start_codex(
                    program,
                    cwd,
                    &self.record.session,
                    resume.map(|resume| resume.session),
                    model.backend.clone(),
                    settings.clone(),
                    started,
                ),
            };
            self.agents += 1;
            self.effects
                .push(Effect::Agent(self.agents, updates.clone()));
            self.agent = Some(Agent {
                id: self.agents,
                model,
                settings,
                runtime: Some(runtime),
                allowed: Vec::new(),
                forget: false,
                updates,
            });
        }
        self.send(Order {
            command: Command::Prompt(message.text),
            pictures: message.pictures,
            folder: self.pictures_folder().unwrap_or_default(),
        })?;
        if let Some(flight) = &mut self.flight {
            flight.handed = true;
        }
        Ok(())
    }

    /// Whether there is a CLI to start for this provider.
    pub(crate) fn can_launch(&self, provider: Provider) -> bool {
        self.executable.is_some() || provider.program().is_some() || login_shell::asking()
    }

    /// Takes back that a CLI isn't installed, once it is. Returns whether it did.
    pub(crate) fn look_for_provider(&mut self) -> bool {
        let arrived = |provider: &Provider| {
            self.error.as_ref() == Some(&not_installed(*provider)) && self.can_launch(*provider)
        };
        let arrived = [Provider::Claude, Provider::Codex].iter().any(arrived);
        if arrived {
            self.error = None;
            self.changed();
        }
        arrived
    }

    fn missing_provider(&mut self) -> Refusal {
        let error = not_installed(self.choice().provider);
        self.error = Some(error.clone());
        self.changed();
        Refusal::Failed(error)
    }

    pub(super) fn send(&mut self, order: impl Into<Order>) -> Result<(), Refusal> {
        let Some(runtime) = self.agent.as_ref().and_then(|a| a.runtime.as_ref()) else {
            return Err(Refusal::Idle);
        };
        let order = order.into();
        let command = order.command.clone();
        let sent = match runtime.send(order) {
            Ok(()) => {
                if command == Command::Interrupt {
                    self.stopping = true;
                } else {
                    self.pending = Some(command);
                }
                Ok(())
            }
            Err(error) => {
                self.pause_queue();
                self.error = Some(error.clone());
                Err(Refusal::Failed(error))
            }
        };
        self.changed();
        sent
    }

    /// Stops the running reply and holds the queue. With no reply, stops what
    /// runs in the background. A prompt that still waits for its folder is
    /// dropped, and its text stays where it was. So does a checkout that isn't
    /// finished.
    pub fn stop(&mut self) -> Result<(), Refusal> {
        self.pause_queue();
        self.taken_time = None;
        let mut cancelled = false;
        if let Some(pending) = &mut self.preparing {
            if let Some(submission) = pending.cancel() {
                self.refuse(submission, Refusal::Failed("Not sent.".into()));
            }
            self.pause_queue();
            self.changed();
            cancelled = true;
        }
        // A tool can open during a turn, so the agent may need stopping too.
        if (self.replying() || self.left_running()) && !self.stopping {
            self.send(Command::Interrupt)
        } else if cancelled {
            Ok(())
        } else if self.stopping {
            Err(Refusal::Stopping)
        } else {
            Err(Refusal::Idle)
        }
    }
}
