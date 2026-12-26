//! What another client changes. Every change has an id of its own. The same id
//! again gets the first result and does nothing, so a client can retry a change
//! whose reply it lost. Prompts and new threads keep their id in the saved
//! record, so a retry after a restart can't send twice either.

pub mod changes;

use super::{Engine, Feed, Inner, ThreadHandle, lock};
use crate::{
    history::{Delivered, Delivery, Record},
    models::{Catalog, Model},
    thread::{Refusal, Reply, Thread, denial},
};
use async_channel::{Receiver, Sender};
use globe_core::{
    login_shell,
    runtime::Permissions,
    session::{Ask, Question, RequestId, TurnState},
};
use std::{collections::HashMap, path::Path};

/// The result of one change, once it is known. The channel closes without one
/// only if the engine goes away first.
pub type Pending = Receiver<Verdict>;

pub type Verdict = Result<Accepted, Rejection>;

/// What a change did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Accepted {
    Done,
    /// The agent has the prompt.
    Started,
    /// The prompt waits for the running reply to end.
    Queued,
    /// The new thread is on record. Watch it to see its first prompt go.
    ThreadStarted(String),
}

/// Why a change did nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rejection {
    NotFound,
    /// The model, effort or permissions are not what the client saw.
    SettingsChanged,
    /// The request was answered or withdrawn.
    RequestClosed,
    TurnEnded,
    ProviderMissing,
    CouldNotSave,
    /// Not right now. Try again as a new change.
    Busy,
    /// Nobody can tell whether it happened.
    OutcomeUnknown,
    Invalid(&'static str),
    Failed(String),
}

/// What a prompt runs with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub model: Model,
    /// Without one, the model runs at its own level.
    pub effort: Option<String>,
    pub permissions: Permissions,
}

/// An answer to an open request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Allows a tool, this once.
    Allow,
    /// Refuses, and may say what to do instead.
    Deny { message: Option<String> },
    /// The option labels chosen for each question, in the order asked.
    Choices(Vec<Vec<String>>),
}

/// What a client does to a thread as a whole, or to its queue. Each one says
/// what it wants and not what to switch, so that doing it twice does no harm.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Organize {
    /// Lets a paused queue go on, while the prompt with this name is the next one.
    ResumeQueue(String),
    /// Takes the prompt with this name out of the queue.
    RemoveQueued(String),
    Rename(String),
    Pin(bool),
    Settle(bool),
    /// Goes on without the lost session of this turn. See [`Status::lost`].
    ///
    /// [`Status::lost`]: super::Status::lost
    StartFresh(usize),
}

impl From<Refusal> for Rejection {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::SettingsChanged => Self::SettingsChanged,
            Refusal::NotOpen | Refusal::Answering => Self::RequestClosed,
            Refusal::Unsaved => Self::CouldNotSave,
            Refusal::Unknown => Self::OutcomeUnknown,
            Refusal::Empty => Self::Invalid("Write a message first."),
            Refusal::NothingQueued => Self::NotFound,
            Refusal::Settled => Self::Failed("This thread is settled. Reopen it first.".into()),
            Refusal::Unsent => Self::Failed("This thread has no messages yet.".into()),
            Refusal::Outdated => Self::Failed("The conversation has moved on since.".into()),
            Refusal::Failed(why) => Self::Failed(why),
            _ => Self::Busy,
        }
    }
}

/// The result of a prompt that was recorded before it went.
pub(super) fn verdict(thread: &str, result: Result<Delivered, Refusal>) -> Verdict {
    Ok(match result? {
        Delivered::Prompt => Accepted::Started,
        Delivered::Queued => Accepted::Queued,
        Delivered::Thread => Accepted::ThreadStarted(thread.into()),
    })
}

struct Outcome {
    verdict: Option<Verdict>,
    waiting: Vec<Sender<Verdict>>,
}

/// The first result of every change since the engine started, and of every
/// prompt on record, sent or still waiting.
// ponytail: one small entry for each change of a run. Cap it if a run sees millions.
#[derive(Default)]
pub(super) struct Outcomes(HashMap<String, Outcome>);

impl Outcomes {
    pub(super) fn remember(&mut self, record: &Record) {
        for Delivery { id, turn, asked } in &record.deliveries {
            let result = match (turn, asked) {
                // A new thread is there to see, whatever became of its prompt.
                (None, Delivered::Prompt | Delivered::Queued) => Err(Refusal::Unknown),
                _ => Ok(*asked),
            };
            self.0.entry(id.clone()).or_insert_with(|| Outcome {
                verdict: Some(verdict(&record.id, result)),
                waiting: Vec::new(),
            });
        }
        for (id, _) in record.queue.prompts() {
            let Some(id) = id else { continue };
            self.0.entry(id.into()).or_insert_with(|| Outcome {
                verdict: Some(Ok(Accepted::Queued)),
                waiting: Vec::new(),
            });
        }
    }
}

fn answered(verdict: Verdict) -> Pending {
    let (sender, pending) = async_channel::bounded(1);
    let _ = sender.try_send(verdict);
    pending
}

impl Engine {
    /// Runs a change once. `run` returns nothing when the result comes later.
    fn once(&self, change: &str, run: impl FnOnce() -> Option<Verdict>) -> Pending {
        // Other clients talk to the engine that owns the threads. A window's
        // copies start no agent, so an answer would never come.
        if self.copies() {
            return answered(Err(Rejection::Busy));
        }
        let (sender, pending) = async_channel::bounded(1);
        {
            let mut outcomes = lock(&self.0.outcomes);
            if let Some(known) = outcomes.0.get_mut(change) {
                match &known.verdict {
                    Some(verdict) => drop(sender.try_send(verdict.clone())),
                    None => known.waiting.push(sender),
                }
                return pending;
            }
            let waiting = vec![sender];
            let new = Outcome {
                verdict: None,
                waiting,
            };
            outcomes.0.insert(change.into(), new);
        }
        if let Some(verdict) = run() {
            self.resolve(change, verdict);
        }
        pending
    }

    /// Gives a change its result. The first one stays.
    pub(super) fn resolve(&self, change: &str, verdict: Verdict) {
        let mut outcomes = lock(&self.0.outcomes);
        if let Some(known) = outcomes.0.get_mut(change)
            && known.verdict.is_none()
        {
            for waiting in known.waiting.drain(..) {
                let _ = waiting.try_send(verdict.clone());
            }
            known.verdict = Some(verdict);
        }
    }

    /// Whether the desktop still reads saved threads of this project, or of any.
    /// Until it has, an id on their record would go unnoticed.
    pub fn loading(&self, project: Option<&Path>) -> bool {
        let lists = lock(&self.0.lists);
        let unread = |root: &Path| self.0.archive.is_some() && !lists.loaded.contains(root);
        match project {
            Some(root) => unread(root),
            None => lists.spaces.iter().any(|space| unread(&space.root)),
        }
    }

    /// Whether some saved threads are not read yet, so an unknown id may be one.
    pub fn loading_threads(&self) -> bool {
        self.loading(None)
    }

    /// What became of an earlier change, or nothing if there is no record of it.
    pub fn outcome(&self, change: &str) -> Option<Pending> {
        let known = lock(&self.0.outcomes).0.contains_key(change);
        if known {
            // A change that is here never runs again.
            return Some(self.once(change, || None));
        }
        self.loading(None).then(|| answered(Err(Rejection::Busy)))
    }

    /// Whether these can start an agent with this text.
    fn check(&self, text: &str, settings: &Settings) -> Result<(), Rejection> {
        if text.trim().is_empty() {
            return Err(Refusal::Empty.into());
        }
        if settings.model.validate().is_err() {
            return Err(Rejection::Invalid("That model name isn't valid."));
        }
        let effort = settings.effort.as_deref();
        if effort.is_some() && self.catalog().level(&settings.model, effort).as_deref() != effort {
            return Err(Rejection::Invalid("That model has no such effort level."));
        }
        Ok(())
    }

    /// Starts a thread in a space with its first prompt. In a Git project it
    /// gets its own worktree, as one started on the desktop does. `seat` is who it
    /// is on the space's board, with a title.
    pub fn start_thread(
        &self,
        change: &str,
        space: &str,
        text: &str,
        settings: Settings,
        seat: Option<(&str, &str)>,
    ) -> Pending {
        let _prompts = lock(&self.0.remote_prompts);
        let spaces = lock(&self.0.lists).spaces.clone();
        let space = spaces.into_iter().find(|known| known.id() == space);
        if let Some(space) = &space
            && self.loading(Some(&space.root))
        {
            return answered(Err(Rejection::Busy));
        }
        self.once(change, || {
            let Some(space) = space else {
                return Some(Err(Rejection::NotFound));
            };
            if let Err(rejection) = self.check(text, &settings) {
                return Some(Err(rejection));
            }
            let mut record = Record::new(space.root);
            // The desktop shows it as unsent until the agent has it.
            record.draft = text.to_owned();
            record.model = Some(settings.model);
            record.effort = settings.effort;
            record.permissions = settings.permissions;
            if let Some((seat, title)) = seat {
                record.seat = Some(seat.into());
                record.title = title.into();
            }
            // Should it fail to start, it still lists where a new thread does.
            record.touch();
            if !self.can_launch(&record) {
                return Some(Err(Rejection::ProviderMissing));
            }
            let slot = {
                let mut lists = lock(&self.0.lists);
                if lists.closed {
                    return Some(Err(Rejection::Busy));
                }
                self.insert(&mut lists, record, space.model)
            };
            let handle = self.handle(slot);
            let sent = handle.client(|inner, catalog| {
                let id = Some((change.to_owned(), Delivered::Thread));
                inner.thread.submit_as(catalog, text.into(), id)
            });
            self.tell_desk(Feed::Created(handle));
            sent.err().map(|refusal| Err(refusal.into()))
        })
    }

    fn can_launch(&self, record: &Record) -> bool {
        let provider = record.model.clone().unwrap_or_default().provider;
        #[cfg(feature = "test-support")]
        if lock(&self.0.program).is_some() {
            return true;
        }
        provider.program().is_some() || login_shell::asking()
    }

    /// Runs a change on a thread that is here.
    fn on_thread(
        &self,
        change: &str,
        thread: &str,
        run: impl FnOnce(ThreadHandle) -> Option<Verdict>,
    ) -> Pending {
        let handle = self.thread(thread);
        if handle.is_none() && self.loading(None) {
            return answered(Err(Rejection::Busy));
        }
        self.once(change, || match handle {
            Some(handle) => run(handle),
            None => Some(Err(Rejection::NotFound)),
        })
    }

    /// Sends a prompt with `settings`, unless the thread no longer shows what
    /// the client had `seen`. During a reply it joins the queue, or is refused as
    /// [`Rejection::Busy`] if it can't `wait` there.
    pub fn send_prompt(
        &self,
        change: &str,
        thread: &str,
        text: &str,
        settings: Settings,
        seen: &Settings,
        wait: bool,
    ) -> Pending {
        let _prompts = lock(&self.0.remote_prompts);
        self.on_thread(change, thread, |handle| {
            let checked = self.check(text, &settings);
            handle
                .client(|inner, catalog| {
                    checked?;
                    if !wait && inner.thread.busy() {
                        return Err(Rejection::Busy);
                    }
                    prompt(inner, catalog, change, text, &settings, seen)
                })
                .transpose()
        })
    }

    /// Answers the request with this id. The first valid answer counts.
    pub fn answer(
        &self,
        change: &str,
        thread: &str,
        request: &RequestId,
        answer: Answer,
    ) -> Pending {
        self.on_thread(change, thread, |handle| {
            Some(handle.client(|inner, catalog| reply(inner, catalog, request, &answer)))
        })
    }

    /// Stops the turn at this position, if it still runs.
    pub fn stop(&self, change: &str, thread: &str, turn: usize) -> Pending {
        self.on_thread(change, thread, |handle| {
            Some(handle.client(|inner, _| stop(&mut inner.thread, turn)))
        })
    }

    /// Clears the unread mark, here and on the desktop.
    pub fn mark_read(&self, change: &str, thread: &str) -> Pending {
        self.on_thread(change, thread, |handle| {
            handle.client(|inner, _| inner.thread.mark_read());
            Some(Ok(Accepted::Done))
        })
    }

    pub fn organize(&self, change: &str, thread: &str, what: Organize) -> Pending {
        self.on_thread(change, thread, |handle| {
            Some(handle.client(|inner, catalog| organize(inner, catalog, what)))
        })
    }
}

/// What is as the client wants it already stays so, whatever the thread does.
fn organize(inner: &mut Inner, catalog: &Catalog, what: Organize) -> Verdict {
    if inner.closed {
        return Err(Rejection::NotFound);
    }
    let thread = &mut inner.thread;
    match what {
        Organize::ResumeQueue(name) => {
            if thread.goes_on_ms().is_some() {
                return Err(Rejection::Failed(
                    "Only the computer running this thread can continue it early.".into(),
                ));
            }
            if thread.queue().names().next() != Some(name.as_str()) {
                return Err(Rejection::NotFound);
            }
            if thread.queue().paused() {
                if !thread.next_matches(catalog) {
                    return Err(Rejection::SettingsChanged);
                }
                thread.resume_queue(catalog)?;
            }
        }
        Organize::RemoveQueued(name) => {
            let number = thread.queue().number(&name).ok_or(Rejection::NotFound)?;
            thread.remove_queued(catalog, number)?;
        }
        Organize::Rename(title) => thread.rename(&title)?,
        Organize::Pin(on) if on != thread.record().pinned => thread.toggle_pin()?,
        Organize::Settle(on) if on != thread.settled() => thread.toggle_settled()?,
        Organize::Pin(_) | Organize::Settle(_) => {}
        Organize::StartFresh(turn) => thread.start_fresh(turn)?,
    }
    Ok(Accepted::Done)
}

/// Returns nothing when the result comes once the agent has the prompt.
fn prompt(
    inner: &mut Inner,
    catalog: &Catalog,
    change: &str,
    text: &str,
    settings: &Settings,
    seen: &Settings,
) -> Result<Option<Accepted>, Rejection> {
    let thread = &mut inner.thread;
    let queued = thread.can_queue();
    // Refuse before the settings change for a prompt that would not go.
    if inner.closed || thread.held() || (!queued && thread.busy()) {
        return Err(Rejection::Busy);
    }
    let shown = Settings {
        model: thread.model(catalog),
        effort: thread.level(catalog),
        // A client is told Manual for a thread on Plan first or Allow edits, because its
        // protocol has no word for those. What it sends back leaves the thread's own mode
        // alone.
        permissions: match thread.record().permissions {
            permissions if permissions.only_claude() => Permissions::Manual,
            permissions => permissions,
        },
    };
    if *seen != shown {
        return Err(Rejection::SettingsChanged);
    }
    // Once a thread has started, only the person at the computer changes what its
    // agent may do. A client's prompt goes under the mode the thread shows.
    if !thread.record().unsent() && settings.permissions != shown.permissions {
        return Err(Rejection::SettingsChanged);
    }
    if !thread.can_launch(settings.model.provider) {
        return Err(Rejection::ProviderMissing);
    }
    if settings.permissions != shown.permissions {
        let set = thread.set_first_permissions(settings.permissions);
        set.map_err(|_| Rejection::SettingsChanged)?;
    }
    if settings.model != shown.model {
        // What the client saw is what it chose. Back on Claude Code, the thread must not
        // return to a mode that the client was never told of.
        thread.forget_lost_permissions();
        thread.set_model(catalog, settings.model.clone());
    }
    if thread.level(catalog) != catalog.level(&settings.model, settings.effort.as_deref()) {
        match &settings.effort {
            Some(level) => thread.set_effort(level.clone()),
            None => thread.clear_effort(),
        }
    }
    thread.submit_as(
        catalog,
        text.into(),
        Some((change.into(), Delivered::Prompt)),
    )?;
    if queued {
        return Ok(Some(Accepted::Queued));
    }
    inner.theirs = Some(text.into());
    Ok(None)
}

/// Whether the chosen labels are ones these questions offer.
fn fits(choices: &[Vec<String>], questions: &[Question]) -> bool {
    choices.len() == questions.len()
        && choices.iter().zip(questions).all(|(chosen, question)| {
            !chosen.is_empty()
                && (question.multi_select || chosen.len() == 1)
                && chosen
                    .iter()
                    .all(|label| question.options.iter().any(|o| o.label == *label))
        })
}

fn reply(inner: &mut Inner, catalog: &Catalog, request: &RequestId, answer: &Answer) -> Verdict {
    let thread = &mut inner.thread;
    let open = (thread.request_id().as_ref() == Some(request) && thread.pending().is_none())
        .then(|| thread.record().session.request(request))
        .flatten()
        .ok_or(Rejection::RequestClosed)?;
    // A permission must never be allowed by something meant for a question.
    let reply = match (answer, &open.ask) {
        (Answer::Allow, Ask::Permission { .. }) => Reply::Allow {
            choices: Vec::new(),
        },
        (Answer::Choices(choices), Ask::Question { questions, .. }) if fits(choices, questions) => {
            Reply::Allow {
                choices: choices.clone(),
            }
        }
        (Answer::Deny { message }, _) => Reply::Deny {
            reason: message.clone(),
        },
        _ => return Err(Rejection::Invalid("That answer doesn't fit the request.")),
    };
    let declined = match answer {
        Answer::Deny { message } => {
            let carried = message
                .as_deref()
                .filter(|_| thread.decline_carries_reply());
            let open = thread.record().session.request(request);
            let plan = open.is_some_and(|request| request.ask.plan().is_some());
            Some(denial(carried.unwrap_or_default(), plan))
        }
        _ => None,
    };
    let sent = thread.answer(catalog, request, reply);
    sent.map_err(|refusal| match refusal {
        // A stopping turn takes no answer.
        Refusal::Stopping => Rejection::RequestClosed,
        refusal => refusal.into(),
    })?;
    inner.theirs = declined;
    Ok(Accepted::Done)
}

fn stop(thread: &mut Thread, turn: usize) -> Verdict {
    let turns = thread.record().session.turns();
    let running = turns
        .get(turn)
        .is_some_and(|turn| !matches!(turn.state, TurnState::Finished(_)));
    if !running || !thread.busy() {
        return Err(Rejection::TurnEnded);
    }
    match thread.stop() {
        Ok(()) | Err(Refusal::Stopping) => Ok(Accepted::Done),
        Err(_) => Err(Rejection::TurnEnded),
    }
}
