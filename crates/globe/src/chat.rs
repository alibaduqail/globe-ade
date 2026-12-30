use crate::{
    environment::Note,
    graph::Graph,
    history::Record,
    live::{Live, Look, OpenFile},
    model_picker::ModelPicker,
    models::{Catalog, Model},
    text_size::TextSize,
    usage::{Plans, Zone},
};
use globe_engine::{
    engine::{Engine, Heard, Notice, ThreadHandle},
    thread::{Acted, Action, Done, Message, Refusal, Thread},
};
use gpui::{prelude::*, *};
use gpui_component::{
    input::{InputEvent, InputState, TextareaState},
    menu::PopupMenu,
};
use request_card::RequestKey;
use std::{
    rc::Rc,
    time::{Duration, Instant},
};

pub(crate) mod activity;
pub(crate) mod again;
mod allowed;
mod answer_keys;
mod attach;
mod background;
mod bring;
mod checkout;
pub(crate) mod compare;
mod composer;
mod details;
mod goals;
mod going_in;
pub(crate) mod instructions;
mod keyboard;
mod later;
pub(crate) mod launches;
mod links;
mod mentions;
pub(crate) mod organization;
pub(crate) mod permissions;
pub(crate) mod side_chat;
pub(crate) use going_in::{Starts, secrets_in_commits, starts};
pub(crate) use permissions::never_asks;
mod questions;
pub(crate) use questions::attachments as question_attachments;
mod queue;
mod request_card;
mod requests;
mod resend;
pub(crate) mod scratch;
mod selection;
use checkout::Page;
mod tools;
mod top_bar;
mod turn_map;
mod turn_summary;
pub(crate) mod usage;
mod view;
pub(crate) mod visuals;
pub(crate) use globe_engine::thread::{State, Summary};
use tools::{Opening, Tools};
pub(crate) use tools::{PanelAction, Tool};

const PLACEHOLDER: &str = "Ask anything, @ files, $ skills, / commands";

pub(crate) struct Changed;
impl EventEmitter<Changed> for Chat {}
impl EventEmitter<crate::shell::prompt_links::LocalThread> for Chat {}
impl EventEmitter<crate::document::Edit> for Chat {}

/// The chat left the active list. The shell can move on to the next one.
pub(crate) struct Shelved;
impl EventEmitter<Shelved> for Chat {}

/// The chat is leaving the active list, and nothing has moved yet.
pub(crate) struct Closing;
impl EventEmitter<Closing> for Chat {}

/// The user moved into this chat's pane.
pub(crate) struct Focused;
impl EventEmitter<Focused> for Chat {}

/// The color of each state, wherever a thread is listed.
pub(crate) fn color(state: State) -> u32 {
    match state {
        State::Preparing(_) | State::Saving => 0xc8bafb,
        State::Running | State::Background => 0x9ed6ff,
        State::Waiting => 0xffcc81,
        State::Stopping => 0xf4c779,
        State::Error | State::Failed | State::CutOff => 0xffaca9,
        State::Stopped => 0xc7c3d1,
        State::Done => 0xa9e3c1,
        State::Draft => 0xff9d4d,
        State::New => 0xcecad9,
    }
}

/// The menu or panel that is open over the conversation.
enum Picker {
    Model(Entity<ModelPicker>),
    Compare(Box<compare::Review>),
    Permissions(Entity<PopupMenu>),
    /// What the thread's name opens.
    Thread(Entity<PopupMenu>),
}

/// What a chat needs once it is on screen. Most saved threads never are, so
/// views, observers and lookups belong here and not in [`Chat::with_default`].
pub(crate) struct MoveWindow;
impl EventEmitter<MoveWindow> for Chat {}

struct Shown {
    window: AnyWindowHandle,
    _focused: Subscription,
    visuals: visuals::Visuals,
    draft: Entity<TextareaState>,
    live: Entity<Live>,
    focus: FocusHandle,
    map_reply: Option<Entity<turn_map::Reply>>,
}

/// A thread on screen. The engine owns it and runs its agent. Everything the shell can read about one is in
/// [`Chat::summary`]. The shell redraws when that changes, so [`Chat`] keeps its
/// own accessors private: a fact that isn't there would go stale in the sidebar.
pub(crate) struct Chat {
    thread: ThreadHandle,
    /// Hears from the engine once the chat is on screen.
    listening: Option<Task<()>>,
    detached: bool,
    mentions: mentions::Mentions,
    /// An explicit multi-model choice belongs to this draft alone.
    run_models: Vec<Model>,
    picker: Option<Picker>,
    page: Page,
    folders: bring::Folders,
    /// What to open once the thread's folder is ready.
    opening: Option<Opening>,
    tools: Tools,
    /// The thread got its worktree before this chat was first on screen.
    moved_unseen: bool,
    environment: Entity<crate::environment::Environment>,
    /// The graph of the space, which a waiting reply shows small.
    graph: Entity<Graph>,
    /// The request on screen, put together for drawing.
    card: Option<request_card::Card>,
    /// A fresh set of controls for each request, even when its id is reused.
    request_serial: usize,
    choices: Vec<Vec<String>>,
    at: questions::At,
    /// The request the choices belong to.
    asked: Option<RequestKey>,
    /// The request on screen when the draft was last blank.
    reply_to: Option<RequestKey>,
    needs_sync: bool,
    /// When the oldest event came that the transcript has not shown.
    unshown: Option<Instant>,
    shown: Option<Shown>,
    /// What goes with the words in the composer.
    pictures: attach::Pictures,
    draft_save: Option<Task<()>>,
    /// A follow-up typed during a turn stays in this chat even after the reply ends.
    drafted_during_turn: bool,
    /// The prompt that has left the composer and that the agent doesn't have yet.
    outgoing: Option<resend::Outgoing>,
    /// How many replies were over when the user stopped one.
    stopped: Option<usize>,
    /// The reply whose prompt Up brought back.
    recalled: Option<usize>,
    /// The queued message that is being rewritten.
    rewriting: Option<queue::Rewriting>,
    /// What the user has to say about lines in Changes, and hasn't added to the message.
    comments: crate::review::Commented,
    /// The list of what the agent may do without asking is open.
    shows_allowed: bool,
    /// The pane has no room for a tool beside the conversation.
    narrow: bool,
    details: details::Details,
    last_edit: Option<turn_summary::Snapshot>,
    /// What Globe put into the composer by itself, until the user types there.
    filled: Option<Message>,
    rename: Option<Entity<InputState>>,
    keys: answer_keys::AnswerKeys,
    /// The keys go to another pane of the split view.
    behind: bool,
    /// The user has said yes to Bypass permissions in this thread.
    bypass_agreed: bool,
    /// A new thread is being made from this one.
    hints: goals::Hints,
    branching: bool,
}

impl Chat {
    #[cfg(test)]
    pub fn new(record: Record, archive: Option<crate::archive::Archive>, cx: &mut App) -> Self {
        let environment = cx.new(|_| Default::default());
        let graph = cx.new(|_| Graph::new(crate::theme::Theme::for_space(0)));
        let engine = Engine::with_archive(archive);
        crate::models::share(&engine, cx);
        Self::with_default(&engine, record, Model::default(), environment, graph)
    }

    /// Runs for every saved thread at launch. It takes no context, so that it
    /// can't create or observe anything. That belongs in [`Shown`].
    pub fn with_default(
        engine: &Engine,
        record: Record,
        default_model: Model,
        environment: Entity<crate::environment::Environment>,
        graph: Entity<Graph>,
    ) -> Self {
        Self {
            thread: engine.adopt(record, default_model),
            listening: None,
            detached: false,
            mentions: Default::default(),
            run_models: Vec::new(),
            picker: None,
            page: Page::Chat,
            folders: Default::default(),
            opening: None,
            tools: Tools::default(),
            moved_unseen: false,
            environment,
            graph,
            card: None,
            request_serial: 0,
            choices: Vec::new(),
            at: Default::default(),
            asked: None,
            reply_to: None,
            needs_sync: true,
            unshown: None,
            shown: None,
            pictures: Default::default(),
            draft_save: None,
            drafted_during_turn: false,
            outgoing: None,
            stopped: None,
            recalled: None,
            rewriting: None,
            comments: crate::review::Commented::default(),
            shows_allowed: false,
            narrow: false,
            details: Default::default(),
            last_edit: None,
            filled: None,
            rename: None,
            keys: Default::default(),
            behind: false,
            bypass_agreed: false,
            hints: Default::default(),
            branching: false,
        }
    }

    fn draft(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<TextareaState> {
        self.shown(window, cx).draft.clone()
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn read_aloud_live(&self) -> Option<&Entity<Live>> {
        self.shown.as_ref().map(|s| &s.live)
    }

    fn live(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<Live> {
        self.shown(window, cx).live.clone()
    }

    /// The handle of the pane around the chat, which sends [`Focused`].
    pub fn pane_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) -> FocusHandle {
        self.shown(window, cx).focus.clone()
    }

    /// Says whether another pane beside this one has the keyboard, so that the
    /// chat offers no key that would answer there.
    pub fn stand_back(&mut self, behind: bool, cx: &mut Context<Self>) {
        if self.behind != behind {
            self.behind = behind;
            // The shell is drawing, and a change made now would wait for the next one.
            let chat = cx.entity_id();
            cx.defer(move |cx| cx.notify(chat));
        }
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

    /// Whether a swipe at `place` scrolls a table, and so doesn't change the space.
    pub fn has_table(&self, place: Point<Pixels>, cx: &App) -> bool {
        let covered = self.tools.active.is_some() && !self.beside();
        let shown = self.shown.as_ref();
        matches!(self.page, Page::Chat)
            && !covered
            && shown.is_some_and(|shown| shown.live.read(cx).has_table(place))
    }

    fn listen_to_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let wake = self.thread.wake();
        self.listening = Some(cx.spawn_in(window, async move |this, cx| {
            while wake.recv().await.is_ok() {
                let heard =
                    cx.update(|window, cx| this.update(cx, |chat, cx| chat.hear(window, cx)));
                if !matches!(heard, Ok(Ok(()))) {
                    break;
                }
            }
        }));
    }

    pub(crate) fn move_window(
        &mut self,
        detached: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.detached = detached;
        self.behind = false;
        self.close_picker(cx);
        if let Some(shown) = &mut self.shown
            && shown.window != window.window_handle()
        {
            shown.window = window.window_handle();
            shown._focused = cx.on_focus_in(&shown.focus, window, |_, _, cx| cx.emit(Focused));
            self.listen_to_thread(window, cx);
            self.tools.move_terminal(window, cx);
            self.needs_sync = true;
            self.hear(window, cx);
        }
        cx.notify();
    }

    // The sidebar can read a detached chat on every frame. Route child
    // events to the window that owns the composer, even after that read.
    fn subscribe_here<T: EventEmitter<E> + 'static, E: 'static>(
        cx: &mut Context<Self>,
        source: &Entity<T>,
        window: &Window,
        mut handler: impl FnMut(&mut Self, &Entity<T>, &E, &mut Window, &mut Context<Self>) + 'static,
    ) -> Subscription {
        let chat = cx.weak_entity();
        let initial = window.window_handle();
        App::subscribe(cx, source, move |source, event, cx| {
            let Some(chat) = chat.upgrade() else {
                return;
            };
            let owner = chat
                .read(cx)
                .shown
                .as_ref()
                .map_or(initial, |shown| shown.window);
            let _ = owner.update(cx, |_, window, cx| {
                chat.update(cx, |state, cx| handler(state, &source, event, window, cx));
            });
        })
    }

    fn build(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Shown {
        let message = self.thread.read(|t| t.record().draft_message());
        self.filled = Some(message.clone());
        let Message { text, pictures } = message;
        self.pictures.list = pictures;
        let end = text.len();
        let draft = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 5)
                .submit_on_enter(true)
                .placeholder(self.placeholder())
                .default_value(text)
        });
        draft.update(cx, |draft, cx| draft.set_selected_range(end..end, cx));
        Self::subscribe_here(
            cx,
            &draft,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter {
                    shift: false,
                    secondary,
                } if !(*secondary && this.keys.press_taken) && !this.form_pending() => {
                    this.submit(window, cx)
                }
                InputEvent::Change => this.draft_changed(cx),
                _ => {}
            },
        )
        .detach();
        cx.observe_global::<Catalog>(|chat, cx| {
            crate::models::share(chat.thread.engine(), cx);
            chat.check_send_settings(cx);
            chat.commands_changed(cx);
            if let Some(shown) = &chat.shown {
                shown.live.update(cx, |_, cx| cx.notify());
            }
            cx.notify();
        })
        .detach();
        cx.observe_global::<Plans>(|_, cx| cx.notify()).detach();
        cx.observe_global::<Zone>(|_, cx| cx.notify()).detach();
        let focus = cx.focus_handle();
        let focused = cx.on_focus_in(&focus, window, |_, _, cx| cx.emit(Focused));
        let _ = self.thread.desk(Action::OpenTranscript);
        let _ = self.thread.desk(Action::LookForRepository);
        self.look_at_folders(cx);
        self.asked = self.thread.read(RequestKey::current);
        self.moved_unseen = self.thread.moved_unheard();
        self.listen_to_thread(window, cx);
        let live = cx.new(|cx| Live::new(self.graph.clone(), cx));
        let this = cx.weak_entity();
        live.update(cx, |live, _| {
            live.message_menu = Some(Rc::new(move |message, menu, cx| {
                Self::message_menu(&this, message, menu, cx)
            }));
        });
        Self::subscribe_here(
            cx,
            &live,
            window,
            |_, _, link: &crate::shell::prompt_links::LocalThread, _, cx| cx.emit(link.clone()),
        )
        .detach();
        Self::subscribe_here(cx, &live, window, |chat, _, file: &OpenFile, window, cx| {
            chat.open_file(file.path.clone(), file.line, window, cx);
        })
        .detach();
        Self::subscribe_here(
            cx,
            &live,
            window,
            |chat, _, cite: &crate::live::Cite, window, cx| {
                chat.cite(&cite.0, window, cx);
            },
        )
        .detach();
        cx.subscribe(&live, |chat, live, _: &Look, cx| {
            if live.read(cx).visibility_changed(cx) {
                chat.needs_sync = true;
                cx.notify();
            }
            if !live.read(cx).finding() {
                return;
            }
            let session = chat.thread.read(|thread| thread.record().session.clone());
            live.update(cx, |live, cx| live.look(session, cx));
        })
        .detach();
        cx.observe_global::<TextSize>(|chat, _| {
            chat.resize_card();
            if let Page::TurnMap(map) = &chat.page {
                map.lines.remeasure();
            }
        })
        .detach();
        let map_reply = self
            .thread
            .read(turn_map::Reply::latest)
            .map(|reply| cx.new(|_| reply));
        Shown {
            window: window.window_handle(),
            _focused: focused,
            visuals: Default::default(),
            draft,
            live,
            focus,
            map_reply,
        }
    }

    /// The composer, if this chat has been on screen.
    pub(crate) fn draft_field(&self) -> Option<&Entity<TextareaState>> {
        self.shown.as_ref().map(|shown| &shown.draft)
    }

    /// The saved text until the composer is built from it.
    fn draft_value(&self, cx: &App) -> SharedString {
        match self.draft_field() {
            Some(draft) => draft.read(cx).value(),
            None => self.thread.read(|t| t.record().draft.clone()).into(),
        }
    }

    /// Everything that is in the composer.
    fn draft_message(&self, cx: &App) -> Message {
        match self.draft_field() {
            Some(draft) => Message {
                text: draft.read(cx).value().into(),
                pictures: self.pictures.list.clone(),
            },
            None => self.thread.read(|t| t.record().draft_message()),
        }
    }

    fn placeholder(&self) -> &'static str {
        match self.thread.request_id() {
            Some(_) if self.form_pending() => "Draft a follow-up…",
            Some(_) => "Or say what to do instead…",
            None => PLACEHOLDER,
        }
    }

    pub fn id(&self) -> &str {
        self.thread.id()
    }

    pub fn toggle_pin(&mut self, cx: &mut Context<Self>) {
        let _ = self.thread.desk(Action::TogglePin);
        self.follow_quiet(cx);
    }

    pub fn mark_read(&mut self, cx: &mut Context<Self>) {
        if self.thread.desk(Action::MarkRead) == Ok(Done::Yes) {
            cx.notify();
        }
    }

    pub(crate) fn vacant(&self) -> bool {
        !self.detached && self.thread.read(Thread::vacant) && !self.tools.in_use()
    }

    /// An empty new thread that shows its composer, ready for a prompt.
    pub fn can_reuse(&self) -> bool {
        self.vacant()
            && self.picker.is_none()
            && self.rename.is_none()
            && matches!(self.page, Page::Chat)
    }

    /// The user has not chosen anything here yet.
    pub fn untouched(&self) -> bool {
        self.can_reuse()
            && self.thread.read(|thread| {
                let record = thread.record();
                record.model.is_none() && record.effort.is_none()
            })
    }

    pub fn summary(&self) -> Summary<'static> {
        self.with_summary(|summary| summary.into_owned())
    }

    /// [`Chat::summary`] without copying its text, for what looks at every
    /// thread in each frame. `look` must not call back into the thread.
    pub fn with_summary<T>(&self, look: impl FnOnce(Summary<'_>) -> T) -> T {
        let groups = self.thread.engine().thread_groups_enabled();
        self.thread.read(|thread| {
            let mut summary = thread.summary();
            if !groups {
                summary.group = None;
            }
            summary.vacant &= !self.tools.in_use();
            summary.commands = matches!(self.tools.note, Some(Note::Running(_)));
            look(summary)
        })
    }

    /// Tells the thread whether something on screen could change where a prompt
    /// goes, so that none goes yet. Call it before an operation that can send.
    fn hold(&mut self) -> bool {
        let held = self.picker.is_some() || self.bringing() || !matches!(self.page, Page::Chat);
        let _ = self.thread.desk(Action::Hold(held));
        held
    }

    fn on_board(&self) -> bool {
        self.thread
            .read(|thread| thread.record().board_agent().is_some())
    }

    pub fn draft_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) -> FocusHandle {
        self.look_for_repository(cx);
        if let Some(picker) = &self.picker {
            match picker {
                Picker::Model(picker) => picker.read(cx).focus_handle(cx),
                Picker::Compare(review) => match review.picker_focus(cx) {
                    Some(focus) => focus,
                    None => self.draft(window, cx).focus_handle(cx),
                },
                Picker::Permissions(menu) | Picker::Thread(menu) => menu.focus_handle(cx),
            }
        } else if let Page::Loading(focus) = &self.page {
            focus.clone()
        } else if let Page::TurnMap(map) = &self.page {
            map.focus.clone()
        } else if let Page::Setup(form) = &self.page {
            form.name.focus_handle(cx)
        } else if let Some(name) = &self.rename {
            name.focus_handle(cx)
        } else if let Some(handle) = self.tool_focus(cx) {
            handle
        } else if self.on_board() {
            self.pane_focus(window, cx)
        } else {
            self.draft(window, cx).focus_handle(cx)
        }
    }

    fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.draft_focus(window, cx).focus(window, cx);
    }

    /// Back to the composer from something in it. A tool beside the chat has no
    /// part in that, and the next words must not go to its shell. Another page covers
    /// the composer, and the keys are for that one.
    pub(crate) fn focus_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.on_board()
            && self.beside()
            && self.picker.is_none()
            && matches!(self.page, Page::Chat)
        {
            self.draft(window, cx).focus_handle(cx).focus(window, cx);
        } else {
            self.focus(window, cx);
        }
    }

    pub fn shutdown(&mut self) {
        self.keep_rewriting();
        self.keep_comments();
        // The page holds files that go away with it.
        if matches!(self.page, Page::TurnMap(_)) {
            self.page = Page::Chat;
        }
        self.tools = Tools::default();
        self.listening = None;
        self.thread.close();
    }

    pub(crate) fn remember_group_member(&mut self, cx: &mut Context<Self>) {
        let _ = self.thread.desk(Action::Remember);
        self.follow_quiet(cx);
    }

    /// Copies the composer into the record, after a prompt that is still on its
    /// way. The file follows once typing pauses, or when the chat shuts down.
    fn keep_draft(&mut self, cx: &mut Context<Self>) {
        // From here on the record has what is on screen, and what is on its way.
        self.filled = None;
        let mut message = self.draft_message(cx);
        self.pictures.check_draft(&message);
        self.drafted_during_turn =
            !message.is_blank() && (self.drafted_during_turn || self.thread.can_queue());
        if let Some(outgoing) = &self.outgoing {
            message = outgoing.prompt.clone().then(message);
        }
        let kept = self.thread.desk(Action::KeepDraft(message));
        if kept != Ok(Done::Yes) {
            return;
        }
        self.draft_save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let _ = this.update(cx, |chat, cx| {
                let _ = chat.thread.desk(Action::SaveIfDirty);
                chat.follow_quiet(cx);
            });
        }));
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let _ = self.thread.desk(Action::Save);
        self.follow_quiet(cx);
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Dismissing the completion menu must not turn a local command
        // into a denial, a queued follow-up or a message to a provider.
        // The open comparison holds the draft until the user confirms both runs.
        if self.on_board() || self.hold() || self.local_command(window, cx) {
            return;
        }
        if !self.run_models.is_empty() {
            self.submit_runs(window, cx);
            return;
        }
        if let Some(request) = self.replying_to(cx) {
            // An answer takes no pictures, but it can name a file that is still written.
            if self.waits_for_text() {
                return;
            }
            return self.answer(&request, requests::Verdict::Deny, window, cx);
        }
        if self.waits_for_pictures(Action::Submit, cx) {
            return;
        }
        let sent = self.send_draft(window, cx, Action::Submit);
        // Some refusals leave words for the user, which have to be drawn.
        if matches!(sent, Err(Refusal::Failed(_))) {
            cx.notify();
        }
    }

    /// Hands what is in the composer to the thread, once the screen knows which of
    /// it the agent already has.
    fn send_draft(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        send: impl Fn(Message) -> Action,
    ) -> Acted {
        let retry = self.thread.read(|thread| thread.comparison_pin().cloned());
        loop {
            let field = self.draft(window, cx);
            let prompt = self.draft_message(cx);
            self.expect_same_models(cx);
            let action = send(prompt.clone());
            let comparison = match &action {
                Action::SubmitComparison { message, .. }
                | Action::SubmitWorktree { message, .. }
                | Action::Submit(message)
                    if *message != prompt =>
                {
                    return Err(Refusal::Outdated);
                }
                Action::SubmitIdle(idle) if *idle.message() != prompt => {
                    return Err(Refusal::Outdated);
                }
                Action::SubmitComparison { .. } => true,
                Action::Submit(_) if retry.is_some() => {
                    if self
                        .thread
                        .read(|thread| thread.comparison_pin() != retry.as_ref())
                    {
                        return Err(Refusal::Outdated);
                    }
                    true
                }
                _ => false,
            };
            let sent = self.thread.desk_if_heard(action);
            if matches!(sent, Some(Ok(_))) {
                field.update(cx, |field, cx| field.set_value("", window, cx));
                self.pictures.leave();
                let before = self.outgoing.take();
                self.outgoing = Some(resend::Outgoing::new(prompt, before, comparison, cx));
            }
            self.hear(window, cx);
            if let Some(sent) = sent {
                if sent.is_ok() {
                    self.keep_draft(cx);
                }
                return sent;
            }
        }
    }

    /// An action that reads the model lists reads the engine's copy, which
    /// [`crate::models::share`] keeps the same as the screen's. The tests check
    /// that they are the same whenever such an action is made.
    fn expect_same_models(&self, _cx: &App) {
        #[cfg(test)]
        assert!(
            **_cx.global::<Catalog>() == self.thread.engine().models(),
            "the engine's model lists are not the screen's"
        );
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.stopped = Some(self.finished_turns().0);
        let _ = self.thread.desk(Action::Stop);
        self.follow_quiet(cx);
    }

    /// Takes the words out of the composer. Pictures only ever go with a prompt.
    fn clear_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(draft) = self.draft_field() {
            draft.update(cx, |draft, cx| draft.set_value("", window, cx));
            // That emits no change event.
            self.keep_draft(cx);
        }
    }

    /// For operations that only change and save the thread.
    fn follow_quiet(&mut self, cx: &mut Context<Self>) {
        self.check_send_settings(cx);
        if self.thread.take_changed() {
            cx.emit(Changed);
            cx.notify();
        }
    }

    /// The composer shows the draft that was on disk. If the host has a newer one, which it
    /// couldn't save, that is the one to go on with, until the user has typed here.
    fn fill_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(filled) = &self.filled else {
            return;
        };
        let newer = self.thread.read(|t| t.record().draft_message());
        if newer == *filled {
            return;
        }
        if self.draft_message(cx) == *filled {
            let field = self.draft(window, cx);
            field.update(cx, |field, cx| {
                let end = newer.text.len();
                field.set_value(newer.text.clone(), window, cx);
                field.set_selected_range(end..end, cx);
            });
            self.pictures.list.clone_from(&newer.pictures);
            self.filled = Some(newer);
            cx.notify();
        } else {
            self.filled = None;
        }
    }

    /// Takes what happened to the thread since last time and does the screen's
    /// part. Call it after every operation that can send, or move the thread to
    /// another folder. The engine calls it for what the agent says.
    fn hear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Asked first, so that whatever ended the wait is in the news.
        let over = !self.thread.busy();
        self.fill_again(window, cx);
        let news = self.thread.take_news();
        if news.is_empty() {
            if over {
                self.take_back(window, cx);
            }
            return;
        }
        if news.changed || !matches!(news.heard, Heard::Text(_)) || !news.notices.is_empty() {
            self.refresh_reply(window, cx);
        }
        // A frame is on its way already, or this chat isn't on screen.
        let waiting = self.needs_sync && !self.unsent();
        self.hold();
        self.left_while_rewriting(window, cx);
        self.follow_reply(cx);
        if news.changed {
            self.sync_settlement(false, cx);
            cx.emit(Changed);
            cx.notify();
        }
        for notice in news.notices {
            match notice {
                Notice::Taken { queued } => {
                    self.mentions = Default::default();
                    if queued {
                        match self.outgoing.take() {
                            Some(queued) => self.outgoing = queued.before.map(|before| *before),
                            // A decline can join the queue too, and it is still in the composer.
                            None => self.clear_draft(window, cx),
                        }
                        self.track_reply(cx);
                        cx.notify();
                    } else {
                        self.show_end(cx);
                    }
                }
                Notice::Sent(prompt) => {
                    if self.outgoing.take_if(|out| out.prompt == prompt).is_some() {
                        crate::shell::generation::title_for(&self.thread, &prompt.text, cx);
                        self.keep_draft(cx);
                    } else if self.draft_message(cx) == prompt {
                        self.pictures.leave();
                        self.clear_draft(window, cx);
                    }
                }
                Notice::Declined(message) => {
                    let said = globe_engine::thread::said_against(&message);
                    if said == Some(self.draft_value(cx).trim()) {
                        self.clear_draft(window, cx);
                    }
                }
                // What it says is not news, so nothing in it arrives on screen.
                Notice::Opened => {
                    self.needs_sync = true;
                    cx.notify();
                }
                Notice::Moved => {
                    self.leave_folder(window, cx);
                    // A saved Setup command could change the files before the agent sees them.
                    if !self.outgoing.as_ref().is_some_and(|out| out.comparison)
                        && self.thread.read(|thread| thread.comparison_pin().is_none())
                    {
                        self.set_up_worktree(window, cx);
                    }
                }
                Notice::Ready(cwd) => {
                    if let Some(opening) = self.opening.take() {
                        self.ready(cwd, opening, window, cx);
                    }
                }
            }
        }
        if over {
            self.take_back(window, cx);
        }
        let request = self.thread.read(RequestKey::current);
        if self
            .form()
            .is_some_and(|form| !self.thread.read(|thread| form.current(thread)))
        {
            if self.form_focused(window, cx) {
                self.focus_draft(window, cx);
            }
            self.card = None;
            self.at = Default::default();
            self.choices.clear();
        }
        if self.asked != request {
            if self.asked.is_some() {
                self.keys.request_left = Some(cx.background_executor().now());
            }
            // A render can prepare this request before its notification arrives.
            // Keep that card's selections and the first question with choices.
            if self
                .card
                .as_ref()
                .is_none_or(|card| Some(&card.request) != request.as_ref())
            {
                self.choices.clear();
                self.at = Default::default();
            }
            self.asked = request;
            let hint = self.placeholder();
            if let Some(draft) = self.draft_field() {
                draft.update(cx, |draft, cx| draft.set_placeholder(hint, window, cx));
            }
        }
        self.track_reply(cx);
        // Streamed text changes one row, and that row draws itself.
        let block = match news.heard {
            Heard::Nothing => return,
            Heard::Text(block) => Some(block),
            Heard::More => None,
        };
        let now = cx.background_executor().now();
        if let Some(block) = block {
            if waiting {
                self.unshown.get_or_insert(now);
                return;
            }
            let session = self.thread.read(|thread| thread.record().session.clone());
            if self.shown.as_ref().is_some_and(|shown| {
                shown
                    .live
                    .update(cx, |live, cx| live.stream(&session, block, cx))
            }) {
                return;
            }
        }
        self.needs_sync = true;
        self.unshown.get_or_insert(now);
        cx.notify();
    }

    fn unsent(&self) -> bool {
        self.thread.read(|thread| thread.record().unsent())
    }

    pub fn start_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_conversation();
        let name = self
            .thread
            .read(|thread| thread.record().heading().into_owned());
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        Self::subscribe_here(cx, &input, window, |this, _, event: &InputEvent, w, cx| {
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
            // Saved unchanged, a draft keeps going by its first words.
            let shown = self
                .thread
                .read(|thread| thread.record().heading().into_owned());
            if name.trim() != shown.trim() {
                let _ = self.thread.desk(Action::Rename(name.to_string()));
                self.follow_quiet(cx);
            }
        }
        self.focus_draft(window, cx);
        cx.notify();
    }

    pub fn toggle_settled(&mut self, cx: &mut Context<Self>) {
        if self.organize(Action::ToggleSettled, cx) {
            self.sync_settlement(true, cx);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
