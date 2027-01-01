//! What another client changes. Every change has an id of its own. The same id
//! again gets the first result and does nothing, so a client can retry a change
//! whose reply it lost. Prompts and new threads keep their id in the saved
//! record, so a retry after a restart can't send twice either.

mod board;
pub mod changes;
mod copy;
mod images;
mod management;
mod moves;
mod supervised;
mod transfer;
pub use board::BoardCall;
pub(super) use board::BoardHandler;
use images::Staged;
pub use images::{ImageReceipt, SupervisedImage};
pub use supervised::{LaunchGrants, SupervisedAction, SupervisedId, SupervisedLaunch};

use super::{Engine, Feed, Inner, ThreadHandle, lock};
use crate::{
    accounts::Provider,
    history::{Delivered, Delivery, Record, Visibility},
    models::{Catalog, Model},
    thread::{AnswerBatch, Refusal, Reply, Thread, denial},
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
    /// A phone's choices or permitted written answers, in question order.
    Choices(Vec<Vec<String>>),
    /// A supervised form may also allow free text and files on individual fields.
    Question {
        choices: Vec<Vec<String>>,
        files: Option<AnswerBatch>,
    },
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
            Refusal::Unanswered => Self::Invalid("That answer doesn't fit the request."),
            Refusal::Failed(why) => Self::Failed(why),
            _ => Self::Busy,
        }
    }
}

/// The result of a prompt that was recorded before it went.
pub(super) fn verdict(thread: &str, change: &str, result: Result<Delivered, Refusal>) -> Verdict {
    Ok(match result? {
        Delivered::Prompt if SupervisedId::launches(change) => {
            Accepted::ThreadStarted(thread.into())
        }
        Delivered::Prompt => Accepted::Started,
        Delivered::Queued => Accepted::Queued,
        Delivered::Thread => Accepted::ThreadStarted(thread.into()),
    })
}

struct Control {
    reply: serde_json::Value,
    recorded: bool,
}

struct Outcome {
    verdict: Option<Verdict>,
    waiting: Vec<Sender<Verdict>>,
    control: Option<Box<Control>>,
}

impl Outcome {
    fn pending(&mut self) -> Pending {
        if let Some(verdict) = &self.verdict {
            return answered(verdict.clone());
        }
        let (sender, pending) = async_channel::bounded(1);
        self.waiting.push(sender);
        pending
    }
}

/// The first result of every change since the engine started, and of every
/// prompt on record, sent or still waiting.
// ponytail: one small entry for each change of a run. Cap it if a run sees millions.
#[derive(Default)]
pub(super) struct Outcomes {
    entries: HashMap<String, Outcome>,
    scoped: supervised::Claims,
}

impl Outcomes {
    pub(super) fn remember(&mut self, record: &Record) {
        let mut control = |key: &str, reply| {
            self.scoped.remember(key);
            self.entries
                .entry(key.to_owned())
                .or_insert_with(|| Outcome {
                    verdict: Some(Ok(Accepted::Done)),
                    waiting: Vec::new(),
                    control: Some(Box::new(Control {
                        reply,
                        recorded: true,
                    })),
                });
        };
        for (key, receipt) in &record.group_receipts {
            if let Some(id) = SupervisedId::from_delivery(key) {
                control(key, receipt.reply(&record.id, &id.command));
            }
        }
        for (key, transfer) in &record.transfers {
            if SupervisedId::from_delivery(key).is_some() {
                control(key, transfer.reply(&record.id));
            }
        }
        for Delivery {
            id, turn, asked, ..
        } in &record.deliveries
        {
            let result = match (turn, asked) {
                // The receipt promised a place in the queue. A later cancellation
                // or uncertain delivery doesn't undo that acknowledgement.
                (None, Delivered::Queued) if SupervisedId::queued(id, *asked) => Ok(*asked),
                // A new thread is there to see, whatever became of its prompt.
                (None, Delivered::Prompt | Delivered::Queued) => Err(Refusal::Unknown),
                _ => Ok(*asked),
            };
            self.scoped.remember(id);
            self.entries.entry(id.clone()).or_insert_with(|| Outcome {
                verdict: Some(verdict(&record.id, id, result)),
                waiting: Vec::new(),
                control: None,
            });
        }
        for (id, _) in record.queue.prompts() {
            let Some(id) = id else { continue };
            self.scoped.remember(id);
            self.entries.entry(id.into()).or_insert_with(|| Outcome {
                verdict: Some(Ok(Accepted::Queued)),
                waiting: Vec::new(),
                control: None,
            });
        }
    }
}

fn answered(verdict: Verdict) -> Pending {
    let (sender, pending) = async_channel::bounded(1);
    let _ = sender.try_send(verdict);
    pending
}

struct Reservation<'a> {
    engine: &'a Engine,
    id: String,
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        lock(&self.engine.0.lists).reserved.remove(&self.id);
    }
}

impl Record {
    /// A phone can address a draft or a settled conversation by ID. A side
    /// chat shares its parent's checkout and stays on the desktop.
    pub fn available_to_phone(&self) -> bool {
        !self.local_only()
            && self.side_chat_parent().is_none()
            && self.visibility != Visibility::Archived
    }
}

impl Engine {
    /// Reserve before we create a picture directory. No filesystem work may
    /// hold the thread list lock. Exact retries bypass this via `once`.
    /// A move makes its checkout before its record. Only its retry may find the
    /// checkout of an interrupted attempt, which Git then verifies.
    fn reserve_draft(
        &self,
        record: &Record,
        resumes_checkout: bool,
    ) -> Result<Reservation<'_>, Rejection> {
        let id = &record.id;
        if !record.valid_id() || id == "00000000-0000-0000-0000-000000000000" {
            return Err(Rejection::Invalid("Choose a canonical thread UUID."));
        }
        {
            let mut lists = lock(&self.0.lists);
            if self
                .0
                .archive
                .as_ref()
                .is_some_and(|archive| archive.deleted(&record.project, id))
                || lists.threads.contains_key(id)
                || lists.closing.contains_key(id)
                || !lists.reserved.insert(id.clone())
            {
                return Err(Rejection::SettingsChanged);
            }
        }
        let reservation = Reservation {
            engine: self,
            id: id.clone(),
        };
        if let Some(archive) = &self.0.archive {
            let root = archive.root();
            let history = crate::history::History::new(root.to_owned());
            if history
                .contains_thread_id(id)
                .map_err(|_| Rejection::CouldNotSave)?
            {
                return Err(Rejection::SettingsChanged);
            }
            for top in ["worktrees", "kept"] {
                match root.join(top).join(id).symlink_metadata() {
                    Ok(_) if resumes_checkout && top == "worktrees" => {}
                    Ok(_) => return Err(Rejection::SettingsChanged),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(_) => return Err(Rejection::CouldNotSave),
                }
            }
        }
        Ok(reservation)
    }

    /// Runs a change once. `run` returns nothing when the result comes later.
    fn once(&self, change: &str, run: impl FnOnce() -> Option<Verdict>) -> Pending {
        // Other clients talk to the engine that owns the threads. A window's
        // copies start no agent, so an answer would never come.
        if self.0.linked.is_some() {
            return answered(Err(Rejection::Busy));
        }
        let pending = {
            let mut outcomes = lock(&self.0.outcomes);
            if let Some(known) = outcomes.entries.get_mut(change) {
                return known.pending();
            }
            if !outcomes.scoped.claim(change) {
                return answered(Err(Rejection::SettingsChanged));
            }
            let (sender, pending) = async_channel::bounded(1);
            let waiting = vec![sender];
            let new = Outcome {
                verdict: None,
                control: None,
                waiting,
            };
            outcomes.entries.insert(change.into(), new);
            pending
        };
        if let Some(verdict) = run() {
            self.resolve(change, verdict);
        }
        pending
    }

    // A retry must describe the run originally stopped or the title originally
    // assigned, even if another turn has begun or the user renamed the thread.
    pub(super) fn control_once(
        &self,
        change: &str,
        recorded: bool,
        run: impl FnOnce() -> Result<serde_json::Value, Rejection>,
    ) -> Pending {
        self.once(change, || {
            Some(run().and_then(|reply| {
                let mut outcomes = lock(&self.0.outcomes);
                let entry = outcomes
                    .entries
                    .get_mut(change)
                    .ok_or(Rejection::OutcomeUnknown)?;
                entry.control = Some(Box::new(Control { reply, recorded }));
                Ok(Accepted::Done)
            }))
        })
    }

    pub(super) fn control_result(&self, change: &str) -> Option<serde_json::Value> {
        lock(&self.0.outcomes)
            .entries
            .get(change)?
            .control
            .as_ref()
            .map(|control| control.reply.clone())
    }

    /// Gives everyone waiting on a change the same result.
    pub(super) fn resolve(&self, change: &str, verdict: Verdict) {
        let mut outcomes = lock(&self.0.outcomes);
        if let Some(known) = outcomes.entries.get_mut(change)
            && known.verdict.is_none()
        {
            for waiting in known.waiting.drain(..) {
                let _ = waiting.try_send(verdict.clone());
            }
            let durable = known
                .control
                .as_ref()
                .is_some_and(|control| control.recorded)
                || matches!(
                    verdict,
                    Ok(Accepted::Started | Accepted::Queued | Accepted::ThreadStarted(_))
                        | Err(Rejection::OutcomeUnknown)
                );
            // No prompt was delivered when storage or the provider was unavailable.
            // An exact retry can try again. The original IDs still bind its payload.
            if matches!(
                verdict,
                Err(Rejection::CouldNotSave | Rejection::ProviderMissing)
            ) && SupervisedId::from_delivery(change)
                .is_some_and(|id| id.launch && id.launched_by.is_some())
            {
                outcomes.entries.remove(change);
            } else {
                known.verdict = Some(verdict);
            }
            if !durable && let Some(old) = outcomes.scoped.recent(change) {
                outcomes.entries.remove(&old);
            }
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
        if let Some(known) = lock(&self.0.outcomes).entries.get_mut(change) {
            return Some(if self.0.linked.is_some() {
                answered(Err(Rejection::Busy))
            } else {
                known.pending()
            });
        }
        self.loading(None).then(|| answered(Err(Rejection::Busy)))
    }

    /// Whether these can start an agent with this text.
    fn check(
        &self,
        text: &str,
        images: &[SupervisedImage],
        settings: &Settings,
    ) -> Result<(), Rejection> {
        if text.trim().is_empty() && images.is_empty() {
            return Err(Refusal::Empty.into());
        }
        if settings.model.provider == Provider::Acp && settings.permissions != Permissions::Manual {
            return Err(Rejection::Invalid(
                "This ACP agent manages its own permissions.",
            ));
        }
        if settings.model.validate().is_err() {
            return Err(Rejection::Invalid("That model name isn't valid."));
        }
        globe_core::policy::current()
            .check_mode(settings.permissions)
            .map_err(Rejection::Failed)?;
        let catalog = self.catalog();
        catalog
            .check_policy(&settings.model)
            .map_err(Rejection::Failed)?;
        let effort = settings.effort.as_deref();
        if effort.is_some() && catalog.level(&settings.model, effort).as_deref() != effort {
            return Err(Rejection::Invalid("That model has no such effort level."));
        }
        Ok(())
    }

    /// Starts a thread in a space with its first prompt. In a Git project it
    /// gets its own worktree, as one started on the desktop does.
    pub fn start_thread(
        &self,
        change: &str,
        space: &str,
        text: &str,
        settings: Settings,
    ) -> Pending {
        self.start_with(change, space, text, &[], settings, |_| Delivered::Thread)
    }

    pub(super) fn start_with(
        &self,
        change: &str,
        space: &str,
        text: &str,
        images: &[SupervisedImage],
        settings: Settings,
        prepare: impl FnOnce(&mut Record) -> Delivered,
    ) -> Pending {
        self.start_prepared(change, space, text, images, settings, |record| {
            (prepare(record), None)
        })
    }

    fn start_prepared(
        &self,
        change: &str,
        space: &str,
        text: &str,
        images: &[SupervisedImage],
        settings: Settings,
        prepare: impl FnOnce(&mut Record) -> (Delivered, Option<String>),
    ) -> Pending {
        let Ok(_prompts) = self.remote_submission() else {
            return answered(Err(Rejection::Busy));
        };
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
            if let Err(rejection) = self.check(text, images, &settings) {
                return Some(Err(rejection));
            }
            let mut record = Record::new(space.root.clone());
            let generated = record.id.clone();
            let (delivery, brief) = prepare(&mut record);
            let interaction = record.interaction;
            // Check only new launches. An exact retry still gets its original
            // receipt if the host has since hidden topics.
            if record.group.is_some() && !self.thread_groups_enabled() {
                return Some(Err(Rejection::SettingsChanged));
            }
            let _draft = if record.id != generated {
                match self.reserve_draft(&record, false) {
                    Ok(hold) => Some(hold),
                    Err(error) => return Some(Err(error)),
                }
            } else {
                None
            };
            record.model = Some(settings.model.clone());
            record.effort = settings.effort;
            record.permissions = settings.permissions;
            // Should it fail to start, it still lists where a new thread does.
            record.touch();
            if !self.can_launch(&record) {
                return Some(Err(Rejection::ProviderMissing));
            }
            let mut staged = match Staged::prepare(images, || {
                self.0
                    .archive
                    .as_ref()
                    .and_then(|a| a.writable_pictures_folder(&record))
                    .ok_or(Rejection::CouldNotSave)
            }) {
                Ok(staged) => staged,
                Err(error) => return Some(Err(error)),
            };
            let message = staged.message(text);
            // The desktop owns this draft even if the first send fails.
            record.set_draft(message.clone());
            let slot = {
                let _joining = self.0.profile_saves.joining();
                let mut lists = lock(&self.0.lists);
                if lists.closed {
                    return Some(Err(Rejection::Busy));
                }
                if !lists.spaces.contains(&space) {
                    return Some(Err(Rejection::NotFound));
                }
                if brief.is_some() && lists.damaged.contains(&space.root) {
                    return Some(Err(Rejection::OutcomeUnknown));
                }
                if lists.threads.contains_key(&record.id)
                    || self
                        .0
                        .archive
                        .as_ref()
                        .is_some_and(|archive| archive.deleted(&record.project, &record.id))
                {
                    return Some(Err(Rejection::SettingsChanged));
                }
                self.insert(&mut lists, record, space.model.clone())
            };
            staged.keep();
            let handle = self.handle(slot);
            let sent = handle.client(|inner, catalog| {
                let scope = (SupervisedId::launches(change) || brief.is_some())
                    .then(|| lock(&self.0.lists));
                if let Some(lists) = scope.as_ref()
                    && (!handle.in_project(lists, &space)
                        || inner.closed
                        || !inner.thread.record().unsent()
                        || inner.thread.record().draft_message() != message
                        || inner.thread.at_work()
                        || !inner.thread.direct_supervised(catalog)
                        || (settings.model.provider == Provider::Acp
                            && inner.thread.record().interaction != interaction)
                        || inner.thread.choice() != &settings.model)
                {
                    return Err(Refusal::SettingsChanged);
                }
                inner.thread.set_instructions(space.instructions);
                let id = Some((change.to_owned(), delivery));
                inner.thread.submit_initial(catalog, message, id, brief)
            });
            self.tell_desk(Feed::Created(handle));
            sent.err().map(|refusal| Err(refusal.into()))
        })
    }

    fn can_launch(&self, record: &Record) -> bool {
        let model = record.model.clone().unwrap_or_default();
        let provider = model.provider;
        if provider == Provider::Acp {
            return self.catalog().command_for(&model).is_some();
        }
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
        role: Option<crate::board::Agent>,
        run: impl FnOnce(ThreadHandle) -> Option<Verdict>,
    ) -> Pending {
        let Ok(_prompts) = self.remote_submission() else {
            return answered(Err(Rejection::Busy));
        };
        let handle = self.thread(thread).filter(|handle| {
            handle.read_open(|thread| {
                let record = thread.record();
                match role {
                    Some(agent) => {
                        record.board_agent() == Some(agent) && record.repository_fork().is_none()
                    }
                    None => record.available_to_phone(),
                }
            }) == Some(true)
        });
        if handle.is_none() && self.loading(None) {
            return answered(Err(Rejection::Busy));
        }
        self.once(change, || match handle {
            Some(handle) => run(handle),
            None => Some(Err(Rejection::NotFound)),
        })
    }

    /// Sends a prompt with `settings`, unless the thread no longer shows what
    /// the client had `seen`. During a reply it joins the queue.
    pub fn send_prompt(
        &self,
        change: &str,
        thread: &str,
        text: &str,
        settings: Settings,
        seen: &Settings,
    ) -> Pending {
        self.on_thread(change, thread, None, |handle| {
            let checked = self.check(text, &[], &settings);
            handle
                .client(|inner, catalog| {
                    checked?;
                    prompt(inner, catalog, change, text, &settings, seen, None)
                })
                .transpose()
        })
    }

    /// Check the exact mode under the same lock as submission. A phone describes
    /// some less restrictive settings as Manual, which a host script must not do.
    pub(super) fn send_supervised(&self, change: &str, thread: &str, text: &str) -> Pending {
        self.on_thread(change, thread, None, |handle| {
            handle.client(|inner, catalog| {
                let thread = &inner.thread;
                if thread.record().permissions != Permissions::Manual
                    || thread.choice().provider == Provider::Acp
                    || !thread.allowed().is_empty()
                {
                    return Err(Rejection::Invalid(
                        "Select Supervised with no session grants in a Claude or Codex thread first.",
                    ));
                }
                if !thread.record().session.requests().is_empty() {
                    return Err(Rejection::Invalid("Answer the open request in Globe ADE first."));
                }
                let settings = Settings {
                    model: thread.model(catalog),
                    effort: thread.level(catalog),
                    permissions: Permissions::Manual,
                };
                prompt(inner, catalog, change, text, &settings, &settings, None)
            }).transpose()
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
        self.on_thread(change, thread, None, |handle| {
            Some(handle.client(|inner, catalog| reply(inner, catalog, request, &answer)))
        })
    }

    /// Stops the turn at this position, if it still runs.
    pub fn stop(&self, change: &str, thread: &str, turn: usize) -> Pending {
        self.on_thread(change, thread, None, |handle| {
            Some(handle.client(|inner, _| stop(&mut inner.thread, turn)))
        })
    }

    /// Clears the unread mark, here and on the desktop.
    pub fn mark_read(&self, change: &str, thread: &str) -> Pending {
        self.on_thread(change, thread, None, |handle| {
            handle.client(|inner, _| inner.thread.mark_read());
            Some(Ok(Accepted::Done))
        })
    }

    /// Applies the phone's requested state once, using the same receipts as its prompts.
    pub fn organize(&self, change: &str, thread: &str, what: Organize) -> Pending {
        self.on_thread(change, thread, None, |handle| {
            Some(handle.client(|inner, catalog| organize(inner, catalog, what)))
        })
    }
}

/// Check the queue entry or requested state under the same lock as the edit.
fn organize(inner: &mut Inner, catalog: &Catalog, what: Organize) -> Verdict {
    if inner.closed || !inner.thread.record().available_to_phone() {
        return Err(Rejection::NotFound);
    }
    let thread = &mut inner.thread;
    if thread.held() || thread.comparison_pin().is_some() {
        return Err(Rejection::Busy);
    }
    let changed = match what {
        Organize::ResumeQueue(name) => {
            if thread.goes_on_ms().is_some() {
                return Err(Rejection::Failed(
                    "Only the computer running this thread can continue it early.".into(),
                ));
            }
            if thread.queue().names().next() != Some(name.as_str()) {
                return Err(Rejection::NotFound);
            }
            if !thread.queue().paused() {
                return Ok(Accepted::Done);
            }
            if !thread.next_matches(catalog) {
                return Err(Rejection::SettingsChanged);
            }
            thread.resume_queue(catalog)
        }
        Organize::RemoveQueued(name) => {
            let queue = thread.queue();
            let number = queue
                .names()
                .zip(queue.previews())
                .find_map(|(id, (number, _, _))| (id == name.as_str()).then_some(number))
                .ok_or(Rejection::NotFound)?;
            thread.remove_queued(catalog, number)
        }
        Organize::Rename(title) => thread.rename(&title),
        Organize::Pin(on) if on != thread.record().pinned => thread.toggle_pin(),
        Organize::Settle(on) if on != thread.settled() => thread.toggle_settled(),
        Organize::Pin(_) | Organize::Settle(_) => Ok(()),
        Organize::StartFresh(turn) if thread.session_lost() => thread.start_fresh(turn),
        Organize::StartFresh(_) => Err(Refusal::Outdated),
    };
    changed.map_err(|refusal| match refusal {
        Refusal::NothingQueued => Rejection::NotFound,
        Refusal::Settled => Rejection::Failed("This thread is settled. Reopen it first.".into()),
        Refusal::Unsent => Rejection::Failed("This thread has no messages yet.".into()),
        Refusal::Outdated => Rejection::Failed("The conversation has moved on since.".into()),
        other => other.into(),
    })?;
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
    brief: Option<String>,
) -> Result<Option<Accepted>, Rejection> {
    let thread = &mut inner.thread;
    if thread.record().board_agent().is_some() != brief.is_some() {
        return Err(Rejection::Invalid(
            "Send board messages through the message board.",
        ));
    }
    if thread.record().visibility == Visibility::Archived {
        return Err(Rejection::Invalid(
            "Unarchive the thread before sending a message.",
        ));
    }
    // Only the desktop can retry a comparison on its reviewed commit.
    if thread.comparison_pin().is_some() {
        return Err(Rejection::Busy);
    }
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
            Permissions::Plan | Permissions::Edits => Permissions::Manual,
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
    if settings.permissions == shown.permissions {
        globe_core::policy::current()
            .check_mode(thread.record().permissions)
            .map_err(Rejection::Failed)?;
    }
    if !thread.can_launch(&settings.model, catalog) {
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
    thread.submit_with_brief(
        catalog,
        text.into(),
        Some((change.into(), Delivered::Prompt)),
        brief,
    )?;
    if queued {
        return Ok(Some(Accepted::Queued));
    }
    inner.theirs = Some(text.into());
    Ok(None)
}

/// The v1 Claude form offers labels only. The provider validates the final
/// selection, including duplicate labels and the schema of an ACP form.
fn fits(provider: Provider, choices: &[Vec<String>], questions: &[Question]) -> bool {
    choices.len() == questions.len()
        && choices.iter().zip(questions).all(|(chosen, question)| {
            if provider != Provider::Claude && question.allow_custom_answer {
                return matches!(chosen.as_slice(), [text] if !text.trim().is_empty() && !text.contains('\0'));
            }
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
        (Answer::Choices(choices), Ask::Question { questions, .. })
            if fits(thread.active_provider(), choices, questions) =>
        {
            Reply::Allow {
                choices: choices.clone(),
            }
        }
        (Answer::Question { choices, files }, Ask::Question { .. }) => match files {
            Some(batch) => Reply::WithFiles {
                choices: choices.clone(),
                batch: batch.clone(),
            },
            None => Reply::Allow {
                choices: choices.clone(),
            },
        },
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
    let supervising = (thread.delegating() || thread.watching())
        && turn.checked_add(1) == Some(turns.len())
        && !thread.busy();
    if !supervising && (!running || !thread.busy()) {
        return Err(Rejection::TurnEnded);
    }
    match thread.stop() {
        Ok(()) | Err(Refusal::Stopping) => Ok(Accepted::Done),
        Err(_) => Err(Rejection::TurnEnded),
    }
}

#[cfg(test)]
mod tests {
    use super::{Accepted, Engine, Rejection, SupervisedId};

    #[test]
    fn a_retried_launch_keeps_its_receipt_when_old_refusals_expire() {
        let engine = Engine::new(None);
        let launch = |n, verdict| {
            let id = SupervisedId {
                project: "project".into(),
                command: format!("launch-{n}"),
                message: Some(format!("message-{n}")),
                fingerprint: [0; 32],
                launch: true,
                launched_by: Some("caller".into()),
                images: Vec::new(),
            };
            engine
                .once(&id.encode().unwrap(), || Some(verdict))
                .recv_blocking()
                .unwrap()
        };
        let receipts = [
            Ok(Accepted::ThreadStarted("thread".into())),
            Err(Rejection::OutcomeUnknown),
        ];
        for (n, receipt) in receipts.iter().enumerate() {
            for why in [Rejection::ProviderMissing, Rejection::CouldNotSave] {
                assert_eq!(launch(n, Err(why.clone())), Err(why));
            }
            assert_eq!(&launch(n, receipt.clone()), receipt);
        }
        for n in receipts.len()..260 {
            assert_eq!(launch(n, Err(Rejection::Busy)), Err(Rejection::Busy));
        }
        for (n, receipt) in receipts.into_iter().enumerate() {
            assert_eq!(launch(n, Err(Rejection::Busy)), receipt);
        }
        engine.shutdown();
    }
}
