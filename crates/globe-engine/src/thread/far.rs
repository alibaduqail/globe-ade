//! A copy of a thread on another computer. It has no agent, no archive and no
//! folder. [`Thread::perform_far`] is the one place that says what becomes of
//! each action on it, and it runs none here. `docs/other-computers.md` has the
//! same table.

#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::{
    Acted, Action, Done, Message, Refusal, Reply, State, Thread, checkout::Preparation,
    requests::denial, with_pictures,
};
use crate::{
    accounts::Provider,
    history::Record,
    models::{Catalog, Model},
};
use globe_client::new_id;
use globe_core::{
    runtime::Permissions,
    session::{Ask, Choice, Command, Decision, Question, Request, RequestId, ToolCallId},
};
use globe_protocol::{
    self as protocol, MessageId, Op, SpaceId, ThreadId, TurnId, limits::TITLE_CHARS,
};
use serde_json::Value;

/// What a copy knows besides its record.
pub(crate) struct Far {
    /// Its name on the computer. A new thread has one once its first prompt is
    /// there.
    pub there: Option<ThreadId>,
    pub state: State,
    pub branch: Option<String>,
    pub attention: bool,
    pub decline_carries_reply: bool,
    /// The turn that runs, as the computer names it.
    pub turn: Option<TurnId>,
    /// The turn whose session can't be resumed.
    lost: Option<TurnId>,
    /// There are turns before the first one of the copy.
    pub earlier: bool,
    /// The copy is what the computer shows now.
    pub current: bool,
    /// How many hold a [`Look`](crate::engine::Look) at it.
    pub looks: usize,
    /// What the computer last said is wrong. The thread's own error may be
    /// newer, or cleared.
    error: Option<String>,
    /// What the running reply may do there, when it is not what the next prompt
    /// runs with.
    pub running_permissions: Option<Permissions>,
    /// The agent there holds something that was allowed for its session.
    pub allowed_for_session: bool,
    /// The settings the computer last showed. They go back with a prompt, which
    /// it refuses once they have changed.
    seen: Option<protocol::Settings>,
    /// The user chose another one here since.
    model_picked: bool,
    effort_picked: bool,
    /// The prompt whose result is awaited.
    sending: Option<MessageId>,
    /// One that nobody can tell about. The same words again are the same
    /// prompt, so that it can't run twice.
    unsure: Option<(MessageId, String)>,
}

/// What an action needs to know about the computer.
pub(crate) struct Line<'a> {
    pub connected: bool,
    /// It can organize its threads for others.
    pub organize: bool,
    /// The computer's name for the thread's space, while it has one.
    pub space: Option<SpaceId>,
    pub name: &'a str,
}

/// What the computer is asked for.
pub(crate) enum Asks {
    Prompt(String),
    Stop,
    Answer {
        request: RequestId,
        /// What the window calls the decline. See [`denial`].
        declined: Option<String>,
    },
    Read,
    /// A mark, a title, or the queue. The computer shows what it did.
    Organize,
    /// A queued prompt with this text, to be edited here.
    Take(String),
}

/// What the owner of a copy does after an action.
pub(crate) enum Wish {
    Send {
        id: MessageId,
        op: Box<Op>,
        asks: Asks,
        /// The user sent something else in place of this one.
        instead_of: Option<MessageId>,
    },
    /// Write down the unsent text.
    Keep,
}

impl Far {
    pub fn new(there: Option<ThreadId>) -> Box<Self> {
        Box::new(Self {
            there,
            state: State::New,
            branch: None,
            attention: false,
            decline_carries_reply: true,
            turn: None,
            lost: None,
            earlier: false,
            current: false,
            looks: 0,
            error: None,
            running_permissions: None,
            allowed_for_session: false,
            seen: None,
            model_picked: false,
            effort_picked: false,
            sending: None,
            unsure: None,
        })
    }

    pub fn active(&self) -> bool {
        matches!(
            self.state,
            State::Preparing(_) | State::Running | State::Waiting | State::Stopping
        )
    }
}

impl Action {
    /// Whether only the computer that has a thread can do this. `there` says
    /// whether it has the thread already, and `organize` whether it lets others
    /// organize it.
    pub(crate) fn elsewhere(&self, there: bool, organize: bool) -> bool {
        match self {
            Self::TogglePin
            | Self::Rename(_)
            | Self::ToggleSettled
            | Self::ResumeQueue
            | Self::HoldQueued(_)
            | Self::RemoveQueued(_)
            | Self::StartFresh(_) => !(there && organize),
            Self::ChangePermissionsAtTheComputer(permissions) => there || permissions.only_claude(),
            Self::NoteOutside(_)
            | Self::NotePull(_)
            | Self::CountOutside
            | Self::GoOnAt { .. }
            | Self::Stay
            | Self::UseSelection
            | Self::StartOn(_)
            | Self::RewriteQueued { .. }
            | Self::AllowForSessionAtTheComputer { .. }
            | Self::AskAgain
            | Self::SetInstructions(_)
            | Self::OpenFolder
            | Self::CreateWorktree { .. }
            | Self::RecreateFolder => true,
            _ => false,
        }
    }
}

impl Thread {
    pub(crate) fn far(&self) -> Option<&Far> {
        self.far.as_deref()
    }

    pub(crate) fn far_mut(&mut self) -> Option<&mut Far> {
        self.far.as_deref_mut()
    }

    pub(crate) fn make_far(&mut self, there: Option<ThreadId>) {
        self.far = Some(Far::new(there));
    }

    /// Whether another computer has this thread.
    pub(crate) fn exists_elsewhere(&self) -> bool {
        self.far.as_ref().is_some_and(|far| far.there.is_some())
    }

    /// Whether what this thread shows is up to date. A thread of this computer
    /// always is. A copy is while the computer can be reached and somebody
    /// looks at it.
    pub fn current(&self) -> bool {
        match &self.far {
            Some(far) => far.there.is_none() || far.current,
            None => true,
        }
    }

    /// Whether the thread has turns that are not here yet. See
    /// [`ThreadHandle::load_earlier`](crate::engine::ThreadHandle::load_earlier).
    pub fn earlier(&self) -> bool {
        self.far.as_ref().is_some_and(|far| far.earlier)
    }

    pub(super) fn far_state(&self, far: &Far) -> State {
        match far.state {
            state if far.active() => state,
            _ if self.error.is_some() => State::Error,
            State::New if far.there.is_none() && self.record.drafted() => State::Draft,
            state => state,
        }
    }

    /// Takes every action on a copy. What it answers is true at once: a prompt,
    /// a stop or an answer is on its way, and its result comes as news.
    ///
    /// No arm may start an agent, save the thread or touch a folder.
    pub(crate) fn perform_far(
        &mut self,
        catalog: &Catalog,
        action: Action,
        line: &Line,
        wishes: &mut Vec<Wish>,
    ) -> Acted {
        let did = |yes| Ok(if yes { Done::Yes } else { Done::No });
        match action {
            Action::Submit(message) => {
                return self.send_far(catalog, message, false, line, wishes);
            }
            Action::Enqueue(message) => {
                return self.send_far(catalog, message, true, line, wishes);
            }
            Action::Stop => return self.stop_far(line, wishes),
            Action::Answer { request, reply } => {
                return self.answer_far(request, reply, line, wishes);
            }
            Action::MarkRead => return did(self.read_far(line, wishes)),
            Action::SetModel(model) => {
                model.validate().map_err(Refusal::Failed)?;
                self.record.model = Some(model);
                self.picked_far(|far| far.model_picked = true, wishes);
            }
            Action::SetEffort(level) => {
                self.record.effort = Some(level);
                self.picked_far(|far| far.effort_picked = true, wishes);
            }
            Action::ChangePermissionsAtTheComputer(permissions) => {
                if self.exists_elsewhere() || permissions.only_claude() {
                    return Err(Refusal::Elsewhere);
                }
                if self.busy() {
                    return Err(Refusal::Busy);
                }
                if self.record.permissions != permissions {
                    self.record.permissions = permissions;
                    self.picked_far(|_| (), wishes);
                }
            }
            Action::KeepDraft(message) => return did(self.keep_draft(message)),
            Action::Save | Action::SaveIfDirty => {
                if std::mem::take(&mut self.dirty) {
                    wishes.push(Wish::Keep);
                }
            }
            Action::SetDefault(model) => return did(self.set_default(model)),
            Action::Hold(held) => self.set_held(held),
            Action::ClearError => self.clear_error(),
            Action::Report(error) => self.report(error),
            Action::FailFolder(why) => return Err(self.fail_far(why)),
            // There is no folder here, no record, no file of a picture. The
            // computer settles its own threads, and only its user says whether
            // agents get a project's instructions.
            Action::LookForRepository
            | Action::OpenTranscript
            | Action::Remember
            | Action::Discard(_)
            | Action::HoldQueued(None)
            | Action::SettleIfIdle { .. } => return Ok(Done::No),
            Action::TogglePin
            | Action::Rename(_)
            | Action::ToggleSettled
            | Action::ResumeQueue
            | Action::HoldQueued(Some(_))
            | Action::RemoveQueued(_)
            | Action::StartFresh(_) => return self.organize_far(action, line, wishes),
            Action::NoteOutside(_)
            | Action::NotePull(_)
            | Action::CountOutside
            | Action::GoOnAt { .. }
            | Action::Stay
            | Action::UseSelection
            | Action::StartOn(_)
            | Action::RewriteQueued { .. }
            | Action::SetInstructions(_)
            | Action::AllowForSessionAtTheComputer { .. }
            | Action::AskAgain
            | Action::OpenFolder
            | Action::CreateWorktree { .. }
            | Action::RecreateFolder => return Err(Refusal::Elsewhere),
        }
        Ok(Done::Yes)
    }

    /// Asks the computer for what [`Thread::perform`] would do there, with the
    /// same refusals. The copy changes once the computer says that it did.
    fn organize_far(&mut self, action: Action, line: &Line, wishes: &mut Vec<Wish>) -> Acted {
        let there = self.far().and_then(|far| far.there.clone());
        let Some(thread) = there.filter(|_| line.organize) else {
            return Err(Refusal::Elsewhere);
        };
        let entry = |name: &str| {
            name.to_owned()
                .try_into()
                .map_err(|_| Refusal::NothingQueued)
        };
        let mut asks = Asks::Organize;
        let op = match action {
            Action::ResumeQueue => {
                let next = self.queue().names().next();
                let entry = entry(next.ok_or(Refusal::NothingQueued)?)?;
                Op::ResumeQueue { entry, thread }
            }
            // One that is gone there meanwhile is gone.
            Action::RemoveQueued(number) | Action::HoldQueued(Some(number)) => {
                let Some(waiting) = self.queue().waiting(number) else {
                    return Ok(Done::No);
                };
                // No message is rewritten there. It comes back to this composer.
                if matches!(action, Action::HoldQueued(_)) {
                    asks = Asks::Take(waiting.entry().1.text.clone());
                }
                let entry = entry(&waiting.name)?;
                Op::RemoveQueued { entry, thread }
            }
            Action::Rename(title) => {
                // A name is one line.
                let title = title.replace(char::is_control, " ");
                let title: String = title.trim().chars().take(TITLE_CHARS).collect();
                if title.is_empty() {
                    return Err(Refusal::Empty);
                }
                Op::Rename { thread, title }
            }
            Action::TogglePin if self.settled() => return Err(Refusal::Settled),
            Action::TogglePin => Op::SetPinned {
                thread,
                pinned: !self.record.pinned,
            },
            Action::ToggleSettled | Action::StartFresh(_) if self.busy() => {
                return Err(Refusal::Busy);
            }
            Action::ToggleSettled => Op::SetSettled {
                thread,
                settled: !self.settled(),
            },
            Action::StartFresh(_) => Op::StartFresh {
                thread,
                turn: self
                    .far()
                    .and_then(|far| far.lost.clone())
                    .ok_or(Refusal::Outdated)?,
            },
            _ => return Err(Refusal::Elsewhere),
        };
        if !line.connected {
            return Err(self.fail_far(format!(
                "{} can’t be reached. Nothing was changed.",
                line.name
            )));
        }
        wishes.push(Wish::Send {
            id: new_id(),
            op: Box::new(op),
            asks,
            instead_of: None,
        });
        Ok(Done::Yes)
    }

    fn fail_far(&mut self, why: String) -> Refusal {
        self.error = Some(why.clone());
        self.changed();
        Refusal::Failed(why)
    }

    /// The user chose something for the next prompt.
    fn picked_far(&mut self, picked: impl FnOnce(&mut Far), wishes: &mut Vec<Wish>) {
        if let Some(far) = &mut self.far {
            picked(far);
        }
        self.error = None;
        self.changed();
        // It belongs to the unsent text of a new thread.
        if self.record.drafted() && !self.exists_elsewhere() {
            wishes.push(Wish::Keep);
        }
    }

    fn unreachable(&mut self, line: &Line) -> Refusal {
        self.fail_far(format!("{} can’t be reached. Nothing was sent.", line.name))
    }

    fn send_far(
        &mut self,
        catalog: &Catalog,
        message: Message,
        queue: bool,
        line: &Line,
        wishes: &mut Vec<Wish>,
    ) -> Acted {
        let refusal = if self.held() {
            Some(Refusal::Held)
        } else if message.is_blank() {
            Some(Refusal::Empty)
        } else if self.far().is_some_and(|far| far.sending.is_some()) {
            Some(Refusal::Sending)
        } else if queue {
            self.queue_refusal()
        } else {
            self.busy().then_some(Refusal::Busy)
        };
        if let Some(refusal) = refusal {
            return Err(refusal);
        }
        if !line.connected {
            return Err(self.unreachable(line));
        }
        // Its files are here, and the protocol has no way to send them.
        if !message.pictures.is_empty() {
            let why = "Pictures can’t go to another computer yet. Take them out to send this.";
            return Err(self.fail_far(why.into()));
        }
        let text = message.text;
        let op = match self.prompt_op(catalog, text.clone(), line) {
            Ok(op) => op,
            Err(why) => return Err(self.fail_far(why)),
        };
        let Some(far) = &mut self.far else {
            return Err(Refusal::Elsewhere);
        };
        let (id, instead_of) = match far.unsure.take() {
            Some((id, same)) if same == text => (id, None),
            other => (new_id(), other.map(|(id, _)| id)),
        };
        far.sending = Some(id.clone());
        if !queue {
            self.preparing = Some(Preparation::Recording(None));
        }
        self.error = None;
        self.changed();
        wishes.push(Wish::Send {
            id,
            op: Box::new(op),
            asks: Asks::Prompt(text),
            instead_of,
        });
        Ok(Done::Yes)
    }

    /// The prompt with what it runs with, or why there can't be one yet.
    fn prompt_op(&self, catalog: &Catalog, text: String, line: &Line) -> Result<Op, String> {
        let Some(far) = &self.far else {
            return Err("This thread is on this computer.".into());
        };
        let model =
            || word_model(&self.model(catalog)).ok_or("Choose another model. Nothing was sent.");
        let effort = || self.level(catalog).and_then(|e| e.try_into().ok());
        match (&far.there, &far.seen) {
            (Some(thread), Some(seen)) if far.current => {
                let mut settings = seen.clone();
                if far.model_picked {
                    settings.model = model()?;
                }
                if far.model_picked || far.effort_picked {
                    settings.effort = effort();
                }
                Ok(Op::SendPrompt {
                    thread: thread.clone(),
                    text,
                    settings,
                    seen: seen.clone(),
                })
            }
            (Some(_), _) => Err(format!(
                "Globe hasn’t read this thread from {} yet. Nothing was sent.",
                line.name
            )),
            (None, _) => Ok(Op::StartThread {
                space: line.space.clone().ok_or_else(|| {
                    format!("{} no longer has this space. Nothing was sent.", line.name)
                })?,
                text,
                settings: protocol::Settings {
                    model: model()?,
                    effort: effort(),
                    permissions: match self.record.permissions {
                        Permissions::Manual => protocol::Permissions::Manual,
                        Permissions::Plan => {
                            return Err("Plan first is only available at the computer.".into());
                        }
                        Permissions::Edits => {
                            return Err("Allow edits is only available at the computer.".into());
                        }
                        Permissions::Auto => protocol::Permissions::Auto,
                        Permissions::Bypass => protocol::Permissions::Bypass,
                    },
                },
            }),
        }
    }

    fn stop_far(&mut self, line: &Line, wishes: &mut Vec<Wish>) -> Acted {
        if self.stopping {
            return Err(Refusal::Stopping);
        }
        let running = self.far().map(|far| (far.there.clone(), far.turn.clone()));
        let Some((Some(thread), Some(turn))) = running else {
            return Err(Refusal::Idle);
        };
        if !line.connected {
            return Err(self.unreachable(line));
        }
        self.stopping = true;
        self.changed();
        wishes.push(Wish::Send {
            id: new_id(),
            op: Box::new(Op::Stop { thread, turn }),
            asks: Asks::Stop,
            instead_of: None,
        });
        Ok(Done::Yes)
    }

    fn answer_far(
        &mut self,
        id: RequestId,
        reply: Reply,
        line: &Line,
        wishes: &mut Vec<Wish>,
    ) -> Acted {
        if self.stopping {
            return Err(Refusal::Stopping);
        }
        if self.pending.is_some() {
            return Err(Refusal::Answering);
        }
        // Only the first one is on screen.
        let open = self.record.session.requests().first();
        let Some(open) = open.filter(|open| open.id == id) else {
            return Err(Refusal::NotOpen);
        };
        let (answer, decision) = match reply {
            Reply::Deny { reason } => {
                let reason = reason.filter(|reason| !reason.trim().is_empty());
                let message = denial(
                    reason.as_deref().unwrap_or_default(),
                    open.ask.plan().is_some(),
                );
                let answer = protocol::Answer::Deny { message: reason };
                (answer, Decision::Deny { message })
            }
            Reply::Allow { choices } => {
                let answer = match &open.ask {
                    Ask::Permission { .. } => protocol::Answer::Allow,
                    Ask::Question { questions, .. } => {
                        if questions.is_empty()
                            || choices.len() != questions.len()
                            || choices.iter().any(Vec::is_empty)
                        {
                            return Err(Refusal::Unanswered);
                        }
                        protocol::Answer::Choices { choices }
                    }
                };
                // The computer has the input. Nothing here runs it.
                (answer, Decision::Allow { input: Value::Null })
            }
        };
        let request = id.as_str().to_owned().try_into().ok();
        let there = self.far().and_then(|far| far.there.clone());
        let (Some(request), Some(thread)) = (request, there) else {
            return Err(Refusal::NotOpen);
        };
        if !line.connected {
            return Err(self.unreachable(line));
        }
        let declined = match &decision {
            Decision::Deny { message } => Some(message.clone()),
            Decision::Allow { .. } | Decision::AllowForSession { .. } => None,
        };
        self.pending = Some(Command::Answer {
            request: id.clone(),
            decision,
        });
        self.changed();
        wishes.push(Wish::Send {
            id: new_id(),
            op: Box::new(Op::Answer {
                thread,
                request,
                answer,
            }),
            asks: Asks::Answer {
                request: id,
                declined,
            },
            instead_of: None,
        });
        Ok(Done::Yes)
    }

    /// Without a connection it stays unread, or it would come back so.
    fn read_far(&mut self, line: &Line, wishes: &mut Vec<Wish>) -> bool {
        let there = self.far().and_then(|far| far.there.clone());
        let Some(thread) = there.filter(|_| self.record.unread && line.connected) else {
            return false;
        };
        self.record.unread = false;
        wishes.push(Wish::Send {
            id: new_id(),
            op: Box::new(Op::MarkRead { thread }),
            asks: Asks::Read,
            instead_of: None,
        });
        true
    }

    // What the computer says.

    /// Takes what the thread list says.
    pub(crate) fn listed_far(&mut self, listed: &protocol::Thread) {
        let Some(far) = &mut self.far else {
            return;
        };
        far.there = Some(listed.id.clone());
        far.state = state(&listed.state);
        far.branch.clone_from(&listed.branch);
        far.attention = listed.needs_attention;
        self.record.title.clone_from(&listed.title);
        self.record.pinned = listed.pinned;
        self.record.settled = listed.settled || listed.archived;
        self.record.updated_ms = listed.active_ms;
        self.record.unread = listed.unread;
        self.calm_far();
        self.changed();
    }

    /// Takes what a watch says about everything but the turns.
    pub(crate) fn status_far(&mut self, catalog: &Catalog, status: protocol::Status, early: bool) {
        let Some(far) = &mut self.far else {
            return;
        };
        far.current |= !early;
        far.state = state(&status.state);
        far.attention = far.state == State::Waiting;
        if let Some(open) = status.requests.first() {
            far.decline_carries_reply = open.deny_text == protocol::DenyText::Sent;
        }
        // An error of this side stays until the computer has a new one.
        if far.error != status.error {
            if status.error.is_some() || self.error == far.error {
                self.error.clone_from(&status.error);
            }
            far.error = status.error;
        }
        if !far.model_picked
            && let Some(model) = model(&status.settings.model)
        {
            self.record.model = Some(model);
        }
        if !far.model_picked && !far.effort_picked {
            let effort = status.settings.effort.as_ref();
            self.record.effort = effort.map(|e| e.as_str().to_owned());
        }
        self.record.permissions = permissions(status.settings.permissions);
        far.running_permissions = status.running_permissions.map(permissions);
        far.allowed_for_session = status.allowed_for_session;
        far.seen = Some(status.settings);
        self.lost = status.lost_session.is_some();
        far.lost = status.lost_session;
        self.record.unread = status.unread;
        let prompts = status.queue.prompts.into_iter();
        let prompts = prompts
            .map(|next| {
                let name = next.entry.map(|entry| entry.as_str().to_owned());
                let text = with_pictures(Some(next.text), next.pictures);
                (name, text.unwrap_or_default().into())
            })
            .collect();
        self.show_queue(catalog, status.queue.paused, prompts);
        let requests = status.requests.into_iter().map(request).collect();
        self.mirror_requests(requests);
        if let Some(Command::Answer { request, .. }) = &self.pending
            && self.record.session.request(request).is_none()
        {
            self.pending = None;
        }
        self.calm_far();
        self.changed();
    }

    /// A thread that no longer replies can't be stopping.
    fn calm_far(&mut self) {
        if self.far().is_some_and(|far| !far.active()) {
            self.stopping = false;
        }
    }

    /// The connection is gone, or nobody looks any more.
    pub(crate) fn stale_far(&mut self) {
        if let Some(far) = &mut self.far
            && std::mem::take(&mut far.current)
        {
            self.changed();
        }
    }

    /// The computer has the prompt.
    pub(crate) fn sent_far(&mut self, id: &MessageId) {
        self.settled_far(id);
        if let Some(far) = &mut self.far {
            far.model_picked = false;
            far.effort_picked = false;
            // What it said about not knowing is over.
            if far.unsure.take_if(|(unsure, _)| unsure == id).is_some() {
                self.error.clone_from(&far.error);
            }
        }
    }

    /// The prompt did not go. Its text is still in the composer.
    pub(crate) fn unsent_far(&mut self, id: &MessageId, why: String) {
        self.settled_far(id);
        self.error = Some(why);
    }

    /// Nobody can tell whether the computer has the prompt.
    pub(crate) fn unsure_far(&mut self, id: &MessageId, text: String, why: String) {
        self.unsent_far(id, why);
        if let Some(far) = &mut self.far {
            far.unsure = Some((id.clone(), text));
        }
    }

    fn settled_far(&mut self, id: &MessageId) {
        if let Some(far) = &mut self.far
            && far.sending.take_if(|sending| sending == id).is_some()
        {
            self.preparing = None;
        }
        self.changed();
    }

    /// The stop was refused, or is there. What the thread does then comes with
    /// its status.
    pub(crate) fn stopped_far(&mut self, why: Option<String>) {
        self.stopping = false;
        if why.is_some() {
            self.error = why;
        }
        self.changed();
    }

    /// The computer took or refused the answer. A request it took is closed.
    pub(crate) fn answered_far(&mut self, request: &RequestId, refused: Option<String>) {
        self.pending = None;
        match refused {
            Some(why) => self.error = Some(why),
            None => {
                let open = self.record.session.requests().iter();
                let open = open.filter(|open| open.id != *request).cloned().collect();
                self.mirror_requests(open);
            }
        }
        self.changed();
    }

    /// The unsent text, once it has changed since the last call.
    pub(crate) fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    pub(crate) fn edit_far(&mut self) -> &mut Record {
        &mut self.record
    }
}

/// A model that this Globe knows how to name.
pub(crate) fn model(model: &protocol::ModelRef) -> Option<Model> {
    let model = Model {
        provider: Provider::of_word(model.provider.as_str())?,
        id: model.id.as_ref().map(|id| id.as_str().to_owned()),
        backend: model.backend.as_ref().map(|b| b.as_str().to_owned()),
    };
    model.validate().is_ok().then_some(model)
}

fn word_model(model: &Model) -> Option<protocol::ModelRef> {
    let word = |text: &Option<String>| match text {
        Some(text) => text.clone().try_into().ok().map(Some),
        None => Some(None),
    };
    Some(protocol::ModelRef {
        provider: model.provider.word().to_owned().try_into().ok()?,
        id: word(&model.id)?,
        backend: word(&model.backend)?,
    })
}

fn permissions(mode: protocol::Permissions) -> Permissions {
    match mode {
        protocol::Permissions::Manual => Permissions::Manual,
        protocol::Permissions::Auto => Permissions::Auto,
        protocol::Permissions::Bypass => Permissions::Bypass,
    }
}

fn state(state: &protocol::State) -> State {
    match state {
        protocol::State::Preparing { step } => State::Preparing(Preparation::known(step)),
        protocol::State::Running => State::Running,
        protocol::State::Waiting => State::Waiting,
        protocol::State::Stopping => State::Stopping,
        protocol::State::Error => State::Error,
        protocol::State::Failed => State::Failed,
        protocol::State::Stopped => State::Stopped,
        protocol::State::Done => State::Done,
        protocol::State::Draft => State::Draft,
        protocol::State::New => State::New,
    }
}

fn request(open: protocol::OpenRequest) -> Request {
    let ask = match open.ask {
        protocol::Ask::Permission {
            tool,
            input,
            description,
        } => Ask::Permission {
            tool,
            input,
            description,
            // Only the person at that computer allows more than this once.
            grants: Vec::new(),
            why: Box::default(),
        },
        protocol::Ask::Question { questions } => Ask::Question {
            questions: questions
                .into_iter()
                .map(|question| Question {
                    text: question.text,
                    header: question.header,
                    options: question
                        .options
                        .into_iter()
                        .map(|option| Choice {
                            label: option.label,
                            description: option.description,
                        })
                        .collect(),
                    multi_select: question.multi_select,
                })
                .collect(),
            input: Value::Null,
        },
    };
    Request {
        id: RequestId::new(open.id.as_str()),
        // The protocol doesn't name the call it is about.
        call: ToolCallId::new(""),
        ask,
    }
}
