//! An authenticated T3 environment owns its paths, sessions and provider policy.
//! Its views never create a local Chat, run Git or interpret a remote path locally.
use super::Shell;
use crate::{live::ConnectedTranscript, split_diff::Mode};
use gpui::{prelude::*, *};
use gpui_component::input::{InputEvent, InputState, TextareaState};
use std::{collections::HashMap, sync::Arc, time::Duration};
use t3_client::{
    Command, Config, Connection, Event, ModelSelection, Project, Thread, ThreadSummary,
};

#[cfg(test)]
mod activity_tests;
mod catalog;
mod copy;
mod drafts;
mod editor;
mod environments;
mod files;
#[cfg(test)]
mod fixture;
mod images;
pub(super) mod inspect;
mod issues;
mod management;
mod prompt;
mod questions;
mod queue;
mod recovery;
mod repository;
mod routes;
mod terminal;
mod view;

actions!(globe, [SwitchEnvironment]);

pub(super) use environments::{ServerPlace, Servers};
pub(crate) use routes::SavedRoutes;

impl crate::press::Subject for t3_client::SteeringTarget {}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
enum Target {
    New(String),
    Thread(String),
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
enum Login {
    Pairing,
    #[default]
    Bearer,
}

#[derive(Default)]
struct Draft {
    text: SharedString,
    images: Vec<images::Photo>,
    recovery: images::Recovery,
    choice: Option<DraftChoice>,
}

struct DraftChoice {
    plan: bool,
    model: Option<ModelSelection>,
    workspace: t3_client::Workspace,
}

enum Pending {
    Prompt(drafts::Key, SharedString),
    Action(String),
    QueueEdit(String),
    Manage(String, t3_client::ThreadChange),
}

struct Link {
    client: Connection,
    _reader: Task<()>,
}

pub(super) struct Server {
    peers: Vec<WeakEntity<Server>>,
    ssh: Option<super::ssh::Lease>,
    routes: routes::Routes,
    choosing_server: bool,
    background: bool,
    endpoint: Entity<InputState>,
    credential: Entity<InputState>,
    login: Login,
    link: Option<Link>,
    config: Option<Config>,
    shell: Option<t3_client::Shell>,
    management: management::View,
    repository: Option<repository::Repository>,
    selected: Option<Target>,
    detail: Option<Thread>,
    detail_error: Option<t3_client::Error>,
    form: Option<questions::Form>,
    form_id: usize,
    transcript: Entity<ConnectedTranscript>,
    panel: inspect::Panel,
    editor: Option<editor::Document>,
    diff_focus: FocusHandle,
    diff_mode: Mode,
    terminals: HashMap<String, terminal::Session>,
    search: Entity<InputState>,
    filtered: Vec<Arc<ThreadSummary>>,
    draft: Entity<TextareaState>,
    draft_project: Option<String>,
    drafts: HashMap<drafts::Key, Draft>,
    preferences: Option<std::path::PathBuf>,
    store: Option<drafts::Store>,
    images: Vec<images::Photo>,
    recovery: images::Recovery,
    preparing: Option<uuid::Uuid>,
    plan: bool,
    steer: Option<t3_client::SteeringTarget>,
    queue_edit: Option<queue::Edit>,
    workspace: t3_client::Workspace,
    model: Option<ModelSelection>,
    picking_model: bool,
    catalog: catalog::Catalog,
    choosing_project: bool,
    copy_reply: Option<async_channel::Sender<Result<String, t3_client::Error>>>,
    copy_review:
        Option<async_channel::Sender<Result<globe_core::portable::ThreadCopy, t3_client::Error>>>,
    pending: Option<Pending>,
    problem: Option<String>,
    confirming_disconnect: bool,
    reconnecting: bool,
    retry: recovery::Retry,
    uncertain: bool,
}

impl Server {
    fn new_transcript(cx: &mut Context<Self>) -> Entity<ConnectedTranscript> {
        let transcript = cx.new(|_| ConnectedTranscript::default());
        cx.subscribe(&transcript, |server, source, _: &(), cx| {
            if source == server.transcript {
                server.refresh_transcript(cx);
            }
        })
        .detach();
        transcript
    }

    fn refresh_transcript(&self, cx: &mut Context<Self>) {
        if let Some(thread) = &self.detail {
            let run = self
                .summary()
                .and_then(|summary| summary.active_run_id.as_deref());
            self.transcript
                .update(cx, |view, cx| view.sync(thread, run, cx));
        }
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe_global::<crate::chat::activity::Preferences>(|server, cx| {
            server.refresh_transcript(cx);
            cx.notify();
        })
        .detach();
        let endpoint = cx.new(|cx| InputState::new(window, cx).placeholder("https://host.example"));
        let credential = Self::password(window, cx);
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search threads"));
        cx.subscribe(&search, |view, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                view.filter(cx);
                cx.notify();
            }
        })
        .detach();
        let draft = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 6)
                .submit_on_enter(true)
                .placeholder("Ask anything")
        });
        cx.subscribe_in(
            &draft,
            window,
            |view, _, event: &InputEvent, _, cx| match event {
                InputEvent::PressEnter { shift: false, .. } => view.submit(cx),
                InputEvent::Change => {
                    view.schedule_draft(cx);
                    cx.notify();
                }
                _ => {}
            },
        )
        .detach();
        Self {
            peers: Vec::new(),
            ssh: None,
            routes: Default::default(),
            choosing_server: false,
            background: false,
            endpoint,
            credential,
            search,
            draft,
            login: Login::default(),
            link: None,
            config: None,
            shell: None,
            management: Default::default(),
            repository: None,
            selected: None,
            detail: None,
            detail_error: None,
            form: None,
            form_id: 0,
            transcript: Self::new_transcript(cx),
            panel: inspect::Panel::default(),
            editor: None,
            diff_focus: cx.focus_handle(),
            diff_mode: Mode::default(),
            terminals: HashMap::new(),
            filtered: Vec::new(),
            draft_project: None,
            drafts: HashMap::new(),
            preferences: None,
            store: None,
            images: Vec::new(),
            recovery: Default::default(),
            preparing: None,
            plan: false,
            steer: None,
            queue_edit: None,
            workspace: t3_client::Workspace::Root,
            model: None,
            picking_model: false,
            catalog: catalog::Catalog::new(window, cx),
            choosing_project: false,
            copy_reply: None,
            copy_review: None,
            pending: None,
            problem: None,
            confirming_disconnect: false,
            reconnecting: false,
            retry: recovery::Retry::default(),
            uncertain: false,
        }
    }

    fn password(window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        let input = cx.new(|cx| InputState::new(window, cx).masked(true));
        cx.subscribe_in(&input, window, |view, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                view.connect(window, cx);
            }
        })
        .detach();
        input
    }

    fn focus(&self, window: &mut Window, cx: &mut App) {
        if self.background
            || self.choosing_server
            || (!self.reconnecting && (self.management.active() || self.repository.is_some()))
        {
            return;
        }
        if let Some(editor) = &self.editor
            && !self.reconnecting
        {
            editor.focus(window, cx);
        } else if matches!(self.panel, inspect::Panel::Changes(..))
            && !self.reconnecting
            && !self.choosing_project
        {
            self.diff_focus.focus(window, cx);
        } else if self.link.is_none() && (self.config.is_none() || self.reconnecting) {
            if self.endpoint.read(cx).value().is_empty() {
                self.endpoint.focus_handle(cx).focus(window, cx);
            } else {
                self.credential.focus_handle(cx).focus(window, cx);
            }
        } else if self.selected.is_some() && self.can_operate() {
            self.draft.focus_handle(cx).focus(window, cx);
        } else {
            self.search.focus_handle(cx).focus(window, cx);
        }
    }

    fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.choosing_server && !self.background {
            return self.sign_in_route(window, cx);
        }
        if self.background || self.choosing_server || self.link.is_some() || self.retry.active() {
            return;
        }
        if let Err(problem) = globe_core::policy::current()
            .require(globe_core::policy::Capability::LinkedEnvironments)
        {
            self.problem = Some(problem);
            cx.notify();
            return;
        }
        let url = self.endpoint.read(cx).value();
        let secret = self.credential.read(cx).value();
        let origin = t3_client::direct_origin(url.trim()).ok();
        let expected = self
            .config
            .as_ref()
            .map(|config| config.environment_id.as_str())
            .or_else(|| self.routes.saved.owner(origin.as_deref()?));
        let result = match expected {
            Some(environment) => Connection::reconnect(
                url.trim(),
                secret.trim(),
                self.login == Login::Pairing,
                environment,
            ),
            None => match self.login {
                Login::Bearer => Connection::connect(url.trim(), secret.trim()),
                Login::Pairing => Connection::pair(url.trim(), secret.trim()),
            },
        };
        // Replace the input, including its undo history, rather than clearing its value.
        self.credential = Self::password(window, cx);
        let client = match result {
            Ok(client) => client,
            Err(error) => {
                self.problem = Some(error.to_string());
                self.focus(window, cx);
                cx.notify();
                return;
            }
        };
        self.problem = None;
        self.routes.signing_in = origin;
        self.retry = recovery::Retry::default();
        self.link = Some(Self::reader(client, window, cx));
        cx.notify();
    }

    fn reader(client: Connection, window: &mut Window, cx: &mut Context<Self>) -> Link {
        let _ = client.send(Command::WatchModels);
        let events = client.events().clone();
        let reader = cx.spawn_in(window, async move |this, cx| {
            while let Ok(first) = events.recv().await {
                // Coalesce streaming snapshots without introducing a timer on idle sockets.
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let mut batch = vec![first];
                while batch.len() < 16 {
                    let Ok(event) = events.try_recv() else { break };
                    batch.push(event);
                }
                let result = this.update_in(cx, |s, w, cx| {
                    for event in batch {
                        s.receive(event, w, cx);
                        if s.link.is_none() && !s.retry.opening() {
                            return;
                        }
                    }
                });
                if result.is_err() {
                    break;
                }
            }
        });
        Link {
            client,
            _reader: reader,
        }
    }

    fn topic<'a>(&self, thread: &'a ThreadSummary) -> Option<&'a str> {
        thread
            .placement
            .group
            .as_ref()
            .filter(|_| self.config.as_ref().is_some_and(|c| c.threads.show_groups))
            .map(|group| group.name.as_str())
    }

    fn filter(&mut self, cx: &App) {
        let Some(shell) = self.shell.as_ref() else {
            return;
        };
        let query = self.search.read(cx).value().trim().to_lowercase();
        let projects: HashMap<_, _> = shell
            .projects
            .iter()
            .map(|p| (&p.id, p.title.to_lowercase()))
            .collect();
        self.filtered = shell
            .threads
            .iter()
            .filter(|t| {
                query.is_empty()
                    || t.title.to_lowercase().contains(&query)
                    || self
                        .topic(t)
                        .is_some_and(|name| name.to_lowercase().contains(&query))
                    || t.branch
                        .as_ref()
                        .is_some_and(|b| b.to_lowercase().contains(&query))
                    || projects
                        .get(&t.project_id)
                        .is_some_and(|p| p.contains(&query))
            })
            .cloned()
            .collect();
        self.filtered.sort_by(|a, b| {
            b.placement
                .pinned_at
                .cmp(&a.placement.pinned_at)
                .then_with(|| a.placement.snoozed_until.cmp(&b.placement.snoozed_until))
                .then_with(|| {
                    (a.placement.settled_override.as_deref() == Some("settled"))
                        .cmp(&(b.placement.settled_override.as_deref() == Some("settled")))
                })
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.id.cmp(&b.id))
        });
    }

    fn project(&self, id: &str) -> Option<&Project> {
        self.shell
            .as_ref()?
            .projects
            .iter()
            .find(|p| p.id == id)
            .map(AsRef::as_ref)
    }

    pub(super) fn chat_progress(
        &self,
        reading: crate::chat::activity::Reading<'_>,
    ) -> Option<crate::chat::activity::Progress> {
        if self.background
            || self.choosing_server
            || self.choosing_project
            || self.reconnecting
            || self.management.active()
            || self.repository.is_some()
            || self.editor.is_some()
        {
            return None;
        }
        let summary = self.summary()?;
        let thread = self
            .detail
            .as_ref()
            .filter(|thread| thread.id == summary.id)?;
        Some(crate::chat::activity::Progress::connected(
            &self.config.as_ref()?.environment_id,
            &self.project(&summary.project_id)?.title,
            summary,
            thread,
            reading,
        ))
    }

    fn summary(&self) -> Option<&ThreadSummary> {
        let Target::Thread(id) = self.selected.as_ref()? else {
            return None;
        };
        self.shell
            .as_ref()?
            .threads
            .iter()
            .find(|t| t.id == *id)
            .map(AsRef::as_ref)
    }

    #[cfg(target_os = "macos")]
    pub(super) fn voice_draft(&self) -> Option<super::voice::RemoteDraft> {
        if self.background
            || self.choosing_server
            || self.management.active()
            || self.repository.is_some()
            || !self.can_operate()
            || self.choosing_project
            || self.confirming_disconnect
            || self.selected.is_none()
            || self.editor.is_some()
        {
            return None;
        }
        Some((
            self.config.as_ref()?.environment_id.clone(),
            self.selection_key(),
            self.draft.clone(),
        ))
    }

    fn can_operate(&self) -> bool {
        !self.reconnecting
            && self.link.is_some()
            && self.config.as_ref().is_some_and(|c| c.can_operate)
    }

    fn remember(&mut self, cx: &App) {
        let Some(key) = self.draft_key() else { return };
        let text = self.draft.read(cx).value();
        let empty = text.is_empty() && self.images.is_empty() && self.recovery.is_empty();
        let changed = self.drafts.get(&key).map_or(!empty, |draft| {
            draft.text != text
                || draft.recovery != self.recovery
                || !draft
                    .images
                    .iter()
                    .map(|p| &p.id)
                    .eq(self.images.iter().map(|p| &p.id))
        });
        if empty {
            self.drafts.remove(&key);
        } else {
            self.drafts.insert(
                key,
                Draft {
                    text,
                    images: self.images.clone(),
                    recovery: self.recovery.clone(),
                    choice: Some(DraftChoice {
                        plan: self.plan,
                        model: self.model.clone(),
                        workspace: self.workspace,
                    }),
                },
            );
        }
        if changed {
            self.save_drafts();
        }
    }

    fn disconnect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_route(window, cx);
        if !self.finish_edit(window, cx) {
            return;
        }
        self.remember(cx);
        self.detach_terminal();
        self.clear_diff_find();
        if (!self.drafts.is_empty()
            || self.pending.is_some()
            || self.issue_publishing()
            || self.git_pending()
            || !self.terminals.is_empty())
            && !self.confirming_disconnect
        {
            self.confirming_disconnect = true;
            cx.notify();
            return;
        }
        if self.discard_drafts().is_err() {
            self.confirming_disconnect = false;
            self.problem = Some(
                "Couldn’t discard saved drafts. Check the profile folder and try again.".into(),
            );
            cx.notify();
            return;
        }
        self.link = None;
        self.ssh = None;
        self.retry = Default::default();
        if !self.peers.is_empty() {
            cx.emit(environments::Navigate::Forget);
            return;
        }
        let endpoint = self
            .preferred_route()
            .map(SharedString::from)
            .unwrap_or_else(|| self.endpoint.read(cx).value());
        let saved = std::mem::take(&mut self.routes.saved);
        let preferences = self.preferences.take();
        *self = Self::new(window, cx);
        self.preferences = preferences;
        self.routes.saved = saved;
        self.endpoint
            .update(cx, |input, cx| input.set_value(endpoint, window, cx));
        self.focus(window, cx);
        cx.notify();
    }

    fn receive(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            Event::Models(result) => self.updated_models(result, cx),
            Event::Archive(result) => self.management.loaded(result),
            Event::Issues { request_id, result } => self.receive_issues(request_id, result),
            Event::IssueChange { request_id, result } => {
                self.receive_issue_change(request_id, result, cx)
            }
            Event::Copied(result) => {
                if let Some(reply) = self.copy_reply.take() {
                    let _ = reply.try_send(result);
                }
            }
            Event::CopyReview(result) => {
                if let Some(reply) = self.copy_review.take() {
                    let _ = reply.try_send(result);
                }
            }
            Event::GitStatus { checkout, result } => self.git_status_received(checkout, result, cx),
            Event::Refs { request, result } => self.refs_received(request, result),
            Event::Committed { checkout, result } => self.commit_received(checkout, result),
            Event::Config(config) => {
                if self.config.is_none() && self.already_connected(&config.environment_id, cx) {
                    self.link = None;
                    self.ssh = None;
                    self.retry = Default::default();
                    self.problem =
                        Some("This server is already open. Choose it in Servers.".into());
                } else if let Some(previous) = &self.config
                    && previous.environment_id != config.environment_id
                {
                    self.link = None;
                    self.ssh = None;
                    self.retry = recovery::Retry::default();
                    self.clear_diff_find();
                    self.problem = Some(
                        "This is a different server. Disconnect before changing environments."
                            .into(),
                    );
                } else {
                    self.config = Some(config);
                    self.filter(cx);
                }
                self.check_issue_access();
                self.copy_access();
                self.question_access(cx);
                self.terminal_current();
                self.files_current();
                self.check_git_selection();
            }
            Event::Shell(shell) => {
                self.routes.connected();
                let recovered = self.retry.opening();
                if recovered {
                    self.link = self.retry.take_link();
                    self.problem = None;
                }
                self.retry.connected();
                let previous_run = self
                    .summary()
                    .and_then(|summary| summary.active_run_id.clone());
                self.shell = Some(shell);
                self.check_issue_access();
                if previous_run.as_deref()
                    != self
                        .summary()
                        .and_then(|summary| summary.active_run_id.as_deref())
                {
                    self.refresh_transcript(cx);
                }
                self.terminal_current();
                self.files_current();
                self.check_git_selection();
                self.filter(cx);
                if self.reconnecting || recovered {
                    self.reconnecting = false;
                    self.panel = inspect::Panel::default();
                    self.detail = None;
                    self.detail_error = None;
                    self.form = None;
                    if !self.background
                        && let Some(Target::Thread(thread_id)) = &self.selected
                    {
                        self.send(Command::Open(thread_id.clone()));
                    }
                    if !self.background
                        && !self.choosing_server
                        && let Some(editor) = &self.editor
                    {
                        editor.focus(window, cx);
                    }
                }
                self.refresh_drafts(window, cx);
                if self.selected.is_none() && !self.management.active() {
                    if let Some(first) = self.filtered.first() {
                        self.select(Target::Thread(first.id.clone()), window, cx);
                    } else {
                        self.choosing_project = self.can_operate();
                    }
                }
            }
            Event::Thread(thread) => {
                if !self.background
                    && matches!(&self.selected, Some(Target::Thread(id)) if id == &thread.id)
                {
                    if self.review_changed(&thread) {
                        self.panel = inspect::Panel::Conversation;
                        self.focus(window, cx);
                    }
                    self.follow_questions(&thread, window, cx);
                    self.detail = Some(thread);
                    self.refresh_transcript(cx);
                    self.detail_error = None;
                    self.files_current();
                }
            }
            Event::ThreadEnded { thread_id, error } => {
                if matches!(&self.selected, Some(Target::Thread(id)) if id == &thread_id) {
                    self.detach_terminal();
                    self.clear_diff_find();
                    self.panel = inspect::Panel::default();
                    self.detail = None;
                    self.detail_error = Some(error);
                    self.form = None;
                    self.files_current();
                    self.check_git_selection();
                }
            }
            Event::Terminal(update) => return self.receive_terminal(update, window, cx),
            Event::Files { request, result } => self.receive_files(request, result, window, cx),
            Event::FileSaved { request, result } => self.file_saved(request, result),
            Event::Diff { request, result } => self.receive_diff(request, result, cx),
            Event::Launched(id) => {
                let opened = self.acknowledge(None, window, cx);
                if opened {
                    self.select(Target::Thread(id), window, cx);
                }
            }
            Event::Accepted { thread_id } => {
                self.acknowledge(Some(&thread_id), window, cx);
            }
            Event::Error(error) => {
                self.uncertain |= self.pending.is_some() && error == t3_client::Error::Uncertain;
                self.pending = None;
                self.problem = Some(error.to_string());
            }
            Event::Disconnected(error) => {
                self.form = None;
                self.queue_edit = None;
                self.copy_reply = None;
                self.copy_review = None;
                self.git_disconnected();
                self.uncertain |= self.issue_publishing();
                self.management = Default::default();
                self.catalog.refreshing = false;
                self.clear_diff_find();
                self.uncertain |= self.pending.take().is_some();
                let link = self.link.take().or_else(|| self.retry.take_link());
                let retry = link.and_then(|link| link.client.take_recovery());
                self.terminal_current();
                self.files_current();
                if let inspect::Panel::Changes(_, loaded @ inspect::Loaded::Waiting) =
                    &mut self.panel
                {
                    *loaded = inspect::Loaded::Failed(error);
                }
                if let Some(retry) = retry {
                    self.problem = Some(error.to_string());
                    self.reconnecting = false;
                    self.schedule_retry(retry, window, cx);
                } else {
                    self.connection_ended(error);
                }
            }
        }
        cx.notify();
    }

    fn acknowledge(
        &mut self,
        id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(pending) = self.pending.as_ref() else {
            return false;
        };
        let expected = match pending {
            Pending::Action(thread) | Pending::QueueEdit(thread) | Pending::Manage(thread, _) => {
                Some(thread.as_str())
            }
            Pending::Prompt(key, _) => key.thread.as_deref(),
        };
        if expected != id {
            return false;
        }
        let (target, sent) = match self.pending.take() {
            Some(Pending::QueueEdit(thread)) => {
                if self.queue_edit.is_some() && self.summary().is_some_and(|t| t.id == thread) {
                    self.queue_edit = None;
                    self.focus(window, cx);
                }
                return false;
            }
            Some(Pending::Manage(thread, change)) => {
                self.managed(thread, change, window, cx);
                return false;
            }
            Some(Pending::Prompt(target, sent)) => (target, sent),
            _ => return false,
        };
        self.remember(cx);
        // Attachments cannot be added or removed while a send is pending.
        // New text typed while waiting belongs to the next prompt.
        let mut removed_files = false;
        if let Some(draft) = self.drafts.get_mut(&target) {
            removed_files = !draft.images.is_empty();
            draft.images.clear();
        }
        let current = self.draft_key().as_ref() == Some(&target);
        if current {
            self.images.clear();
            self.steer = None;
        }
        if self
            .drafts
            .get(&target)
            .is_some_and(|draft| draft.text == sent)
        {
            self.drafts.remove(&target);
            self.save_drafts();
            if current {
                self.draft.update(cx, |d, cx| d.set_value("", window, cx));
                return true;
            }
        } else if removed_files {
            self.save_drafts();
        }
        false
    }

    fn send(&mut self, command: Command) -> bool {
        let Some(link) = &self.link else { return false };
        if let Err(error) = link.client.send(command) {
            self.problem = Some(error.to_string());
            return false;
        }
        self.problem = None;
        true
    }

    fn select(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        if !self.finish_edit(window, cx) {
            return;
        }
        let command = match &target {
            Target::Thread(id) => Command::Open(id.clone()),
            Target::New(_) => Command::Close,
        };
        if !self.background && !self.send(command) {
            cx.notify();
            return;
        }
        self.detach_terminal();
        self.remember(cx);
        self.model = match &target {
            Target::New(id) => self
                .project(id)
                .and_then(|p| p.default_model_selection.clone())
                .filter(|model| {
                    self.models()
                        .any(|(_, m)| m.instance_id == model.instance_id && m.model == model.model)
                })
                .or_else(|| self.models().next().map(|(_, m)| m)),
            Target::Thread(_) => None,
        };
        self.choosing_project = false;
        self.uncertain |= self.issue_publishing();
        self.management = Default::default();
        self.repository = None;
        self.picking_model = false;
        self.detail = None;
        self.detail_error = None;
        self.form = None;
        self.transcript = Self::new_transcript(cx);
        self.panel = inspect::Panel::default();
        self.images.clear();
        self.preparing = None;
        self.plan = false;
        self.steer = None;
        self.queue_edit = None;
        self.workspace = match &target {
            Target::New(id)
                if self
                    .project(id)
                    .and_then(|p| p.default_thread_env_mode.as_deref())
                    == Some("worktree") =>
            {
                t3_client::Workspace::Worktree
            }
            _ => t3_client::Workspace::Root,
        };
        self.selected = Some(target);
        self.draft_project = self.composer_project();
        self.restore_draft(window, cx);
        cx.emit(environments::Navigate::Visit);
        self.focus(window, cx);
        cx.notify();
    }

    fn models(&self) -> impl Iterator<Item = (String, ModelSelection)> + '_ {
        self.config
            .iter()
            .flat_map(|config| &config.providers)
            .filter(|p| p.available())
            .flat_map(|p| {
                p.models.iter().map(move |m| {
                    (
                        format!(
                            "{} · {}",
                            p.display_name.as_ref().unwrap_or(&p.instance_id),
                            m.name
                        ),
                        ModelSelection::new(&p.instance_id, &m.slug),
                    )
                })
            })
    }

    fn delivery_target(&self, mode: t3_client::Steering) -> Option<t3_client::SteeringTarget> {
        let summary = self.summary()?;
        if self.selected_model()? != &summary.model_selection
            || !self.can_operate()
            || (mode == t3_client::Steering::InterruptAndRestart
                && summary.active_host_agent(None)
                && !self.can_queue_host_agent())
        {
            return None;
        }
        self.detail
            .as_ref()?
            .steering_target(summary, mode, !self.images.is_empty())
    }

    fn delivery_changed(&self) -> bool {
        self.steer
            .as_ref()
            .is_some_and(|target| self.delivery_target(target.mode).as_ref() != Some(target))
    }

    fn can_submit_attachments(&self) -> bool {
        self.images.is_empty()
            || (self.upload_allowed()
                && (self.file_upload_allowed() || !self.images.iter().any(|p| p.image.is_file())))
    }

    fn can_queue_host_agent(&self) -> bool {
        let (Some(summary), Some(detail), Some(config)) =
            (self.summary(), &self.detail, &self.config)
        else {
            return false;
        };
        self.can_operate()
            && self.selected_model() == Some(&summary.model_selection)
            && self.can_submit_attachments()
            && detail.can_queue_host_agent(summary, &config.providers)
    }

    fn waiting_for_host_agent(&self) -> bool {
        self.steer.is_none()
            && self
                .summary()
                .is_some_and(|t| t.active_host_agent(self.model.as_ref()))
            && !self.can_queue_host_agent()
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.background
            || self.choosing_server
            || self.confirming_disconnect
            || self.management.active()
            || self.repository.is_some()
            || self.editor.is_some()
            || self.pending.is_some()
            || self.preparing.is_some()
            || !self.recovery.is_empty()
            || !self.can_operate()
            || self.unavailable_model()
            || self.waiting_for_host_agent()
            || self.picking_model
            || self.choosing_project
        {
            return;
        }
        if self.config.as_ref().is_some_and(|c| c.threads.topic_snooze)
            && self
                .summary()
                .is_some_and(|row| row.placement.snoozed_until.is_some())
        {
            self.problem = Some("Choose Wake up in Thread before sending.".into());
            cx.notify();
            return;
        }
        if self.delivery_changed() {
            self.problem =
                Some("The active run changed. Clear the delivery selection first.".into());
            cx.notify();
            return;
        }
        let Some(target) = self.selected.clone() else {
            return;
        };
        let draft = self.draft.read(cx).value();
        if draft.trim().is_empty() && self.images.is_empty() {
            return;
        }
        if !self.can_submit_attachments() {
            self.problem = Some(if self.host_agent() {
                "This shared agent accepts text only. Remove attachments or choose another model."
                    .into()
            } else {
                "This server can’t receive these attachments. Remove them before sending.".into()
            });
            cx.notify();
            return;
        }
        let images = self
            .images
            .iter()
            .map(|photo| photo.image.clone())
            .collect::<Vec<_>>();
        let text = draft.to_string();
        let command = match &target {
            Target::Thread(id)
                if self.detail.as_ref().is_some_and(|t| {
                    t.id == *id && t.approvals.is_empty() && t.questions.is_empty()
                }) =>
            {
                let Some(thread) = self.summary() else {
                    self.problem = Some("This thread is no longer in the active list.".into());
                    cx.notify();
                    return;
                };
                Command::Send {
                    thread: Arc::new(thread.clone()),
                    model_selection: self.model.clone(),
                    images,
                    steer: self.steer.clone(),
                    text,
                }
            }
            Target::New(project_id) => {
                let Some(model_selection) = self.model.clone() else {
                    return;
                };
                if self.plan && !self.can_plan() {
                    self.problem = Some("This agent does not offer Plan mode. Choose another agent or turn off Plan first.".into());
                    cx.notify();
                    return;
                }
                let title = text
                    .trim_start()
                    .lines()
                    .next()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| match images.first() {
                        Some(file) if file.is_file() => "Attached file",
                        Some(image) => image.name(),
                        None => "New thread",
                    })
                    .chars()
                    .take(80)
                    .collect();
                Command::Launch {
                    project_id: project_id.clone(),
                    title,
                    model_selection,
                    workspace: self.workspace,
                    plan: self.plan,
                    images,
                    text,
                }
            }
            _ => return,
        };
        let Some(key) = self
            .draft_key()
            .filter(|key| self.composer_project().as_ref() == Some(&key.project))
        else {
            self.problem = Some("Choose a project on this server before sending.".into());
            cx.notify();
            return;
        };
        self.remember(cx);
        if self.send(command) {
            self.pending = Some(Pending::Prompt(key, draft));
        }
        cx.notify();
    }

    fn act(&mut self, thread_id: &str, command: Command, cx: &mut Context<Self>) {
        if self.pending.is_none()
            && self.can_operate()
            && matches!(&self.selected, Some(Target::Thread(id)) if id == thread_id)
            && self.send(command)
        {
            self.pending = Some(Pending::Action(thread_id.into()));
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests;
