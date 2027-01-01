//! Sending a prompt to an agent, starting one if need be, and stopping it.

use super::{
    Agent, Effect, Message, Refusal, Thread,
    checkout::{Preparation, Purpose},
    submission::{Confirmed, Submission, comparison_model},
};
use crate::{
    accounts::Provider,
    history::{
        ContextTransfer, Delivered, LaunchOutput, TransferCheckout, TransferState, Visibility,
    },
    models::{Catalog, Model},
};
use globe_core::{
    git::{Checked, Pin},
    login_shell, policy,
    runtime::{self, ACCOUNTS, InteractionMode, Order, Permissions},
    session::{Command, Picture},
};

pub(super) enum Merge {
    Preparing {
        key: String,
        text: String,
        next: usize,
        model: Model,
    },
    Dispatched {
        key: String,
        pictures: Vec<Picture>,
    },
}

/// A prompt that needs a new agent waits for what the old one left running.
pub(super) const LEFT_RUNNING: &str = "Something still runs in the background with the model, \
    effort, permissions, instructions or skills you had before. Stop it, or pick those again, to send this.";

fn not_installed(provider: Provider) -> String {
    let name = provider.name();
    format!("{name} isn’t installed. You can set it up under {ACCOUNTS}.")
}

fn disabled_agent(name: &str) -> String {
    format!(
        "{name} is turned off. Turn it on in Settings → Accounts → Local agents, or choose another model."
    )
}

impl Thread {
    pub(super) fn check_policy(&self, catalog: &Catalog) -> Result<(), String> {
        if let Some(fork) = self.record.repository_fork()
            && (!self.supervised() || !fork.authorized(self))
        {
            return Err(
                "Keep this repository supervised and approved for local agent access.".into(),
            );
        }
        policy::current().check_mode(self.record.permissions)?;
        catalog.check_policy(self.choice())
    }

    fn bridge(&self) -> Option<runtime::Bridge> {
        let archive = self.archive.as_ref()?;
        let mut env = vec![("GLOBE_SESSION".into(), uuid::Uuid::new_v4().to_string())];
        if let Some(agent) = self.record.board_agent() {
            let role = match agent {
                crate::board::Agent::Main => "main",
                crate::board::Agent::Task(_) => "worker",
            };
            env.push(("GLOBE_BOARD".into(), role.into()));
        }
        Some(runtime::Bridge {
            command: archive.tools.clone()?,
            args: vec![
                "mcp".into(),
                "--thread".into(),
                self.record.id.clone(),
                "--data".into(),
                archive.root().to_str()?.to_owned(),
            ],
            env,
        })
    }

    pub(crate) fn permits_tools(&self, key: &str) -> bool {
        self.state() == super::State::Running && self.has_tool_session(key)
    }

    pub(crate) fn has_tool_session(&self, key: &str) -> bool {
        self.agent
            .as_ref()
            .and_then(|agent| agent.settings.bridge.as_ref())
            .is_some_and(|bridge| {
                bridge
                    .env
                    .iter()
                    .any(|(name, value)| name == "GLOBE_SESSION" && value == key)
            })
            && self
                .record
                .repository_fork()
                .is_none_or(|fork| fork.authorized(self))
    }

    /// The comparison picker also checks Git and any tools running in the window.
    pub fn can_compare(&self) -> bool {
        self.open()
            && !self.at_work()
            && self.agent.is_none()
            && self.record.opened()
            && self.record.unsent()
            && self.record.board_agent().is_none()
            && self.record.deliveries.is_empty()
            && self.record.transfers.is_empty()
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
                "Compare models with a text prompt. Remove commands, attachments and pasted files."
                    .into(),
            ));
        }
        if self.record.permissions == Permissions::Bypass
            || comparison_model(catalog, &model, effort.as_deref()).is_none()
        {
            return Err(Refusal::SettingsChanged);
        }
        policy::current()
            .check_mode(Permissions::Manual)
            .map_err(Refusal::Failed)?;
        self.forget_lost_permissions();
        self.record.workspace_choice = super::WorkspaceChoice::NewWorktree;
        self.record.worktree_base = None;
        self.record.interaction = InteractionMode::Default;
        self.record.permissions = Permissions::Manual;
        self.record.model = Some(model);
        self.record.effort = effort;
        self.record.comparison = Some(pin);
        self.begin_submission(catalog, message, None, true, None)
    }

    /// What pressing Send means. During a reply the text joins the queue.
    /// Otherwise it goes to the model, effort and permissions selected now.
    pub fn submit(
        &mut self,
        catalog: &Catalog,
        message: impl Into<Message>,
    ) -> Result<(), Refusal> {
        self.submit_from(catalog, message.into(), None, true, None)
    }

    /// [`Thread::submit`] with the change id of the remote client that asked.
    pub(crate) fn submit_as(
        &mut self,
        catalog: &Catalog,
        message: Message,
        id: Option<(String, Delivered)>,
    ) -> Result<(), Refusal> {
        self.submit_with_brief(catalog, message, id, None)
    }

    /// A new thread is created with this exact draft. The caller may wait for
    /// either the save or the first prompt receipt. Both own the same draft.
    pub(crate) fn submit_initial(
        &mut self,
        catalog: &Catalog,
        message: Message,
        id: Option<(String, Delivered)>,
        brief: Option<String>,
    ) -> Result<(), Refusal> {
        if id.is_none()
            || !self.record.opened()
            || !self.record.unsent()
            || self.record.draft_message() != message
            || self.at_work()
            || !self.queue().is_empty()
        {
            return Err(Refusal::Outdated);
        }
        self.submit_with_brief(catalog, message, id, brief)?;
        // An open, idle thread records the delivery synchronously. Its owner
        // cannot act on the save effect until this transition returns.
        if let Some(flight) = &mut self.flight {
            flight.owns_draft = true;
        }
        Ok(())
    }

    pub(crate) fn submit_with_brief(
        &mut self,
        catalog: &Catalog,
        message: Message,
        id: Option<(String, Delivered)>,
        brief: Option<String>,
    ) -> Result<(), Refusal> {
        self.submit_from(catalog, message, id, false, brief)
    }

    fn submit_from(
        &mut self,
        catalog: &Catalog,
        message: Message,
        id: Option<(String, Delivered)>,
        direct: bool,
        brief: Option<String>,
    ) -> Result<(), Refusal> {
        if self.record.board_agent().is_some() != brief.is_some() {
            return Err(Refusal::Failed(
                "Send messages through the message board.".into(),
            ));
        }
        if self.record.visibility == Visibility::Archived {
            return Err(Refusal::Archived);
        }
        if self.comparison_pin().is_some() && !direct {
            return Err(Refusal::Busy);
        }
        let goal = self.goal_command(catalog, &message)?;
        if self.can_queue() && !self.held() {
            let id = id.map(|(id, _)| (id, Delivered::Queued));
            if direct
                && self.record.session.turn_open()
                && (self.record.queue.is_empty() || !self.record.queue.paused())
                && self.choice().same_provider(self.active_choice())
                && goal.is_some_and(|cmd| cmd.interrupts(self.goal()))
            {
                return self.interrupt_for_goal(catalog, message);
            }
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
            if self.record.draft_message() != message {
                return Err(Refusal::Outdated);
            }
            if !message.comparison_text() {
                return Err(self.fail_folder(
                    "Remove commands, attachments and pasted files to retry this comparison."
                        .into(),
                ));
            }
            if self.record.permissions != Permissions::Manual
                || self.record.interaction != InteractionMode::Default
                || comparison_model(catalog, self.choice(), self.record.effort.as_deref()).is_none()
            {
                return Err(self.fail_folder(
                    "Choose a listed model, turn off Plan mode and choose Supervised permissions to retry this comparison.".into(),
                ));
            }
        }
        self.begin_submission(catalog, message, id, direct, brief)
    }

    fn begin_submission(
        &mut self,
        catalog: &Catalog,
        message: Message,
        id: Option<(String, Delivered)>,
        direct: bool,
        brief: Option<String>,
    ) -> Result<(), Refusal> {
        self.check_policy(catalog)
            .map_err(|why| self.fail_folder(why))?;
        self.wake();
        self.clear_error();
        let model = self.model(catalog);
        if let Err(error) = model.validate() {
            self.error = Some(error.clone());
            return Err(Refusal::Failed(error));
        }
        if self.comparison_pin().is_some() {
            self.keep_draft(message.clone());
        }
        if !self.can_launch(&model, catalog) {
            if self.comparison_pin().is_some() {
                self.save();
            }
            return Err(self.missing_provider(catalog));
        }
        // The model on the button must not move under a prompt that is already on its way.
        if self.record.unsent() || self.choice().id.is_none() {
            self.record.model = Some(model);
        }
        // Should it fail on its way, the thread is where the user looks for it.
        self.record.settled = false;
        self.effects.push(Effect::Taken { queued: false });
        let mut submission = Submission::new(self, catalog, message);
        submission.direct = direct;
        submission.id = id;
        submission.brief = brief;
        self.send_prompt(catalog, submission)
    }

    pub(crate) fn install_transfer(&mut self, key: String, transfer: ContextTransfer) {
        self.record.transfers.insert(key, transfer);
        self.changed();
    }

    pub(crate) fn checking_transfer(&self) -> Option<&TransferCheckout> {
        self.preparing.as_ref().filter(|step| step.has_prompt())?;
        self.delivery_checkout()
    }

    fn receiving_fork(&self) -> bool {
        self.delivery_checkout().is_some()
            || self.record.only_inherited() && self.record.repository_fork().is_some()
    }

    pub(crate) fn delivery_checkout(&self) -> Option<&TransferCheckout> {
        if let Some(Merge::Preparing { key, .. }) = self.merge.as_deref() {
            return self.record.transfers.get(key)?.checkout.as_deref();
        }
        let parent = self.record.parent()?;
        if self.record.turn_count() != parent.turn {
            return None;
        }
        self.record
            .transfers
            .values()
            .find(|t| matches!(t.state, TransferState::Fork { .. }))?
            .checkout
            .as_deref()
    }

    fn claim_merge(&mut self, catalog: &Catalog, submission: &Submission) {
        if self.record.transfers.is_empty() {
            return;
        }
        let next = self.record.turn_count();
        let model = self.model(catalog);
        let worktree = self.record.worktree().is_some();
        let allowed = self.shares_history()
            && self.supervised()
            && self.record.interaction == runtime::InteractionMode::Default
            && self.record.worktree_base().is_none()
            && !self.record.queue.sending
            && !submission.again
            && !submission
                .entry()
                .1
                .text
                .trim_start()
                .starts_with(['/', '／']);
        let Some((key, transfer)) = self
            .record
            .transfers
            .iter_mut()
            .find(|(_, transfer)| matches!(transfer.state, TransferState::Pending { .. }))
        else {
            return;
        };
        // Persist the claim before provider I/O. An interrupted delivery must
        // never attach the same private context to an unrelated later prompt.
        if let TransferState::Pending {
            text,
            next: expected,
            model: selected,
        } = std::mem::replace(&mut transfer.state, TransferState::Superseded)
            && allowed
            && worktree == transfer.checkout.is_some()
            && next == expected
            && model == selected
        {
            transfer.state = TransferState::Failed;
            self.merge = Some(Box::new(Merge::Preparing {
                key: key.clone(),
                text,
                next,
                model,
            }));
        }
    }

    // Only a rejection before the runtime took the prompt is safe to undo.
    pub(super) fn settle_merge(&mut self) {
        if self.pending.is_some() || self.preparing.as_ref().is_some_and(Preparation::has_prompt) {
            return;
        }
        if let Some(merge) = self.merge.take()
            && let Merge::Preparing {
                key,
                text,
                next,
                model,
            } = *merge
            && let Some(transfer) = self.record.transfers.get_mut(&key)
        {
            transfer.state = TransferState::Pending { text, next, model };
            self.save();
        }
    }

    pub(super) fn acknowledge_merge(&mut self, text: &str) -> bool {
        let Some(Merge::Dispatched { key, pictures }) = self.merge.as_deref() else {
            return true;
        };
        if !matches!(&self.pending, Some(Command::Prompt(sent)) if sent == text)
            || self.record.session.attached() != pictures.as_slice()
        {
            return false;
        }
        if let Some(transfer) = self.record.transfers.get_mut(key) {
            transfer.state = TransferState::Consumed;
        }
        self.merge = None;
        true
    }

    /// Sends as soon as the folder for it has been checked.
    pub(super) fn send_prompt(
        &mut self,
        catalog: &Catalog,
        mut submission: Submission,
    ) -> Result<(), Refusal> {
        if !self.record.opened() {
            self.open_transcript();
            self.preparing = Some(Preparation::Opening(Some(Box::new(submission))));
            self.changed();
            return Ok(());
        }
        if self.receiving_fork()
            && (self.workspace_choice() != super::WorkspaceChoice::Project
                || self.record.worktree().is_some()
                || self.record.queue.sending
                || submission.again
                || submission
                    .entry()
                    .1
                    .text
                    .trim_start()
                    .starts_with(['/', '／']))
        {
            let why = if self.record.repository_fork().is_some() {
                "Send an ordinary first prompt in the reviewed repository to receive the conversation history."
            } else {
                "Send an ordinary first prompt in the project folder to receive the worktree history."
            };
            return Err(self.fail_folder(why.into()));
        }
        self.claim_merge(catalog, &submission);
        if let Some((id, asked)) = submission.id.take() {
            return self.record_delivery(id, asked, Purpose::Prompt(Box::new(submission)));
        }
        // On disk before the agent has it, or a crash would make Resume send it
        // twice without a word.
        if self.comparison_pin().is_some()
            || self.merge.is_some()
            || self.record.queue.sending && self.archive.is_some()
        {
            return self.record_first(Purpose::Prompt(Box::new(submission)));
        }
        match self.in_workspace(Purpose::Prompt(Box::new(submission)))? {
            Some((cwd, Purpose::Prompt(submission))) => self.submit_in(catalog, cwd, *submission),
            _ => Ok(()),
        }
    }

    pub(super) fn submit_in(
        &mut self,
        catalog: &Catalog,
        cwd: Checked,
        submission: Submission,
    ) -> Result<(), Refusal> {
        let direct = submission.direct;
        let repeats = submission.repeats;
        let Some(Confirmed {
            message,
            model,
            mut settings,
            brief,
        }) = submission.confirm(self, catalog)
        else {
            self.pause_queue();
            self.error = Some(match catalog.turned_off(self.choice()) {
                Some(agent) => disabled_agent(agent),
                None => "The workspace, model, effort, plan mode, permissions, history sharing or setup changed during checkout. Review the message before sending."
                    .into(),
            });
            if let Some(flight) = self.flight.take() {
                self.forget(&flight);
                self.delivered = Some((flight.id, Err(Refusal::SettingsChanged)));
            }
            return Err(Refusal::SettingsChanged);
        };
        if self.receiving_fork()
            && (!self.supervised()
                || !self.shares_history()
                || self.record.interaction != runtime::InteractionMode::Default)
        {
            return Err(self.fail_folder(
                "Use supervised mode with history enabled for this transfer.".into(),
            ));
        }
        self.goal_command(catalog, &message)?;
        let suggestions = self
            .archive
            .as_ref()
            .filter(|_| {
                direct
                    && self.flight.is_none()
                    && brief.is_none()
                    && !self.record.queue.sending
                    && self.record.delegation().is_none()
                    && self.record.side_chat().is_none()
                    && !message.text.trim_start().starts_with('/')
            })
            .and_then(|archive| runtime::suggestions::Access::local(archive.root()));
        settings.prompt_suggestions = match model.provider {
            Provider::Acp => catalog.command_for(&model).is_some_and(|agent| {
                !agent.native_opencode()
                    && agent.arguments() != runtime::PI_RPC_ARGS
                    && (suggestions.is_some()
                        || self.agent.as_ref().is_some_and(|running| {
                            running.model == model && running.settings.prompt_suggestions
                        }))
            }),
            Provider::Claude => suggestions
                .as_ref()
                .is_some_and(runtime::suggestions::Access::generate),
            Provider::Codex => false,
        };
        settings.bridge = self.agent.as_ref().and_then(|a| a.settings.bridge.clone());
        if brief.is_none()
            && self.executable.is_none()
            && let Some(root) = self.archive.as_ref().map(|a| a.root())
        {
            use globe_core::credentials::{Access, Agent as Target};
            let target = match model.provider {
                Provider::Claude => Some(Target::Claude),
                Provider::Codex if model.backend.is_none() => Some(Target::Codex),
                Provider::Codex | Provider::Acp => None,
            };
            if let Some(target) = target {
                let project = crate::engine::space_id(&self.record.project);
                settings.credentials = Access::load(root, &project, target)
                    .map_err(|why| self.fail_folder(why.into()))?;
            }
        }
        settings.tools = self
            .archive
            .as_ref()
            .filter(|_| brief.is_none())
            .and_then(|archive| {
                let tools = runtime::servers::Config::read(archive.root()).ok()?;
                let project = &self.record.project;
                tools
                    .for_session(&crate::engine::space_id(project), project)
                    .map(std::sync::Arc::new)
            });
        if direct
            && self.flight.is_none()
            && !self.record.queue.sending
            && self.record.worktree().is_none()
            && self.record.repository_fork().is_none()
            && self.record.worktree_base().is_none()
            && (self.workspace_choice() == super::WorkspaceChoice::Project || !self.repository())
            && self.record.delegation().is_none()
            && settings.interaction != runtime::InteractionMode::Plan
            && !matches!(
                settings.permissions,
                runtime::Permissions::Plan | runtime::Permissions::Bypass
            )
            && (model.provider == Provider::Claude
                || model.provider == Provider::Codex
                    && matches!(
                        settings.permissions,
                        runtime::Permissions::Edits | runtime::Permissions::Auto
                    ))
            && let Some(archive) = &self.archive
        {
            settings.repositories =
                runtime::repositories::Roots::read(archive.root(), &self.record.project);
        }
        if model.provider == Provider::Codex
            && let Some(agent) = &self.agent
        {
            // Its thread keeps what it started with, so a new answer is no reason to end it.
            settings.instructions = agent.settings.instructions;
        }
        let budgeted = if let Some(Merge::Preparing {
            text,
            next,
            model: selected,
            ..
        }) = self.merge.as_deref()
        {
            if self.record.turn_count() != *next
                || &model != selected
                || !self.supervised()
                || !self.shares_history()
                || self.record.worktree() != self.delivery_checkout().map(|checkout| &checkout.tree)
                || self.delivery_checkout().is_some_and(|checkout| {
                    self.kept.as_ref().and_then(|kept| kept.as_ref().ok())
                        != Some(&checkout.checkpoint)
                })
            {
                return Err(Refusal::SettingsChanged);
            }
            Some(Message {
                text: format!("{text}\n\n{}", message.text),
                pictures: message.pictures.clone(),
            })
        } else {
            None
        };
        let transfer = self
            .transfer(&model, budgeted.as_ref().unwrap_or(&message), repeats)
            .map_err(|why| self.fail_folder(why))?;
        if self.record.only_inherited()
            && self.record.repository_fork().is_some()
            && transfer.history.is_none()
        {
            return Err(self.fail_folder(
                "Send a shorter first prompt with room for the reviewed history.".into(),
            ));
        }
        if transfer.restart
            || self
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
        let mut history = None;
        if self.agent.is_none() {
            settings.bridge = self.bridge();
            if brief.is_some() && settings.bridge.is_none() {
                return Err(self.fail_folder("The message board tools are unavailable.".into()));
            }
            let acp = catalog.command_for(&model);
            let program = match model.provider {
                Provider::Acp => acp.map(|agent| agent.executable().to_owned()),
                provider => self.executable.clone().or_else(|| provider.program()),
            };
            let Some(program) = program else {
                self.pause_queue();
                return Err(self.missing_provider(catalog));
            };
            let resume = self.record.resume(&model).filter(|_| !transfer.restart);
            history = transfer.history;
            let started = match &self.archive {
                Some(archive) => archive.note_agent().map_err(|why| self.fail_folder(why))?,
                None => Box::new(|_| Ok(())),
            };
            // Keep the ephemeral route out of the settings used for comparison and mirrors.
            let mut launch = settings.clone();
            let gateway = self.archive.as_ref().and_then(|archive| {
                launch.tools.as_ref()?;
                crate::mcp_gateway::bind(
                    archive.root(),
                    &crate::engine::space_id(&self.record.project),
                    model.provider == Provider::Acp,
                    &mut launch,
                )
            });
            let (runtime, updates) = match model.provider {
                Provider::Acp => {
                    let Some(agent) = acp else {
                        return Err(self.missing_provider(catalog));
                    };
                    let profile = self.archive.as_ref().map(|archive| archive.root());
                    launch.config_home = agent
                        .config_home(profile)
                        .map_err(|why| self.fail_folder(why))?;
                    runtime::start_acp(
                        program,
                        agent.arguments().to_owned(),
                        cwd,
                        &self.record.session,
                        resume.map(|resume| resume.session),
                        launch,
                        started,
                    )
                }
                Provider::Claude => runtime::start_claude(
                    program,
                    cwd,
                    &self.record.session,
                    resume,
                    launch,
                    started,
                ),
                Provider::Codex => runtime::start_codex(
                    program,
                    cwd,
                    &self.record.session,
                    resume.map(|resume| resume.session),
                    model.backend.clone(),
                    launch,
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
                gateway,
                mirrored_commands: None,
                last_brief: None,
                allowed: Vec::new(),
                forget: false,
                updates,
            });
        }
        // Send a fresh brief after a restart or team/memory change. The
        // provider already has it on other turns in the same process.
        let preamble = brief
            .filter(|brief| self.agent.as_ref().and_then(|a| a.last_brief.as_ref()) != Some(brief));
        let mut dispatched = None;
        if let Some(Merge::Preparing { key, text, .. }) = self.merge.as_deref() {
            let context = history.map_or_else(String::new, |prior| format!("{prior}\n\n"));
            history = Some(runtime::Preamble::Brief(format!("{context}{text}")));
            dispatched = Some(Box::new(Merge::Dispatched {
                key: key.clone(),
                pictures: message.pictures.clone(),
            }));
        }
        if let Some(schema) = self.requested_output_schema()
            && !message.text.trim_start().starts_with('/')
        {
            let context = history.map_or_else(String::new, |prior| format!("{prior}\n\n"));
            history = Some(runtime::Preamble::Brief(format!(
                "{context}The caller requested a structured result for the initial task. \
                 When the work is done, call `t3_submit_output` with `json` set to JSON text \
                 matching the following JSON Schema. If rejected, correct the result and retry.\n{schema}"
            )));
        }
        self.send(Order {
            command: Command::Prompt(message.text),
            suggestions,
            preamble: preamble.clone().map(runtime::Preamble::Brief).or(history),
            pictures: message.pictures,
            folder: self.pictures_folder().unwrap_or_default(),
        })?;
        self.merge = dispatched;
        if preamble.is_some()
            && let Some(agent) = &mut self.agent
        {
            agent.last_brief = preamble;
        }
        if let Some(flight) = &mut self.flight {
            flight.handed = true;
        }
        Ok(())
    }

    /// A grant for one structured result can span turns with the same
    /// provider. Moving its schema to another provider needs history consent.
    pub(crate) fn shares_output(&self, request: &LaunchOutput, turn: Option<usize>) -> bool {
        self.shares_history()
            || (request.outside_grant.is_some()
                && self.record.board_agent().is_none()
                && turn.is_none_or(|index| {
                    self.record.sources.get(&index).is_some_and(|source| {
                        source.external_author.is_none()
                            && source.model.same_provider(self.active_choice())
                    })
                }))
    }

    fn requested_output_schema(&self) -> Option<&serde_json::Value> {
        let request = self.record.launch_output.as_deref()?;
        let launch = self.record.deliveries.first()?;
        if request.submitted.is_some()
            || !self.supervised()
            || !self.shares_output(request, launch.turn)
        {
            return None;
        }
        let owed = match launch.turn {
            None => self
                .flight
                .as_ref()
                .is_some_and(|flight| flight.id == launch.id),
            Some(index) => matches!(
                self.record.session.turns().get(index)?.state,
                super::TurnState::Finished(super::Outcome::Completed)
            ),
        };
        owed.then_some(&request.schema)
    }

    /// Whether there is a CLI to start for this provider.
    pub(crate) fn can_launch(&self, model: &crate::models::Model, catalog: &Catalog) -> bool {
        if catalog.check_policy(model).is_err() {
            return false;
        }
        match model.provider {
            Provider::Acp => catalog.command_for(model).is_some(),
            provider => self.cli_installed(provider),
        }
    }

    fn cli_installed(&self, provider: Provider) -> bool {
        self.executable.is_some() || provider.program().is_some() || login_shell::asking()
    }

    /// Takes back that a CLI isn't installed, once it is. Returns whether it did.
    pub(crate) fn look_for_provider(&mut self) -> bool {
        let arrived = |provider: &Provider| {
            self.error.as_ref() == Some(&not_installed(*provider)) && self.cli_installed(*provider)
        };
        let arrived = [Provider::Claude, Provider::Codex].iter().any(arrived);
        if arrived {
            self.error = None;
            self.changed();
        }
        arrived
    }

    fn missing_provider(&mut self, catalog: &Catalog) -> Refusal {
        let error = catalog
            .turned_off(self.choice())
            .map(disabled_agent)
            .unwrap_or_else(|| not_installed(self.choice().provider));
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
                    self.delegating = false;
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

    /// A run-scoped interrupt leaves watches and queued follow-ups alone.
    pub(crate) fn interrupt_turn(&mut self, turn: usize) -> Result<(), Refusal> {
        if !self.record.session.turn_open()
            || self.record.session.turns().len().checked_sub(1) != Some(turn)
        {
            return Err(Refusal::Idle);
        }
        if self.stopping {
            return Ok(());
        }
        let supervising = self.delegating;
        self.send(Command::Interrupt)?;
        self.delegating = supervising;
        Ok(())
    }

    /// Stops the running reply and holds the queue. With no reply, stops what
    /// runs in the background. A prompt that still waits for its folder is
    /// dropped, and its text stays where it was. So does a checkout that isn't
    /// finished.
    pub fn stop(&mut self) -> Result<(), Refusal> {
        self.pause_queue();
        self.taken_time = None;
        let mut cancelled = self.stop_watches();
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
        } else if self.delegating {
            self.delegating = false;
            self.changed();
            Ok(())
        } else if cancelled {
            Ok(())
        } else if self.stopping {
            Err(Refusal::Stopping)
        } else {
            Err(Refusal::Idle)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        archive::Worker,
        history::{Record, WorkspaceChoice},
    };
    use globe_core::{runtime::Update, session::Event};

    fn merging(root: &std::path::Path) -> (Worker, Thread, Catalog) {
        let worker = Worker::start(root.join("profile"));
        let catalog = Catalog::loading();
        let project = root.join("project");
        std::fs::create_dir(&project).unwrap();
        let mut record = Record::new_in_workspace(project, WorkspaceChoice::Project);
        record.history_off = false;
        record
            .session
            .import_exchange("First".into(), "Done".into());
        let mut thread = Thread::new(record, Some(worker.archive.clone()), Model::default());
        let program = root.join("replay");
        globe_testing::script(&program, "#!/bin/sh\nexec /bin/cat >/dev/null\n");
        thread.use_program(program);
        thread.install_transfer(
            "merge".into(),
            ContextTransfer {
                source: "fork".into(),
                source_run: "orbit:fork:run:1".into(),
                turn: 1,
                sequence: thread.record().session.event_count(),
                checkout: None,
                state: TransferState::Pending {
                    text: "Private excerpt".into(),
                    next: 1,
                    model: thread.model(&catalog),
                },
            },
        );
        (worker, thread, catalog)
    }

    fn record_prompt(thread: &mut Thread, catalog: &Catalog) {
        let saved = thread
            .take_effects()
            .into_iter()
            .find_map(|effect| match effect {
                Effect::Record(reply) => Some(reply.recv_blocking().unwrap()),
                _ => None,
            })
            .expect("the claim must be saved before dispatch");
        thread.recorded(catalog, saved);
    }

    fn saved_state(thread: &Thread) -> TransferState {
        let records = thread
            .archive()
            .unwrap()
            .load(thread.record().project.clone(), None)
            .recv_blocking()
            .unwrap()
            .unwrap()
            .records;
        assert_eq!(records.len(), 1);
        records[0].transfers["merge"].state.clone()
    }

    #[test]
    fn only_the_creator_receipt_consumes_a_clients_initial_draft() {
        use globe_core::session::Picture;
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(dir.path().join("profile"));
        let catalog = Catalog::loading();
        let photo = Picture {
            file: "initial.png".into(),
            width: 1,
            height: 1,
            document: None,
        };
        let message = Message {
            text: "Review".into(),
            pictures: vec![photo.clone()],
        };
        for (initial, receipt) in [
            (true, Delivered::Thread),
            (true, Delivered::Prompt),
            (false, Delivered::Prompt),
        ] {
            let mut record =
                Record::new_in_workspace(dir.path().to_owned(), WorkspaceChoice::Project);
            record.set_draft(message.clone());
            let mut thread = Thread::new(record, Some(worker.archive.clone()), Model::default());
            thread.executable = Some(dir.path().join("unused"));
            let id = Some(("first".into(), receipt));
            if initial {
                thread
                    .submit_initial(&catalog, message.clone(), id, None)
                    .unwrap();
            } else {
                thread.submit_as(&catalog, message.clone(), id).unwrap();
            }
            let newer: Message = "New text".into();
            thread.keep_draft(message.clone().then(newer.clone()));
            thread.receive(
                &catalog,
                [
                    Update::Event(Event::Attached {
                        pictures: vec![photo.clone()],
                    }),
                    Update::Event(Event::Sent(Command::Prompt("Review".into()))),
                ],
            );
            let expected = if initial {
                newer
            } else {
                message.clone().then(newer)
            };
            assert_eq!(thread.record().draft_message(), expected);
            assert_eq!(
                thread.record().session.turns()[0].pictures,
                std::slice::from_ref(&photo)
            );
        }
    }

    #[test]
    fn merge_back_waits_for_the_matching_prompt_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let (_worker, mut thread, catalog) = merging(dir.path());
        thread.submit(&catalog, "Follow up").unwrap();
        record_prompt(&mut thread, &catalog);
        let prompt = Command::Prompt("Follow up".into());
        assert_eq!(thread.pending(), Some(&prompt));
        assert_eq!(saved_state(&thread), TransferState::Failed);
        let updates = thread
            .take_effects()
            .into_iter()
            .find_map(|effect| match effect {
                Effect::Agent(_, updates) => Some(updates),
                _ => None,
            })
            .unwrap();
        let started = updates.recv_blocking().unwrap();
        assert!(matches!(started, Update::Event(Event::ProcessStarted)));
        thread.receive(&catalog, [started]);
        thread.receive(
            &catalog,
            [Update::Event(Event::Sent(Command::Prompt(
                "Different".into(),
            )))],
        );
        assert_eq!(thread.pending(), Some(&prompt));
        assert_eq!(saved_state(&thread), TransferState::Failed);
        let sent = updates.recv_blocking().unwrap();
        assert!(matches!(&sent, Update::Event(Event::Sent(command)) if command == &prompt));
        thread.receive(&catalog, [sent]);
        assert_eq!(saved_state(&thread), TransferState::Consumed);
        assert_eq!(thread.record().turn_count(), 2);
    }

    #[test]
    fn merge_back_restores_the_original_context_on_rejection_before_dispatch() {
        let dir = tempfile::tempdir().unwrap();
        let (_worker, mut thread, catalog) = merging(dir.path());
        let original = thread.record().transfers["merge"].state.clone();
        thread
            .submit_as(
                &catalog,
                "Follow up".into(),
                Some(("send".into(), Delivered::Prompt)),
            )
            .unwrap();
        thread.set_model(
            &catalog,
            Model {
                id: Some("another-model".into()),
                ..Model::default()
            },
        );
        record_prompt(&mut thread, &catalog);
        assert!(matches!(
            thread.settle_delivery(),
            Some((_, Err(Refusal::SettingsChanged)))
        ));
        assert!(thread.pending().is_none());
        assert_eq!(saved_state(&thread), original);
    }

    #[test]
    fn merge_back_shutdown_while_recording_releases_the_unsent_claim() {
        let dir = tempfile::tempdir().unwrap();
        let (_worker, mut thread, catalog) = merging(dir.path());
        let original = thread.record().transfers["merge"].state.clone();
        thread.submit(&catalog, "Follow up").unwrap();
        assert_eq!(saved_state(&thread), TransferState::Failed);
        thread.shutdown();
        assert_eq!(saved_state(&thread), original);
    }

    #[test]
    fn merge_back_never_retries_an_unconfirmed_dispatch_even_for_identical_text() {
        let dir = tempfile::tempdir().unwrap();
        let (_worker, mut thread, catalog) = merging(dir.path());
        thread
            .submit_as(
                &catalog,
                "Follow up".into(),
                Some(("send".into(), Delivered::Prompt)),
            )
            .unwrap();
        record_prompt(&mut thread, &catalog);
        thread.receive(
            &catalog,
            [
                Update::Error("Agent stopped".into()),
                Update::Event(Event::ProcessExited { code: None }),
            ],
        );
        assert!(matches!(
            thread.settle_delivery(),
            Some((_, Err(Refusal::Unknown)))
        ));
        assert_eq!(saved_state(&thread), TransferState::Failed);
        thread.submit(&catalog, "Follow up").unwrap();
        thread.receive(
            &catalog,
            [Update::Event(Event::Sent(Command::Prompt(
                "Follow up".into(),
            )))],
        );
        assert_eq!(saved_state(&thread), TransferState::Failed);
        assert_eq!(thread.record().turn_count(), 2);
    }
}
