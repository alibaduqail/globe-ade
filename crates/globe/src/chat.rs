use crate::{
    accounts::Provider,
    archive::Archive,
    graph::Graph,
    history::{Record, Source},
    live::Live,
    model_picker::ModelPicker,
    models::{Catalog, Model},
};
use globe_core::{
    git::Checked,
    runtime::{self, Runtime, Settings, Update},
    session::{Command, Decision, Event, Grant, Outcome, RequestId, Status, TurnState},
};
use gpui::{prelude::*, *};
use gpui_component::{
    input::{InputEvent, InputState, TextareaState},
    menu::PopupMenu,
};
use std::{
    borrow::Cow,
    path::PathBuf,
    time::{Duration, Instant},
};

mod allowed;
mod answer_keys;
mod checkout;
mod composer;
mod mentions;
mod permissions;
mod queue;
mod requests;
pub(crate) mod scratch;
mod selection;
mod submission;
use checkout::{Checkout, Page};
use submission::{Confirmed, Submission};
mod tools;
mod view;
pub(crate) use tools::Tool;
use tools::{Intent, Tools};

const PLACEHOLDER: &str = "Ask the agent, or type @ to add a file";

pub(crate) struct Changed;
impl EventEmitter<Changed> for Chat {}

/// The user settled this chat, so the shell can move on to the next one.
pub(crate) struct Settled;
impl EventEmitter<Settled> for Chat {}

/// The user moved into this chat's pane.
pub(crate) struct Focused;
impl EventEmitter<Focused> for Chat {}

/// What the agent is doing, or how its last turn ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Preparing(&'static str),
    Running,
    Waiting,
    Stopping,
    Error,
    Failed,
    Stopped,
    Done,
    /// A new thread with unsent text.
    Draft,
    New,
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            Self::Preparing(step) => step,
            Self::Running => "Running",
            Self::Waiting => "Waiting",
            Self::Stopping => "Stopping",
            Self::Error => "Error",
            Self::Failed => "Failed",
            Self::Stopped => "Stopped",
            Self::Done => "Done",
            Self::Draft => "Draft",
            Self::New => "New",
        }
    }

    pub fn color(self) -> u32 {
        match self {
            Self::Preparing(_) => 0xc8bafb,
            Self::Running => 0x9ed6ff,
            Self::Waiting => 0xffcc81,
            Self::Stopping => 0xf4c779,
            Self::Error | Self::Failed => 0xffaca9,
            Self::Stopped => 0xc7c3d1,
            Self::Done => 0xa9e3c1,
            Self::Draft => 0xff9d4d,
            Self::New => 0xcecad9,
        }
    }
}

/// Everything the shell can read about a chat. The shell redraws when one of
/// these changes, so [`Chat`] keeps its own accessors private: a fact that isn't
/// here would go stale in the sidebar.
#[derive(PartialEq)]
pub(crate) struct Summary<'a> {
    pub title: Cow<'a, str>,
    pub branch: Option<Cow<'a, str>>,
    pub state: State,
    pub pinned: bool,
    pub archived: bool,
    pub settled: bool,
    /// Unsent text puts a new thread at the top of the sidebar.
    pub drafted: bool,
    /// An empty new thread. The sidebar leaves it out, and opening another
    /// thread drops it.
    pub vacant: bool,
    pub unread: bool,
    pub needs_attention: bool,
    pub busy: bool,
    pub can_settle: bool,
}

impl Summary<'_> {
    /// Neither settled nor archived.
    pub fn open(&self) -> bool {
        !self.settled && !self.archived
    }

    pub fn into_owned(self) -> Summary<'static> {
        Summary {
            title: self.title.into_owned().into(),
            branch: self.branch.map(|branch| branch.into_owned().into()),
            ..self
        }
    }
}

struct Agent {
    model: Model,
    settings: Settings,
    runtime: Runtime,
    updates: async_channel::Receiver<Update>,
    receiver: Task<()>,
    allowed: Vec<Grant>,
}

/// What is open above the composer.
enum Picker {
    Model(Entity<ModelPicker>),
    Permissions(Entity<PopupMenu>),
}

/// What a chat needs once it is on screen. Most saved threads never are, so
/// views, observers and lookups belong here and not in [`Chat::with_default`].
struct Shown {
    draft: Entity<TextareaState>,
    live: Entity<Live>,
    focus: FocusHandle,
}

pub(crate) struct Chat {
    mentions: mentions::Mentions,
    queue: queue::Queue,
    record: Record,
    default_model: Model,
    picker: Option<Picker>,
    checkout: Checkout,
    tools: Tools,
    environment: Entity<crate::environment::Environment>,
    /// The graph of the space, which a waiting reply shows small.
    graph: Entity<Graph>,
    archive: Option<Archive>,
    last_save: Instant,
    dirty: bool,
    /// A turn ended while this chat was off screen.
    unread: bool,
    save_error: bool,
    executable: Option<PathBuf>,
    agent: Option<Agent>,
    pending: Option<Command>,
    stopping: bool,
    error: Option<String>,
    choices: Vec<Vec<String>>,
    /// The request on screen when the draft was last blank.
    reply_to: Option<RequestId>,
    needs_sync: bool,
    /// When the oldest event came that the transcript has not shown.
    unshown: Option<Instant>,
    shown: Option<Shown>,
    draft_save: Option<Task<()>>,
    rename: Option<Entity<InputState>>,
    keys: answer_keys::AnswerKeys,
}

impl Chat {
    #[cfg(test)]
    pub fn new(record: Record, archive: Option<Archive>, cx: &mut App) -> Self {
        let environment = cx.new(|_| Default::default());
        let graph = cx.new(|_| Graph::new(crate::theme::Theme::for_space(0)));
        Self::with_default(record, archive, Model::default(), environment, graph)
    }

    /// Runs for every saved thread at launch. It takes no context, so that it
    /// can't create or observe anything. That belongs in [`Shown`].
    pub fn with_default(
        record: Record,
        archive: Option<Archive>,
        default_model: Model,
        environment: Entity<crate::environment::Environment>,
        graph: Entity<Graph>,
    ) -> Self {
        Self {
            mentions: Default::default(),
            queue: Default::default(),
            checkout: Checkout::new(&record),
            tools: Tools::default(),
            environment,
            graph,
            record,
            default_model,
            picker: None,
            archive,
            last_save: Instant::now(),
            dirty: false,
            unread: false,
            save_error: false,
            executable: None,
            agent: None,
            pending: None,
            stopping: false,
            error: None,
            choices: Vec::new(),
            reply_to: None,
            needs_sync: true,
            unshown: None,
            shown: None,
            draft_save: None,
            rename: None,
            keys: Default::default(),
        }
    }

    fn draft(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<TextareaState> {
        self.shown(window, cx).draft.clone()
    }

    fn live(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<Live> {
        self.shown(window, cx).live.clone()
    }

    /// The handle of the pane around the chat, which sends [`Focused`].
    pub fn pane_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) -> FocusHandle {
        self.shown(window, cx).focus.clone()
    }

    pub fn pane_focused(&self, window: &Window, cx: &App) -> bool {
        let shown = self.shown.as_ref();
        shown.is_some_and(|shown| shown.focus.contains_focused(window, cx))
    }

    fn shown(&mut self, window: &mut Window, cx: &mut Context<Self>) -> &Shown {
        if self.shown.is_none() {
            self.shown = Some(self.build(window, cx));
        }
        self.shown.as_ref().expect("built above")
    }

    fn build(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Shown {
        let draft = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 5)
                .submit_on_enter(true)
                .placeholder(self.placeholder())
                .default_value(self.record.draft.clone())
        });
        let end = self.record.draft.len();
        draft.update(cx, |draft, cx| draft.set_selected_range(end..end, cx));
        cx.subscribe_in(
            &draft,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter {
                    shift: false,
                    secondary,
                } if !(*secondary && this.keys.press_taken) => this.submit(window, cx),
                InputEvent::Change => this.draft_changed(cx),
                _ => {}
            },
        )
        .detach();
        cx.observe_global::<Catalog>(|chat, cx| {
            if let Some(shown) = &chat.shown {
                shown.live.update(cx, |_, cx| cx.notify());
            }
            cx.notify();
        })
        .detach();
        let focus = cx.focus_handle();
        cx.on_focus_in(&focus, window, |_, _, cx| cx.emit(Focused))
            .detach();
        self.checkout.find_repository(&self.record);
        Shown {
            draft,
            live: cx.new(|cx| Live::new(self.graph.clone(), cx)),
            focus,
        }
    }

    /// The composer, if this chat has been on screen.
    fn draft_field(&self) -> Option<&Entity<TextareaState>> {
        self.shown.as_ref().map(|shown| &shown.draft)
    }

    /// Blank until the composer is built. Only a new thread has text before
    /// that, and a new thread has no requests or queue.
    fn draft_value(&self, cx: &App) -> SharedString {
        self.draft_field()
            .map(|draft| draft.read(cx).value())
            .unwrap_or_default()
    }

    fn placeholder(&self) -> &'static str {
        match self.request_id() {
            Some(_) => "Or say what to do instead…",
            None => PLACEHOLDER,
        }
    }

    pub fn id(&self) -> &str {
        &self.record.id
    }

    fn pinned(&self) -> bool {
        self.record.pinned
    }

    pub fn toggle_pin(&mut self, cx: &mut Context<Self>) {
        if self.open() && self.checkout.preparing.is_none() {
            self.record.pinned = !self.record.pinned;
            self.save(cx);
            cx.emit(Changed);
            cx.notify();
        }
    }

    pub fn mark_read(&mut self, cx: &mut Context<Self>) {
        if self.unread {
            self.unread = false;
            cx.notify();
        }
    }

    fn archived(&self) -> bool {
        self.record.archived
    }
    fn settled(&self) -> bool {
        self.record.settled && !self.archived()
    }
    fn open(&self) -> bool {
        !self.settled() && !self.archived()
    }
    fn drafted(&self) -> bool {
        self.record.drafted() && self.open() && !self.busy()
    }

    fn vacant(&self) -> bool {
        self.record.vacant() && !self.tools.in_use() && !self.busy()
    }

    /// An empty new thread that shows its composer, ready for a prompt.
    pub fn can_reuse(&self) -> bool {
        self.vacant()
            && self.picker.is_none()
            && self.rename.is_none()
            && matches!(self.checkout.page, Page::Chat)
    }

    /// The user has not chosen anything here yet.
    pub fn untouched(&self) -> bool {
        self.can_reuse()
            && self.record.model.is_none()
            && self.record.effort.is_none()
            && self.record.permissions == Default::default()
    }

    fn needs_attention(&self) -> bool {
        !self.archived()
            && !self.stopping
            && self.pending.is_none()
            && self.record.session.status() == Status::WaitingOnUser
    }

    fn busy(&self) -> bool {
        self.checkout.preparing.is_some() || self.stopping || self.agent_active()
    }

    fn agent_active(&self) -> bool {
        self.pending.is_some()
            || matches!(
                self.record.session.status(),
                Status::Working | Status::WaitingOnUser | Status::Interrupting
            )
    }

    pub fn summary(&self) -> Summary<'_> {
        Summary {
            title: self.record.heading(),
            branch: self.branch_name().map(Cow::from),
            state: self.state(),
            pinned: self.pinned(),
            archived: self.archived(),
            settled: self.settled(),
            drafted: self.drafted(),
            vacant: self.vacant(),
            unread: self.unread,
            needs_attention: self.needs_attention(),
            busy: self.busy(),
            can_settle: self.can_settle(),
        }
    }

    fn state(&self) -> State {
        if let Some(pending) = &self.checkout.preparing {
            return State::Preparing(pending.label());
        }
        if self.stopping {
            return State::Stopping;
        }
        if self.pending.is_some() {
            return State::Running;
        }
        match self.record.session.status() {
            Status::WaitingOnUser => State::Waiting,
            Status::Working => State::Running,
            Status::Interrupting => State::Stopping,
            _ if self.error.is_some() || self.save_error => State::Error,
            _ => match self.record.session.turns().last().map(|turn| &turn.state) {
                Some(TurnState::Finished(Outcome::Completed)) => State::Done,
                Some(TurnState::Finished(Outcome::Failed { .. })) => State::Failed,
                Some(_) => State::Stopped,
                None if self.record.drafted() => State::Draft,
                None => State::New,
            },
        }
    }

    pub fn draft_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) -> FocusHandle {
        self.look_for_repository(cx);
        if let Some(picker) = &self.picker {
            match picker {
                Picker::Model(picker) => picker.read(cx).focus_handle(cx),
                Picker::Permissions(menu) => menu.focus_handle(cx),
            }
        } else if let Page::Loading(focus) = &self.checkout.page {
            focus.clone()
        } else if let Page::Review(review) = &self.checkout.page {
            review.read(cx).focus_handle(cx)
        } else if let Page::Setup(form) = &self.checkout.page {
            form.name.focus_handle(cx)
        } else if let Some(name) = &self.rename {
            name.focus_handle(cx)
        } else if let Some(handle) = self.tool_focus(cx) {
            handle
        } else {
            self.draft(window, cx).focus_handle(cx)
        }
    }

    fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.archived() || self.rename.is_some() {
            self.draft_focus(window, cx).focus(window, cx);
        }
    }

    pub fn shutdown(&mut self) {
        self.tools = Tools::default();
        self.checkout.preparing = None;
        if let Some(agent) = self.agent.take() {
            // Join the writer before draining the events GPUI hasn't applied yet.
            drop(agent.receiver);
            drop(agent.runtime);
            while let Ok(update) = agent.updates.try_recv() {
                if let Update::Event(event) = update {
                    self.record_event(event, &agent.model);
                }
            }
        }
        if self.dirty
            && let Some(archive) = &self.archive
        {
            let _ = archive.save(&self.record);
            self.dirty = false;
        }
    }

    // New threads have no history entry until the first save. A persistent
    // group needs the thread ID even when the composer still holds a draft.
    pub(crate) fn remember_group_member(&mut self, cx: &mut Context<Self>) {
        if self.record.session.turns().is_empty() && self.checkout.preparing.is_none() {
            self.save(cx);
        }
    }

    /// Copies the composer into the record until the first prompt is sent. The
    /// file follows once typing pauses, or when the chat shuts down.
    fn keep_draft(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.draft_field().filter(|_| self.record.unsent()) else {
            return;
        };
        self.record.draft = draft.read(cx).value().to_string();
        if self.record.drafted() {
            self.record.settled = false;
        }
        self.dirty = true;
        self.draft_save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let _ = this.update(cx, |chat, cx| {
                if chat.dirty {
                    chat.save(cx);
                }
            });
        }));
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        self.last_save = Instant::now();
        self.dirty = false;
        let Some(archive) = &self.archive else { return };
        let reply = archive.save(&self.record);
        cx.spawn(async move |this, cx| {
            let failed = !matches!(reply.recv().await, Ok(Ok(())));
            let _ = this.update(cx, |chat, cx| {
                if chat.save_error != failed {
                    chat.save_error = failed;
                    cx.emit(Changed);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.draft(window, cx).read(cx).value();
        if self.can_queue()
            && !self.archived()
            && self.picker.is_none()
            && matches!(self.checkout.page, Page::Chat)
        {
            return match self.replying_to(cx) {
                Some(request) => self.answer(&request, requests::Verdict::Deny, window, cx),
                None => self.enqueue(window, cx),
            };
        }
        if self.archived()
            || self.busy()
            || self.picker.is_some()
            || !matches!(self.checkout.page, Page::Chat)
            || text.trim().is_empty()
        {
            return;
        }
        self.error = None;
        let model = self.model(cx);
        if let Err(error) = model.validate() {
            self.error = Some(error);
            cx.notify();
            return;
        }
        if self.executable.is_none() && model.provider.program().is_none() {
            self.missing_provider(cx);
            return;
        }
        // The model on the button must not move under a prompt that is already on its way.
        if self.record.session.turns().is_empty() || self.choice().id.is_none() {
            self.record.model = Some(model);
        }
        self.mentions = Default::default();
        self.in_workspace(
            Intent::Prompt(Submission::new(self, text.to_string(), cx)),
            window,
            cx,
        );
    }

    fn submit_in(
        &mut self,
        cwd: Checked,
        submission: Submission,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Confirmed {
            text,
            model,
            settings,
        }) = submission.confirm(self, cx)
        else {
            self.pause_queue();
            self.error = Some(
                "Model, effort or permissions changed during checkout. Review the message before sending."
                    .into(),
            );
            cx.notify();
            return;
        };
        if self
            .agent
            .as_ref()
            .is_some_and(|agent| agent.model != model || agent.settings != settings)
        {
            self.agent = None;
        }
        if self.agent.is_none() {
            let Some(program) = self.executable.clone().or_else(|| model.provider.program()) else {
                self.pause_queue();
                self.missing_provider(cx);
                return;
            };
            let resume = self.record.resume(&model);
            let (runtime, updates) = match model.provider {
                Provider::Claude => runtime::start_claude(
                    program,
                    cwd,
                    &self.record.session,
                    resume,
                    settings.clone(),
                ),
                Provider::Codex => runtime::start_codex(
                    program,
                    cwd,
                    &self.record.session,
                    resume,
                    model.backend.clone(),
                    settings.clone(),
                ),
            };
            let queued = updates.clone();
            let receiver = cx.spawn_in(window, async move |this, cx| {
                while let Ok(first) = updates.recv().await {
                    let batch = std::iter::once(first)
                        .chain(std::iter::from_fn(|| updates.try_recv().ok()))
                        .take(2048);
                    if cx
                        .update(|window, cx| {
                            this.update(cx, |chat, cx| chat.receive(batch, window, cx))
                        })
                        .is_err()
                    {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(12))
                        .await;
                }
            });
            self.agent = Some(Agent {
                model,
                settings,
                runtime,
                updates: queued,
                receiver,
                allowed: Vec::new(),
            });
        }
        self.send(Command::Prompt(text), cx);
    }

    fn send(&mut self, command: Command, cx: &mut Context<Self>) {
        let Some(agent) = &self.agent else { return };
        match agent.runtime.send(command.clone()) {
            Ok(()) if command == Command::Interrupt => self.stopping = true,
            Ok(()) => self.pending = Some(command),
            Err(error) => {
                self.pause_queue();
                self.error = Some(error)
            }
        }
        cx.emit(Changed);
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.queue.paused = true;
        if let Some(pending) = &mut self.checkout.preparing {
            pending.cancel_prompt();
            self.pause_queue();
            cx.emit(Changed);
            cx.notify();
        }
        // A tool can open during a turn, so the agent may need stopping too.
        if self.agent_active() && !self.stopping {
            self.send(Command::Interrupt, cx);
        }
    }

    fn request_id(&self) -> Option<RequestId> {
        self.record.session.requests().first().map(|r| r.id.clone())
    }

    fn record_event(&mut self, event: Event, model: &Model) {
        if let Event::TurnStarted {
            session,
            model: resolved,
            ..
        } = &event
        {
            let index = self
                .record
                .session
                .turns()
                .iter()
                .position(|turn| !matches!(turn.state, TurnState::Finished(_)))
                .unwrap_or(self.record.session.turns().len());
            self.record.sources.insert(
                index,
                Source {
                    model: model.clone(),
                    session: Some(session.clone()),
                    resolved: resolved.clone(),
                },
            );
        }
        if let Event::Sent(Command::Prompt(text)) = &event
            && self.record.unsent()
        {
            if self.record.untitled() {
                self.record.name_after(text);
            }
            self.record.draft.clear();
        }
        if matches!(
            event,
            Event::Sent(Command::Prompt(_)) | Event::TurnFinished { .. }
        ) {
            self.record.touch();
        }
        self.record.session.apply(event);
        // An unsent draft may still be waiting for its save.
        self.dirty |= !self.record.unsent();
    }

    fn receive(
        &mut self,
        updates: impl Iterator<Item = Update>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = self.state();
        let active = self.agent_active();
        let model = self.active_choice().clone();
        let old_request = self.request_id();
        let mut checkpoint = false;
        let mut completed = false;
        let mut other = false;
        let mut streamed = None;
        // A frame is on its way already, or this chat isn't on screen.
        let waiting = self.needs_sync && !self.record.session.turns().is_empty();
        for update in updates {
            let event = match update {
                Update::Error(error) => {
                    self.error = Some(error);
                    other = true;
                    continue;
                }
                Update::Event(event) => event,
            };
            match &event {
                Event::BlockDelta { block, .. } if streamed.is_none_or(|b| b == *block) => {
                    streamed = Some(*block)
                }
                _ => other = true,
            }
            match &event {
                Event::Sent(Command::Prompt(text)) => {
                    if !self.acknowledge_queued(text)
                        && let Some(draft) = self.draft_field()
                        && draft.read(cx).value().as_ref() == text
                    {
                        draft.update(cx, |draft, cx| draft.set_value("", window, cx));
                    }
                    self.pending = None;
                    checkpoint = true;
                }
                Event::Sent(Command::Answer {
                    decision: Decision::Deny { message },
                    ..
                }) if *message == requests::denial(&self.draft_value(cx)) => {
                    if let Some(draft) = self.draft_field() {
                        draft.update(cx, |draft, cx| draft.set_value("", window, cx));
                    }
                }
                Event::TurnStarted { .. } | Event::RequestOpened { .. } => checkpoint = true,
                Event::TurnFinished { outcome } => {
                    completed = *outcome == Outcome::Completed && !self.stopping;
                    if !completed {
                        self.pause_queue();
                    }
                    self.pending = None;
                    self.stopping = false;
                    checkpoint = true;
                }
                Event::ProcessExited { .. } => {
                    // A follow-up still waiting on its worktree check starts a new process.
                    let unsent = self.queue.sending && self.pending.is_none();
                    if !completed && !unsent {
                        self.pause_queue();
                    }
                    self.agent = None;
                    self.stopping = false;
                    self.pending = None;
                    checkpoint = true;
                }
                _ => {}
            }
            self.remember_grants(&event);
            self.record_event(event, &model);
            if let Some(Command::Answer { request, .. }) = &self.pending
                && self.record.session.request(request).is_none()
            {
                self.pending = None;
            }
        }
        if old_request != self.request_id() {
            if old_request.is_some() {
                self.keys.request_left = Some(cx.background_executor().now());
            }
            self.choices.clear();
            let hint = self.placeholder();
            if let Some(draft) = self.draft_field() {
                draft.update(cx, |draft, cx| draft.set_placeholder(hint, window, cx));
            }
        }
        self.track_reply(cx);
        if self.dirty && (checkpoint || self.last_save.elapsed() >= Duration::from_secs(2)) {
            self.save(cx)
        }
        if completed {
            self.advance(window, cx);
        }
        if active && !self.agent_active() {
            self.unread = true;
        }
        if before != self.state() || checkpoint {
            cx.emit(Changed);
            other = true;
        }
        let now = cx.background_executor().now();
        // Streamed text changes one row, and that row draws itself.
        if !other && let Some(block) = streamed {
            if waiting {
                self.unshown.get_or_insert(now);
                return;
            }
            let session = &self.record.session;
            if self.shown.as_ref().is_some_and(|shown| {
                shown
                    .live
                    .update(cx, |live, cx| live.stream(session, block, cx))
            }) {
                return;
            }
        }
        self.needs_sync = true;
        self.unshown.get_or_insert(now);
        cx.notify();
    }

    pub fn start_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input =
            cx.new(|cx| InputState::new(window, cx).default_value(self.record.title.clone()));
        cx.subscribe_in(&input, window, |this, _, event: &InputEvent, w, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.finish_rename(true, w, cx);
            }
        })
        .detach();
        input.update(cx, |field, cx| field.select_all(window, cx));
        self.rename = Some(input);
        self.focus(window, cx);
        cx.notify();
    }

    fn finish_rename(&mut self, commit: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = self.rename.take()
            && commit
        {
            let name = input.read(cx).value();
            if !name.trim().is_empty() {
                self.record.title = name.trim().chars().take(120).collect();
                self.save(cx);
                cx.emit(Changed);
            }
        }
        self.focus(window, cx);
        cx.notify();
    }

    pub fn toggle_archive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        self.agent = None;
        self.tools = Tools::default();
        self.queue.paused = true;
        self.record.archived = !self.record.archived;
        if !self.archived() {
            self.record.touch();
        }
        self.save(cx);
        self.focus(window, cx);
        cx.emit(Changed);
        cx.notify();
    }

    fn can_settle(&self) -> bool {
        !self.record.unsent() && !self.archived() && !self.busy()
    }

    pub fn toggle_settled(&mut self, cx: &mut Context<Self>) {
        if !self.can_settle() {
            return;
        }
        if self.settled() {
            self.record.touch();
        } else {
            self.settle();
        }
        self.save(cx);
        cx.emit(Changed);
        if self.settled() {
            cx.emit(Settled);
        }
        cx.notify();
    }

    /// Settles a chat that nobody has used for a week, or a new one that has
    /// a worktree and no text. This skips the save, because the next launch
    /// reaches the same answer. Returns whether it did, because only the shell
    /// knows if the thread's row is on screen.
    pub fn settle_if_idle(&mut self, now_ms: u64, cx: &App) -> bool {
        let composing = self
            .draft_field()
            .is_some_and(|draft| !draft.read(cx).value().trim().is_empty());
        let idle = self.open()
            && (self.record.bare() || self.record.idle(now_ms))
            && !self.busy()
            && !self.unread
            && !composing
            && self.queue.is_empty()
            && !self.tools.in_use();
        if idle {
            self.settle();
        }
        idle
    }

    fn settle(&mut self) {
        // The next prompt starts a new process and resumes the same session.
        self.agent = None;
        self.unread = false;
        self.record.settled = true;
    }
}

#[cfg(test)]
mod tests;
