use crate::{
    computer::{self, Computer},
    graph::Graph,
    history::Record,
    live::{AtTop, Live},
    model_picker::ModelPicker,
    models::{self, Model, engine::Catalog},
};
use globe_core::session::RequestId;
use globe_engine::{
    engine::{Engine, Heard, Look, Notice, ThreadHandle},
    thread::{Acted, Action, Done, Refusal, Thread},
};
use gpui::{prelude::*, *};
use gpui_component::{
    input::{InputEvent, InputState, TextareaState},
    menu::PopupMenu,
};
use std::time::{Duration, Instant};

mod checkout;
mod composer;
mod elsewhere;
mod mentions;
mod permissions;
mod queue;
mod requests;
pub(crate) mod scratch;
mod selection;
use checkout::Page;
mod tools;
mod view;
pub(crate) use globe_engine::thread::{State, Summary};
pub(crate) use tools::Tool;
use tools::{Opening, Tools};

const PLACEHOLDER: &str = "Ask the agent, or type @ to add a file";
/// The files of another computer aren't here to choose from.
const PLACEHOLDER_ELSEWHERE: &str = "Ask the agent";

/// What every chat of a space gets from it.
#[derive(Clone)]
pub(crate) struct Home {
    pub environment: Entity<crate::environment::Environment>,
    pub graph: Entity<Graph>,
    /// Where the space is, unless it is on this computer.
    pub computer: Option<Entity<Computer>>,
}

pub(crate) struct Changed;
impl EventEmitter<Changed> for Chat {}

/// The user settled this chat, so the shell can move on to the next one.
pub(crate) struct Settled;
impl EventEmitter<Settled> for Chat {}

/// The user moved into this chat's pane.
pub(crate) struct Focused;
impl EventEmitter<Focused> for Chat {}

/// The color of each state, wherever a thread is listed.
pub(crate) fn color(state: State) -> u32 {
    match state {
        State::Preparing(_) => 0xc8bafb,
        State::Running => 0x9ed6ff,
        State::Waiting => 0xffcc81,
        State::Stopping => 0xf4c779,
        State::Error | State::Failed => 0xffaca9,
        State::Stopped => 0xc7c3d1,
        State::Done => 0xa9e3c1,
        State::Draft => 0xff9d4d,
        State::New => 0xcecad9,
    }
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

/// A thread on screen. The engine owns it and runs its agent. Everything the shell can read about one is in
/// [`Chat::summary`]. The shell redraws when that changes, so [`Chat`] keeps its
/// own accessors private: a fact that isn't there would go stale in the sidebar.
pub(crate) struct Chat {
    thread: ThreadHandle,
    /// Hears from the engine once the chat is on screen.
    listening: Option<Task<()>>,
    mentions: mentions::Mentions,
    picker: Option<Picker>,
    page: Page,
    /// What to open once the thread's folder is ready.
    opening: Option<Opening>,
    tools: Tools,
    environment: Entity<crate::environment::Environment>,
    /// The graph of the space, which a waiting reply shows small.
    graph: Entity<Graph>,
    /// Where the thread is, unless it is on this computer.
    computer: Option<Entity<Computer>>,
    /// The other computer no longer has the thread. What was read stays.
    lost: bool,
    /// Held while the chat is on screen. A copy is only kept up to date then.
    look: Option<Look>,
    choices: Vec<Vec<String>>,
    /// The request the choices belong to.
    asked: Option<RequestId>,
    /// The request on screen when the draft was last blank.
    reply_to: Option<RequestId>,
    needs_sync: bool,
    /// When the oldest event came that the transcript has not shown.
    unshown: Option<Instant>,
    shown: Option<Shown>,
    draft_save: Option<Task<()>>,
    rename: Option<Entity<InputState>>,
}

impl Chat {
    #[cfg(test)]
    pub fn new(record: Record, archive: Option<crate::archive::Archive>, cx: &mut App) -> Self {
        let home = Home {
            environment: cx.new(|_| Default::default()),
            graph: cx.new(|_| Graph::new(crate::theme::Theme::for_space(0))),
            computer: None,
        };
        let engine = Engine::with_archive(archive);
        crate::models::share(&engine, cx);
        Self::with_default(&engine, record, Model::default(), home)
    }

    /// Runs for every saved thread at launch. It takes no context, so that it
    /// can't create or observe anything. That belongs in [`Shown`].
    pub fn with_default(engine: &Engine, record: Record, default_model: Model, home: Home) -> Self {
        let Home {
            environment,
            graph,
            computer,
        } = home;
        Self {
            thread: engine.adopt(record, default_model),
            listening: None,
            mentions: Default::default(),
            picker: None,
            page: Page::Chat,
            opening: None,
            tools: Tools::default(),
            environment,
            graph,
            computer,
            lost: false,
            look: None,
            choices: Vec::new(),
            asked: None,
            reply_to: None,
            needs_sync: true,
            unshown: None,
            shown: None,
            draft_save: None,
            rename: None,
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
        if let Some(computer) = &self.computer {
            // The draft has the text that came back, so it must not come twice.
            self.thread.take_news();
            cx.observe(computer, |chat, _, cx| chat.models_changed(cx))
                .detach();
        }
        let text = self.thread.read(|thread| thread.record().draft.clone());
        let end = text.len();
        let draft = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 5)
                .submit_on_enter(true)
                .placeholder(self.placeholder())
                .default_value(text)
        });
        draft.update(cx, |draft, cx| draft.set_selected_range(end..end, cx));
        cx.subscribe_in(&draft, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                this.submit(window, cx);
            } else if matches!(event, InputEvent::Change) {
                this.draft_changed(cx);
            }
        })
        .detach();
        if self.computer.is_none() {
            cx.observe_global::<models::Catalog>(|chat, cx| {
                models::share(chat.thread.engine(), cx);
                chat.models_changed(cx);
            })
            .detach();
        }
        let live = cx.new(|cx| Live::new(self.graph.clone(), cx).of(self.computer.clone()));
        cx.subscribe(&live, |chat, _, _: &AtTop, _| {
            chat.thread.load_earlier();
        })
        .detach();
        let focus = cx.focus_handle();
        cx.on_focus_in(&focus, window, |_, _, cx| cx.emit(Focused))
            .detach();
        let _ = self.thread.desk(Action::LookForRepository);
        self.asked = self.thread.request_id();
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
        Shown { draft, live, focus }
    }

    fn models_changed(&mut self, cx: &mut Context<Self>) {
        if let Some(shown) = &self.shown {
            shown.live.update(cx, |_, cx| cx.notify());
        }
        cx.notify();
    }

    /// The models that this chat's agent can use.
    fn catalog<'a>(&self, cx: &'a App) -> &'a Catalog {
        computer::catalog(self.computer.as_ref(), cx)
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
        match self.thread.request_id() {
            Some(_) => "Or say what to do instead…",
            None if self.computer.is_some() => PLACEHOLDER_ELSEWHERE,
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
        // What is on screen may be old, and the reply that is new not there yet.
        if self.thread.read(Thread::current) && self.thread.desk(Action::MarkRead) == Ok(Done::Yes)
        {
            cx.notify();
        }
    }

    fn vacant(&self) -> bool {
        self.thread.read(Thread::vacant) && !self.tools.in_use()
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
                record.model.is_none()
                    && record.effort.is_none()
                    && record.permissions == Default::default()
            })
    }

    pub fn summary(&self) -> Summary<'static> {
        self.with_summary(|summary| summary.into_owned())
    }

    /// [`Chat::summary`] without copying its text, for what looks at every
    /// thread in each frame. `look` must not call back into the thread.
    pub fn with_summary<T>(&self, look: impl FnOnce(Summary<'_>) -> T) -> T {
        self.thread.read(|thread| {
            let mut summary = thread.summary();
            summary.vacant &= !self.tools.in_use();
            look(summary)
        })
    }

    /// Tells the thread whether something on screen could change where a prompt
    /// goes, so that none goes yet. Call it before an operation that can send.
    fn hold(&mut self) -> bool {
        let held = self.picker.is_some() || !matches!(self.page, Page::Chat);
        let _ = self.thread.desk(Action::Hold(held));
        held
    }

    pub fn draft_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) -> FocusHandle {
        self.look_for_repository(cx);
        if let Some(picker) = &self.picker {
            match picker {
                Picker::Model(picker) => picker.read(cx).focus_handle(cx),
                Picker::Permissions(menu) => menu.focus_handle(cx),
            }
        } else if let Page::Loading(focus) = &self.page {
            focus.clone()
        } else if let Page::Review(review) = &self.page {
            review.read(cx).focus_handle(cx)
        } else if let Page::Setup(form) = &self.page {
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
        if !self.thread.archived() || self.rename.is_some() {
            self.draft_focus(window, cx).focus(window, cx);
        }
    }

    pub fn shutdown(&mut self) {
        self.tools = Tools::default();
        self.listening = None;
        self.thread.close();
    }

    pub(crate) fn remember_group_member(&mut self, cx: &mut Context<Self>) {
        let _ = self.thread.desk(Action::Remember);
        self.follow_quiet(cx);
    }

    /// Copies the composer into the record until the first prompt is sent. The
    /// file follows once typing pauses, or when the chat shuts down. A thread on
    /// another computer keeps its draft always, because a later prompt can fail
    /// to get there.
    fn keep_draft(&mut self, cx: &mut Context<Self>) {
        let kept = self.computer.is_some() || self.unsent();
        let Some(draft) = self.draft_field().filter(|_| kept) else {
            return;
        };
        let value = draft.read(cx).value();
        let _ = self.thread.desk(Action::KeepDraft(value.to_string()));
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
        if !self.hold()
            && !self.thread.archived()
            && let Some(request) = self.replying_to(cx)
        {
            return self.answer(&request, false, window, cx);
        }
        let sent = self.send_draft(window, cx, Action::Submit);
        // Some refusals leave words for the user, which have to be drawn.
        if matches!(sent, Err(Refusal::Failed(_))) {
            cx.notify();
        }
    }

    /// Hands the composer's text to the thread, once the screen knows which of
    /// it the agent already has.
    fn send_draft(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        send: fn(String) -> Action,
    ) -> Acted {
        loop {
            let text = self.draft(window, cx).read(cx).value();
            self.expect_same_models(cx);
            let sent = self.thread.desk_if_heard(send(text.to_string()));
            self.hear(window, cx);
            if let Some(sent) = sent {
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
            // The lists of another computer come over its feed, a moment later.
            self.computer.is_some() || *self.catalog(_cx) == self.thread.engine().models(),
            "the engine's model lists are not the screen's"
        );
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        let _ = self.thread.desk(Action::Stop);
        self.follow_quiet(cx);
    }

    fn clear_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(draft) = self.draft_field() {
            draft.update(cx, |draft, cx| draft.set_value("", window, cx));
        }
        if self.computer.is_some() {
            self.keep_draft(cx);
        }
    }

    /// For operations that only change and save the thread.
    fn follow_quiet(&mut self, cx: &mut Context<Self>) {
        if self.thread.take_changed() {
            cx.emit(Changed);
            cx.notify();
        }
    }

    /// Takes what happened to the thread since last time and does the screen's
    /// part. Call it after every operation that can send, or move the thread to
    /// another folder. The engine calls it for what the agent says.
    fn hear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let news = self.thread.take_news();
        if news.is_empty() {
            return;
        }
        // A frame is on its way already, or this chat isn't on screen.
        let waiting = self.needs_sync && !self.unsent();
        self.hold();
        if news.changed {
            if self.thread.archived() {
                // Another device did it. It ends the same as from this window.
                self.tools = Tools::default();
            }
            cx.emit(Changed);
            cx.notify();
        }
        for notice in news.notices {
            match notice {
                Notice::Taken { queued } => {
                    self.mentions = Default::default();
                    if queued {
                        self.clear_draft(window, cx);
                        self.track_reply(cx);
                        cx.notify();
                    }
                }
                Notice::Sent(text) => {
                    if self.draft_value(cx).as_ref() == text {
                        self.clear_draft(window, cx);
                    }
                }
                Notice::Declined(message) => {
                    if message == globe_engine::thread::denial(&self.draft_value(cx)) {
                        self.clear_draft(window, cx);
                    }
                }
                Notice::Moved => self.leave_folder(window, cx),
                Notice::Ready(cwd) => {
                    if let Some(opening) = self.opening.take() {
                        self.ready(cwd, opening, window, cx);
                    }
                }
            }
        }
        for text in news.returned {
            self.take_back(&text, window, cx);
        }
        let request = self.thread.request_id();
        if self.asked != request {
            self.asked = request;
            self.choices.clear();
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
        let title = self.thread.read(|thread| thread.record().title.clone());
        let input = cx.new(|cx| InputState::new(window, cx).default_value(title));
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
            let _ = self.thread.desk(Action::Rename(name.to_string()));
            self.follow_quiet(cx);
        }
        self.focus(window, cx);
        cx.notify();
    }

    pub fn toggle_archive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.thread.desk(Action::ToggleArchive).is_err() {
            return;
        }
        self.tools = Tools::default();
        self.follow_quiet(cx);
        self.focus(window, cx);
    }

    pub(crate) fn can_settle(&self) -> bool {
        self.thread.read(Thread::can_settle) && self.allows(&Action::ToggleSettled)
    }

    pub fn toggle_settled(&mut self, cx: &mut Context<Self>) {
        if self.thread.desk(Action::ToggleSettled).is_err() {
            return;
        }
        self.follow_quiet(cx);
        if self.thread.settled() {
            cx.emit(Settled);
        }
    }

    /// Settles a chat that has been idle. Returns whether it did, because only
    /// the shell knows if the thread's row is on screen.
    pub fn settle_if_idle(&mut self, now_ms: u64, cx: &App) -> bool {
        let composing = self
            .draft_field()
            .is_some_and(|draft| !draft.read(cx).value().trim().is_empty());
        let in_use = composing || self.tools.in_use();
        // Most don't, and asking the engine takes a moment for each.
        let settle = Action::SettleIfIdle { now_ms, in_use };
        self.thread
            .read(|thread| thread.would_settle(now_ms, in_use))
            && self.thread.desk(settle) == Ok(Done::Yes)
    }
}

#[cfg(test)]
mod tests;
