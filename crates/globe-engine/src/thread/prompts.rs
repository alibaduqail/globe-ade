//! Sending a prompt to an agent, starting one if need be, and stopping it.

use super::{
    Agent, Effect, Refusal, Thread,
    checkout::Purpose,
    submission::{Confirmed, Submission},
};
use crate::{accounts::Provider, history::Delivered, models::Catalog};
use globe_core::{git::Checked, runtime, session::Command};

impl Thread {
    /// What pressing Send means. During a reply the text joins the queue.
    /// Otherwise it goes to the model, effort and permissions selected now.
    pub fn submit(&mut self, catalog: &Catalog, text: &str) -> Result<(), Refusal> {
        self.submit_as(catalog, text, None)
    }

    /// [`Thread::submit`] with the change id of the remote client that asked.
    pub(crate) fn submit_as(
        &mut self,
        catalog: &Catalog,
        text: &str,
        id: Option<(String, Delivered)>,
    ) -> Result<(), Refusal> {
        if self.can_queue() && !self.archived() && !self.held() {
            let id = id.map(|(id, _)| (id, Delivered::Queued));
            return self.enqueue_as(catalog, text, id);
        }
        if self.archived() {
            return Err(Refusal::Archived);
        }
        if self.busy() {
            return Err(Refusal::Busy);
        }
        if self.held() {
            return Err(Refusal::Held);
        }
        if text.trim().is_empty() {
            return Err(Refusal::Empty);
        }
        self.error = None;
        let model = self.model(catalog);
        if let Err(error) = model.validate() {
            self.error = Some(error.clone());
            return Err(Refusal::Failed(error));
        }
        if !self.can_launch(model.provider) {
            return Err(self.missing_provider());
        }
        // The model on the button must not move under a prompt that is already on its way.
        if self.record.session.turns().is_empty() || self.choice().id.is_none() {
            self.record.model = Some(model);
        }
        self.effects.push(Effect::Taken { queued: false });
        let mut submission = Submission::new(self, catalog, text.to_owned());
        submission.id = id;
        self.send_prompt(catalog, submission)
    }

    /// Sends as soon as the folder for it has been checked.
    pub(super) fn send_prompt(
        &mut self,
        catalog: &Catalog,
        mut submission: Submission,
    ) -> Result<(), Refusal> {
        if let Some((id, asked)) = submission.id.take() {
            return self.record_delivery(id, asked, Purpose::Prompt(submission));
        }
        // On disk before the agent has it, or a crash would make Resume send it
        // twice without a word.
        if self.queue.sending && self.archive.is_some() {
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
            text,
            model,
            settings,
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
        if self
            .agent
            .as_ref()
            .is_some_and(|agent| agent.model != model || agent.settings != settings)
        {
            self.agent = None;
        }
        // Set for a new chat, which reads the memory in its instructions. A resumed
        // one keeps the instructions that it began with.
        let mut begins = None;
        if self.agent.is_none() {
            let Some(program) = self.executable.clone().or_else(|| model.provider.program()) else {
                self.pause_queue();
                return Err(self.missing_provider());
            };
            let resume = self.record.resume(&model);
            let (kit, version) = match &self.outfit {
                Some(outfit) => outfit.kit(&self.record),
                None => Default::default(),
            };
            begins = resume.is_none().then_some(version);
            let (runtime, updates) = match model.provider {
                Provider::Claude => runtime::start_claude(
                    program,
                    cwd,
                    &self.record.session,
                    resume,
                    settings.clone(),
                    kit,
                ),
                Provider::Codex => runtime::start_codex(
                    program,
                    cwd,
                    &self.record.session,
                    resume,
                    model.backend.clone(),
                    settings.clone(),
                    kit,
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
                updates,
            });
        }
        self.given = begins.unwrap_or_else(|| {
            let (note, version) = self.outfit.as_ref()?.note(&self.record)?;
            self.agent.as_ref()?.runtime.as_ref()?.note(note);
            Some(version)
        });
        self.send(Command::Prompt(text))?;
        if let Some(flight) = &mut self.flight {
            flight.handed = true;
        }
        Ok(())
    }

    /// Whether there is a CLI to start for this provider.
    pub(crate) fn can_launch(&self, provider: Provider) -> bool {
        self.executable.is_some() || provider.program().is_some()
    }

    fn missing_provider(&mut self) -> Refusal {
        let error = format!(
            "{} is missing. Open Settings → AI subscriptions to install it.",
            self.choice().provider.name()
        );
        self.error = Some(error.clone());
        self.changed();
        Refusal::Failed(error)
    }

    pub(super) fn send(&mut self, command: Command) -> Result<(), Refusal> {
        let Some(runtime) = self.agent.as_ref().and_then(|a| a.runtime.as_ref()) else {
            return Err(Refusal::Idle);
        };
        let sent = match runtime.send(command.clone()) {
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

    /// Stops the running reply and holds the queue. A prompt that still waits for
    /// its folder is dropped, and its text stays where it was.
    pub fn stop(&mut self) -> Result<(), Refusal> {
        self.queue.paused = true;
        let mut cancelled = false;
        if let Some(pending) = &mut self.preparing {
            pending.cancel_prompt();
            self.pause_queue();
            self.changed();
            cancelled = true;
        }
        // A tool can open during a turn, so the agent may need stopping too.
        if self.agent_active() && !self.stopping {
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
