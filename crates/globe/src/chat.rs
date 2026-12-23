use crate::{
    archive::Archive,
    graph::Graph,
    history::Record,
    live::Live,
    model_picker::ModelPicker,
    models::{Catalog, Model},
};
use globe_core::{runtime::Update, session::RequestId};
use globe_engine::thread::{Effect, Refusal, Thread};
use gpui::{prelude::*, *};
use gpui_component::{
    input::{InputEvent, InputState, TextareaState},
    menu::PopupMenu,
};
use std::time::{Duration, Instant};

mod checkout;
mod composer;
mod mentions;
mod permissions;
mod queue;
mod requests;
mod selection;
use checkout::Page;
mod tools;
mod view;
pub(crate) use globe_engine::thread::{State, Summary};
pub(crate) use tools::Tool;
use tools::{Opening, Tools};

const PLACEHOLDER: &str = "Ask the agent, or type @ to add a file";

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

/// A [`Thread`] on screen. Everything the shell can read about one is in
/// [`Chat::summary`]. The shell redraws when that changes, so [`Chat`] keeps its
/// own accessors private: a fact that isn't there would go stale in the sidebar.
pub(crate) struct Chat {
    thread: Thread,
    /// Hands the thread what its agent says.
    pump: Option<Task<()>>,
    mentions: mentions::Mentions,
    picker: Option<Picker>,
    page: Page,
    /// What to open once the thread's folder is ready.
    opening: Option<Opening>,
    tools: Tools,
    environment: Entity<crate::environment::Environment>,
    /// The graph of the space, which a waiting reply shows small.
    graph: Entity<Graph>,
    choices: Vec<Vec<String>>,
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
            thread: Thread::new(record, archive, default_model),
            pump: None,
            mentions: Default::default(),
            picker: None,
            page: Page::Chat,
            opening: None,
            tools: Tools::default(),
            environment,
            graph,
            choices: Vec::new(),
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
        let draft = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 5)
                .submit_on_enter(true)
                .placeholder(self.placeholder())
                .default_value(self.thread.record().draft.clone())
        });
        let end = self.thread.record().draft.len();
        draft.update(cx, |draft, cx| draft.set_selected_range(end..end, cx));
        cx.subscribe_in(&draft, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                this.submit(window, cx);
            } else if matches!(event, InputEvent::Change) {
                this.draft_changed(cx);
            }
        })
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
        self.thread.look_for_repository();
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
        match self.thread.request_id() {
            Some(_) => "Or say what to do instead…",
            None => PLACEHOLDER,
        }
    }

    pub fn id(&self) -> &str {
        self.thread.id()
    }

    pub fn toggle_pin(&mut self, cx: &mut Context<Self>) {
        let _ = self.thread.toggle_pin();
        self.follow_quiet(cx);
    }

    pub fn mark_read(&mut self, cx: &mut Context<Self>) {
        if self.thread.mark_read() {
            cx.notify();
        }
    }

    fn vacant(&self) -> bool {
        self.thread.vacant() && !self.tools.in_use()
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
        let record = self.thread.record();
        self.can_reuse()
            && record.model.is_none()
            && record.effort.is_none()
            && record.permissions == Default::default()
    }

    pub fn summary(&self) -> Summary<'_> {
        let mut summary = self.thread.summary();
        summary.vacant &= !self.tools.in_use();
        summary
    }

    /// Tells the thread whether something on screen could change where a prompt
    /// goes, so that none goes yet. Call it before an operation that can send.
    fn hold(&mut self) -> bool {
        let held = self.picker.is_some() || !matches!(self.page, Page::Chat);
        self.thread.set_held(held);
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
        // It stops reading before the thread takes what is left.
        self.pump = None;
        self.thread.shutdown();
    }

    pub(crate) fn remember_group_member(&mut self, cx: &mut Context<Self>) {
        self.thread.remember();
        self.follow_quiet(cx);
    }

    /// Copies the composer into the record until the first prompt is sent. The
    /// file follows once typing pauses, or when the chat shuts down.
    fn keep_draft(&mut self, cx: &mut Context<Self>) {
        let unsent = self.thread.record().unsent();
        let Some(draft) = self.draft_field().filter(|_| unsent) else {
            return;
        };
        let value = draft.read(cx).value();
        self.thread.keep_draft(&value);
        self.draft_save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let _ = this.update(cx, |chat, cx| {
                chat.thread.save_if_dirty();
                chat.follow_quiet(cx);
            });
        }));
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        self.thread.save();
        self.follow_quiet(cx);
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.draft(window, cx).read(cx).value();
        if !self.hold()
            && !self.thread.archived()
            && let Some(request) = self.replying_to(cx)
        {
            return self.answer(&request, false, window, cx);
        }
        let sent = self.thread.submit(cx.global::<Catalog>(), &text);
        self.follow(window, cx);
        // Some refusals leave words for the user, which have to be drawn.
        if matches!(sent, Err(Refusal::Failed(_))) {
            cx.notify();
        }
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        let _ = self.thread.stop();
        self.follow_quiet(cx);
    }

    fn clear_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(draft) = self.draft_field() {
            draft.update(cx, |draft, cx| draft.set_value("", window, cx));
        }
    }

    /// Carries out the effects that need no window, and returns the others.
    fn note(&mut self, effect: Effect, cx: &mut Context<Self>) -> Option<Effect> {
        match effect {
            Effect::Changed => {
                cx.emit(Changed);
                cx.notify();
            }
            Effect::Save(reply) => cx
                .spawn(async move |this, cx| {
                    let saved = matches!(reply.recv().await, Ok(Ok(())));
                    let _ = this.update(cx, |chat, cx| {
                        chat.thread.saved(saved);
                        chat.follow_quiet(cx);
                    });
                })
                .detach(),
            effect => return Some(effect),
        }
        None
    }

    /// For operations that only change and save the thread.
    fn follow_quiet(&mut self, cx: &mut Context<Self>) {
        for effect in self.thread.take_effects() {
            let rest = self.note(effect, cx);
            debug_assert!(rest.is_none(), "this effect needs a window");
        }
    }

    /// Carries out what the thread asks for. Call it after every operation that
    /// can send, or move the thread to another folder.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for effect in self.thread.take_effects() {
            let Some(effect) = self.note(effect, cx) else {
                continue;
            };
            match effect {
                Effect::Taken { queued } => {
                    self.mentions = Default::default();
                    if queued {
                        self.clear_draft(window, cx);
                        self.track_reply(cx);
                        cx.notify();
                    }
                }
                Effect::Sent(text) => {
                    if self.draft_value(cx).as_ref() == text {
                        self.clear_draft(window, cx);
                    }
                }
                Effect::Declined(message) => {
                    if message == globe_engine::thread::denial(&self.draft_value(cx)) {
                        self.clear_draft(window, cx);
                    }
                }
                Effect::Agent(id, updates) => self.pump(id, updates, window, cx),
                Effect::Check(workspace) => cx
                    .spawn_in(window, async move |this, cx| {
                        let result = cx.background_spawn(async move { workspace.check() }).await;
                        let _ = cx.update(|window, cx| {
                            this.update(cx, |chat, cx| {
                                chat.thread.checked(cx.global::<Catalog>(), result);
                                chat.follow(window, cx);
                            })
                        });
                    })
                    .detach(),
                Effect::Create(reply) => cx
                    .spawn_in(window, async move |this, cx| {
                        let result = reply
                            .recv()
                            .await
                            .unwrap_or_else(|_| Err("Worktree setup stopped.".into()));
                        let _ = cx.update(|window, cx| {
                            this.update(cx, |chat, cx| {
                                chat.thread.created(result);
                                chat.follow(window, cx);
                            })
                        });
                    })
                    .detach(),
                Effect::Moved => self.leave_folder(window, cx),
                Effect::Ready(cwd) => {
                    if let Some(opening) = self.opening.take() {
                        self.ready(cwd, opening, window, cx);
                    }
                }
                Effect::Changed | Effect::Save(_) => {}
            }
        }
    }

    /// Reads the agent a frame's worth at a time, while the thread still runs it.
    fn pump(
        &mut self,
        id: u64,
        updates: async_channel::Receiver<Update>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pump = Some(cx.spawn_in(window, async move |this, cx| {
            while let Ok(first) = updates.recv().await {
                let batch = std::iter::once(first)
                    .chain(std::iter::from_fn(|| updates.try_recv().ok()))
                    .take(2048);
                let current = cx.update(|window, cx| {
                    this.update(cx, |chat, cx| {
                        let current = chat.thread.agent() == Some(id);
                        if current {
                            chat.receive(batch, window, cx);
                        }
                        current
                    })
                });
                if !matches!(current, Ok(Ok(true))) {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(12))
                    .await;
            }
        }));
    }

    fn receive(
        &mut self,
        updates: impl Iterator<Item = Update>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A frame is on its way already, or this chat isn't on screen.
        let waiting = self.needs_sync && !self.thread.record().session.turns().is_empty();
        let old_request = self.thread.request_id();
        self.hold();
        let streamed = self.thread.receive(cx.global::<Catalog>(), updates);
        self.follow(window, cx);
        if old_request != self.thread.request_id() {
            self.choices.clear();
            let hint = self.placeholder();
            if let Some(draft) = self.draft_field() {
                draft.update(cx, |draft, cx| draft.set_placeholder(hint, window, cx));
            }
        }
        self.track_reply(cx);
        let now = cx.background_executor().now();
        // Streamed text changes one row, and that row draws itself.
        if let Some(block) = streamed {
            if waiting {
                self.unshown.get_or_insert(now);
                return;
            }
            let session = &self.thread.record().session;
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
        let title = self.thread.record().title.clone();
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
            let _ = self.thread.rename(&name);
            self.follow_quiet(cx);
        }
        self.focus(window, cx);
        cx.notify();
    }

    pub fn toggle_archive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.thread.toggle_archive().is_err() {
            return;
        }
        self.tools = Tools::default();
        self.follow_quiet(cx);
        self.focus(window, cx);
    }

    pub fn toggle_settled(&mut self, cx: &mut Context<Self>) {
        if self.thread.toggle_settled().is_err() {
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
        self.thread
            .settle_if_idle(now_ms, composing || self.tools.in_use())
    }
}

#[cfg(test)]
mod tests;
