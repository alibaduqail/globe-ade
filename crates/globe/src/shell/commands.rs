use super::{
    EditSpace, ImportProjects, NewScratch, NewThread, NextWaiting, OpenSettings, Page,
    SettleThread, Shell, ShowShortcuts, ToggleSidebar, ToggleTerminal,
    reading::FindEverywhere,
    settings::Panel,
    shortcuts, stash,
    status::{self, Mark},
};
use crate::{
    chat::{Chat, State, Tool, again::Reply, organization},
    explorer::EditTarget,
    history::{Visibility, millis},
    palette::{Entry, Palette, Pick},
    press::{Fixed, Press},
};
use globe_core::{readable::visible, thread_group::ThreadGroup};
use globe_engine::thread::IdlePrompt;
use gpui::{prelude::*, *};
use std::{cmp::Reverse, path::PathBuf, time::SystemTime};

mod delegation;
mod topics;
mod worktrees;

enum Destination {
    History(bool),
    PanelAction(crate::chat::PanelAction),
    Delegate,
    StartTask(Box<delegation::Choice>),
    Space(PathBuf),
    FilterProjects,
    AllProjects,
    Inbox,
    Thread(Entity<Chat>),
    New,
    Scratch,
    Triage,
    Waiting,
    Recall,
    /// A project from nothing.
    Make,
    Clone,
    Add,
    Worktrees,
    OpenWorktree(
        Box<globe_core::git::external::ExternalWorktree>,
        super::finder::Purpose,
    ),
    Settings,
    Panel(Panel),
    Welcome,
    OpenPrompt,
    CopyPrompt(bool),
    Profile,
    Graph,
    Board,
    TeamMessages,
    Sidebar,
    Open(Tool),
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    Browser,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    Preview(super::shortcuts::preview::BrowserCommand),
    #[cfg(target_os = "macos")]
    Snapshot,
    #[cfg(target_os = "macos")]
    Dictate,
    #[cfg(target_os = "macos")]
    ReadAloud,
    #[cfg(target_os = "macos")]
    PauseReading,
    EditHere(EditTarget),
    Changes,
    /// Adds the thread's work to the project, after its question.
    Bring,
    /// A new thread that begins before the last message of this one.
    StartOver,
    SideChat,
    Fork(Reply),
    Popout,
    Themes,
    Appearance,
    Settle,
    Organize(organization::Choice),
    NewTopic,
    JoinTopic(Entity<Chat>, Box<ThreadGroup>),
    LeaveTopic(Box<ThreadGroup>),
    SnoozeTopic(topics::Selection),
    Back,
    Model,
    Plan,
    Workspace,
    Server,
    CopyThread,
    LocalAgent,
    ResumeQueue,
    EditQueued(usize),
    RemoveQueued(usize),
    MoveQueued(usize),
    Permissions,
    Pictures,
    SendBackground(Box<IdlePrompt>),
    Stash(stash::Request),
    Pin,
    Rename,
}

enum View {
    Search(Entity<Palette>, Vec<Destination>),
    NewTopic(topics::NewTopic),
}

pub(super) struct Commands {
    view: View,
    chat: Entity<Chat>,
    previous: Option<FocusHandle>,
}

impl Commands {
    /// What has been typed.
    pub(super) fn words(&self, cx: &App) -> String {
        match &self.view {
            View::Search(view, _) => view.read(cx).words(cx),
            View::NewTopic(form) => form.name.read(cx).value().trim().to_owned(),
        }
    }
}

impl Shell {
    pub(super) fn toggle_commands(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.commands.is_some() {
            self.pick(&Pick::Cancel, window, cx);
            return;
        }
        self.close_finder(window, cx);
        let chat = self.focused_chat(window, cx);
        chat.update(cx, |chat, cx| chat.look_for_repository(cx));
        let current = chat.read(cx);
        let facts = current.summary();
        let mut items = vec![];
        let mut actions = vec![];
        let keys = |action: &dyn Action| shortcuts::label(action, cx);
        let mut add = |title: &str, detail: &str, action: Destination| {
            items.push(Entry {
                title: title.into(),
                detail: detail.into(),
            });
            actions.push(action);
        };
        add("New thread", &keys(&NewThread), Destination::New);
        add(
            "Go back",
            &keys(&super::navigation::GoBack),
            Destination::History(false),
        );
        add(
            "Go forward",
            &keys(&super::navigation::GoForward),
            Destination::History(true),
        );
        add(
            "No project",
            &format!("New scratch thread · {}", keys(&NewScratch)),
            Destination::Scratch,
        );
        add("Triage an issue", "Diagnostics", Destination::Triage);
        if self.waiting_thread(cx).is_some() {
            let title = "Next thread that needs you";
            add(title, &keys(&NextWaiting), Destination::Waiting);
        }
        let everywhere = keys(&FindEverywhere);
        add("Find in all threads", &everywhere, Destination::Recall);
        let inbox = if self.in_inbox() {
            "Close all projects inbox"
        } else {
            "All projects inbox"
        };
        add(inbox, "Sidebar", Destination::Inbox);
        add("Filter by project", "", Destination::FilterProjects);
        if self.spaces.len() > 1 && !self.all_projects() {
            add("Show all projects", "", Destination::AllProjects);
        }
        add(
            "Connect to a T3 Code server",
            &keys(&super::server::SwitchEnvironment),
            Destination::Server,
        );
        add("Add a local ACP agent", "Accounts", Destination::LocalAgent);
        add("Open prompt link", "", Destination::OpenPrompt);
        if current.draft_field().is_some() {
            add("Copy prompt link", "Draft", Destination::CopyPrompt(false));
            if self.spaces[self.active].origin == super::Origin::Project {
                add(
                    "Copy prompt link with repository and model",
                    "Draft",
                    Destination::CopyPrompt(true),
                );
            }
        }
        add("New project", "", Destination::Make);
        add("Clone repository", "Git", Destination::Clone);
        add("Open folder as project", "", Destination::Add);
        if self.can_choose_worktree(cx) {
            add(
                "Open existing worktree",
                "Git · Local project",
                Destination::Worktrees,
            );
        }
        if self.spaces[self.active].origin != super::Origin::Scratch {
            add("Edit project", &keys(&EditSpace), Destination::Profile);
        }
        add("Settings", &keys(&OpenSettings), Destination::Settings);
        add(
            "Change theme and fonts",
            &keys(&super::ChangeTheme),
            Destination::Themes,
        );
        add(
            "Change appearance · System, light, dark",
            &keys(&super::ChangeAppearance),
            Destination::Appearance,
        );
        if self.popouts.enabled && facts.open() {
            let title = if self.popped(&chat) {
                "Bring thread back here"
            } else {
                "Pop out into window"
            };
            add(title, &keys(&super::PopOutThread), Destination::Popout);
        }
        let pages = [
            (
                Panel::Appearance,
                "Colors, theme, text size and motion".to_owned(),
            ),
            (Panel::Chat, "Settings".to_owned()),
            (Panel::GitHub, "Settings".to_owned()),
            (Panel::Spaces, "Settings".to_owned()),
            (Panel::Archive, "Settings · Unarchive a thread".to_owned()),
            (
                Panel::Move,
                "Export or import a conversation with its Git work".to_owned(),
            ),
            (Panel::Import, keys(&ImportProjects)),
            (Panel::Subscriptions, "Settings".to_owned()),
            (
                Panel::LocalServer,
                "Share a project · Connect an outside app via MCP".to_owned(),
            ),
            (
                Panel::Phone,
                "Settings · Phone access over Tailscale".to_owned(),
            ),
            (Panel::Usage, "Settings".to_owned()),
            (Panel::Workflows, keys(&super::OpenWorkflows)),
            (Panel::Repositories, keys(&super::OpenRepositories)),
            (Panel::Issues, keys(&super::OpenIssues)),
            (Panel::Tools, "MCP servers and agent skills".to_owned()),
            (
                Panel::Updates,
                "Check for releases and diagnostics".to_owned(),
            ),
            (Panel::Renders, keys(&super::OpenRenders)),
            (
                Panel::Devices,
                "Simulators and connected devices".to_owned(),
            ),
            (Panel::Ssh, "Connect another machine over SSH".to_owned()),
            (
                Panel::Secrets,
                "Review and revoke temporary access".to_owned(),
            ),
            (
                Panel::Generation,
                "Choose title, branch and commit models".to_owned(),
            ),
            (
                Panel::Service,
                "Manage the native background host".to_owned(),
            ),
            (
                Panel::Policy,
                "Settings · Organization limits and defaults".to_owned(),
            ),
            (Panel::Schedules, keys(&super::OpenSchedules)),
            #[cfg(target_os = "macos")]
            (Panel::Voice, "Settings".to_owned()),
            #[cfg(target_os = "macos")]
            (Panel::Snapshots, "Settings".to_owned()),
            (Panel::Notifications, "Settings".to_owned()),
            (Panel::Shortcuts, keys(&ShowShortcuts)),
        ];
        for (panel, detail) in pages {
            add(
                panel.visible_title(self.connect.read(cx).is_set_up()),
                &detail,
                Destination::Panel(panel),
            );
        }
        let skills = "Your own Claude Code setup";
        add(
            "Skills and commands",
            skills,
            Destination::Panel(Panel::Subscriptions),
        );
        add("Welcome to Globe", "", Destination::Welcome);
        add("Project graph", "", Destination::Graph);
        if self.has_messages(self.active) {
            add("Team messages", "", Destination::TeamMessages);
        }
        if self.has_board(self.active) {
            add(
                "Message board",
                &keys(&super::OpenBoard),
                Destination::Board,
            );
        }
        add(
            "Toggle sidebar",
            &keys(&ToggleSidebar),
            Destination::Sidebar,
        );
        if current.tool_open(cx) || self.spaces[self.active].page != Page::Chat {
            add("Back to chat", "", Destination::Back);
        }
        let cwd = current
            .can_open_tool(cx)
            .then(|| current.working_directory());
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if self.spaces[self.active].page == Page::Chat {
            #[cfg(target_os = "macos")]
            add(
                "Read latest reply aloud or stop",
                &keys(&super::voice::ToggleReadAloud),
                Destination::ReadAloud,
            );
            #[cfg(target_os = "macos")]
            add(
                "Pause or resume reading",
                &keys(&super::voice::PauseReadAloud),
                Destination::PauseReading,
            );
            add(
                "Open browser",
                &keys(&super::OpenBrowser),
                Destination::Browser,
            );
            use super::shortcuts::preview::BrowserCommand;
            for action in BrowserCommand::ALL {
                if action == BrowserCommand::Toggle || self.browser.has_window(current.id()) {
                    add(action.label(), &keys(&action), Destination::Preview(action));
                }
            }
            #[cfg(target_os = "macos")]
            if current.draft_field().is_some() {
                add(
                    "Attach window snapshot",
                    &keys(&super::snapshots::TakeSnapshot),
                    Destination::Snapshot,
                );
                add(
                    "Start or stop dictation",
                    &keys(&super::voice::ToggleVoice),
                    Destination::Dictate,
                );
            }
        }
        if cwd.is_some() {
            add(
                "Toggle terminal",
                &keys(&ToggleTerminal),
                Destination::Open(Tool::Terminal),
            );
            add(
                "Run commands",
                "Setup, build and launch",
                Destination::Open(Tool::Run),
            );
            for (title, action) in current.panel_commands(cx) {
                add(title, &keys(&action), Destination::PanelAction(action));
            }
            add("Browse files", "", Destination::Open(Tool::Files));
            add(
                "Linked items",
                "Pull requests, issues and watches",
                Destination::Open(Tool::Links),
            );
            if self.spaces[self.active].page == Page::Chat
                && let Some(files) = current.editable_files()
                && let Some(target) = files.read(cx).edit_target()
            {
                let path = target.path.display().to_string();
                add("Edit here", &path, Destination::EditHere(target));
            }
            if current.supports_github() {
                add(
                    "GitHub pull request",
                    "CI checks and review comments",
                    Destination::Open(Tool::GitHub),
                );
            }
            if current.reviewable() && !facts.busy && !current.reviewing(cx) {
                add(
                    "Review changes",
                    &keys(&crate::chat::PanelAction::ToggleDiff),
                    Destination::Changes,
                );
            }
        }
        if current.can_bring() {
            let detail = "What this thread changed";
            add("Add to project", detail, Destination::Bring);
        }
        if current.last_prompt().is_some() {
            let detail = "Same as a right click on it";
            add(
                "New thread from the last message",
                detail,
                Destination::StartOver,
            );
        }
        if current.can_start_side_chat() {
            add(
                "New side chat",
                "Ask a question alongside this thread",
                Destination::SideChat,
            );
        }
        if let Ok(reply) = current.latest_fork() {
            add(
                "Fork from last reply",
                "Continue in a new thread",
                Destination::Fork(reply),
            );
        }
        if facts.can_settle {
            let title = if facts.settled {
                "Reopen thread"
            } else {
                "Settle thread"
            };
            add(title, &keys(&SettleThread), Destination::Settle);
        }
        for choice in organization::choices(current, &facts, cx) {
            add(choice.title, "Thread", Destination::Organize(choice));
        }
        if current.can_choose_topic(&facts) {
            if let Some(group) = facts.group.as_deref() {
                for (entry, action) in self.topic_actions(group, facts.visibility, cx) {
                    add(&entry.title, &entry.detail, action);
                }
            } else {
                add("Create topic…", "Current thread", Destination::NewTopic);
            }
        }
        if current.can_resume_queue(cx) {
            add(
                "Resume queue",
                "Messages that wait",
                Destination::ResumeQueue,
            );
        }
        if let Some(number) = current.first_queued() {
            let edit = Destination::EditQueued(number);
            add("Edit queued message", "The next one", edit);
            let remove = Destination::RemoveQueued(number);
            add("Remove queued message", "The next one", remove);
            if current.can_move_queued(cx) {
                add(
                    "Move next message to end of queue",
                    "Messages that wait",
                    Destination::MoveQueued(number),
                );
            }
        }
        if current.can_open_tool(cx) {
            let details = crate::chat::PanelAction::ToggleThread;
            add(
                "Toggle thread details",
                &keys(&details),
                Destination::PanelAction(details),
            );
            add(
                "Choose model and effort",
                &keys(&super::controls::ChooseModel),
                Destination::Model,
            );
            if current.can_toggle_workspace(cx) {
                add(
                    "Switch between local and new worktree",
                    &keys(&super::controls::ToggleWorkspace),
                    Destination::Workspace,
                );
            }
        }
        if current.can_toggle_plan(cx) {
            add(
                "Toggle plan mode",
                &keys(&super::controls::TogglePlan),
                Destination::Plan,
            );
        }
        if current.can_change_permissions(cx) {
            let modes = "Supervised, Auto-accept edits, Auto or Full access";
            add("Choose permissions", modes, Destination::Permissions);
        }
        if current.can_open_tool(cx) {
            add("Add pictures or files", "", Destination::Pictures);
        }
        if current.delegation_text(cx).is_some() {
            add(
                "Delegate draft to a new agent",
                &keys(&super::DelegateDraft),
                Destination::Delegate,
            );
        }
        if let Some(parent) = current.parent_id()
            && let Some(previous) = self.spaces[self.active]
                .threads
                .iter()
                .find(|t| t.read(cx).id() == parent)
        {
            add(
                "Open parent thread",
                &previous.read(cx).summary().title,
                Destination::Thread(previous.clone()),
            );
        }
        if current.draft_focused(window, cx) {
            if self.stash.is_none()
                && let Some(prompt) = current.background_prompt(window, cx)
            {
                let title = if prompt.starts_thread() {
                    "Start in background"
                } else {
                    "Send and go to next thread"
                };
                add(
                    title,
                    &keys(&super::SendBackground),
                    Destination::SendBackground(Box::new(prompt)),
                );
            }
            add(
                "Stash or restore prompt",
                &keys(&stash::StashPrompt),
                Destination::Stash(stash::Request::Shortcut),
            );
            add(
                "Restore stashed prompt",
                "Prompt stash",
                Destination::Stash(stash::Request::Browse(stash::Mode::Restore)),
            );
            add(
                "Remove stashed prompt",
                "Prompt stash",
                Destination::Stash(stash::Request::Browse(stash::Mode::Remove)),
            );
        }
        // An empty new thread has no row to pin.
        let preparing = matches!(facts.state, State::Preparing(_));
        if facts.open() && !preparing && !facts.vacant {
            let title = if facts.pinned { "Unpin" } else { "Pin" };
            add(&format!("{title} thread"), "", Destination::Pin);
        }
        if current.can_rename() {
            add("Rename thread", "", Destination::Rename);
        }
        if self.can_copy_thread(&facts) {
            add(
                "Copy thread to server…",
                "Review conversation",
                Destination::CopyThread,
            );
        }
        let now = millis(SystemTime::now());
        // Equal matches keep this order: the space on screen, then the ones used last.
        let mut spaces: Vec<_> = (0..self.spaces.len()).collect();
        spaces.sort_by_key(|&i| (i != self.active, Reverse(self.spaces[i].project.used_ms)));
        for &i in &spaces {
            let space = &self.spaces[i];
            let twins = space.twins(cx);
            let name = space.project.name();
            if space.origin != super::Origin::Scratch {
                add(
                    &name,
                    &format!("Project · {}", crate::ui::path(&space.project.root)),
                    Destination::Space(space.project.root.clone()),
                );
            }
            for (i, thread) in space.threads.iter().enumerate() {
                let chat = thread.read(cx).summary();
                if chat.vacant || chat.visibility == Visibility::Archived {
                    continue;
                }
                let kind = if thread.read(cx).is_side_chat() {
                    "Side chat"
                } else if thread.read(cx).delegated_from(current.id()) {
                    "Delegated task"
                } else if chat.visibility.snoozed() {
                    "Snoozed thread"
                } else if chat.settled {
                    "Settled thread"
                } else if chat.drafted {
                    "Draft"
                } else {
                    // Its line says that it holds unsent text.
                    let mark = Mark::of(&chat).filter(|mark| *mark != Mark::Draft);
                    mark.map_or("Thread", Mark::label)
                };
                let mut line = status::line(&chat, twins.get(&i), now, cx);
                if let Some(group) = &chat.group {
                    line = format!("#{} · {line}", visible(&group.name));
                }
                if let Some(branch) = chat.branch.as_deref()
                    && !line.contains(branch)
                {
                    line.push_str(" · ");
                    line.push_str(branch);
                }
                add(
                    &chat.title,
                    &format!("{kind} · {name} · {line} · {}", chat.model.provider.name()),
                    Destination::Thread(thread.clone()),
                );
            }
        }
        let view = cx.new(|cx| Palette::new(items, cwd, None, window, cx));
        self.present_commands(chat, view, actions, window, cx);
    }

    pub(super) fn stash_picker(
        &mut self,
        chat: Entity<Chat>,
        mode: stash::Mode,
        prompts: Vec<(Entry, stash::Request)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (items, actions) = prompts
            .into_iter()
            .map(|(item, request)| (item, Destination::Stash(request)))
            .unzip();
        let view = cx.new(|cx| Palette::new(items, None, Some(mode.label()), window, cx));
        self.present_commands(chat, view, actions, window, cx);
    }

    fn present_commands(
        &mut self,
        chat: Entity<Chat>,
        view: Entity<Palette>,
        actions: Vec<Destination>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous = window.focused(cx);
        cx.subscribe_in(&view, window, |this, source, pick: &Pick, w, cx| {
            if this
                .commands
                .as_ref()
                .is_some_and(|cmd| matches!(&cmd.view, View::Search(view, _) if view == source))
            {
                this.pick(pick, w, cx);
            }
        })
        .detach();
        view.read(cx).focus_handle(cx).focus(window, cx);
        self.commands = Some(Commands {
            view: View::Search(view, actions),
            chat,
            previous,
        });
        self.swipe = Default::default();
        cx.notify();
    }

    /// Whether something covers the window that takes every key.
    pub(super) fn overlaid(&self) -> bool {
        self.commands.is_some()
            || self.recall.is_some()
            || self.editor.is_some()
            || self.peer_handoff.is_some()
            || self.reviewing_copy()
    }

    /// For what takes the focus itself.
    pub(super) fn leave_overlays(&mut self, cx: &App) {
        self.clear_handoff();
        self.commands = None;
        self.forget_recall(cx);
    }

    pub(super) fn close_commands(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.commands.is_some() {
            self.pick(&Pick::Cancel, window, cx);
        }
    }

    fn pick(&mut self, pick: &Pick, w: &mut Window, cx: &mut Context<Self>) {
        let Some(commands) = self.commands.take() else {
            return;
        };
        // Loading saved threads can replace the chat that had focus.
        let present = self.spaces[self.active].threads.contains(&commands.chat);
        if let Some(focus) = commands.previous.filter(|_| present) {
            focus.focus(w, cx);
        } else {
            self.focus_page(w, cx);
        }
        cx.notify();
        let View::Search(_, actions) = &commands.view else {
            return;
        };
        let action = match pick {
            Pick::Cancel => return,
            Pick::Index(index) => actions.get(*index),
            Pick::File(_) => None,
            Pick::Words(words) => return self.recall_for(words, w, cx),
        };
        match action {
            Some(Destination::Delegate) if present => self.choose_delegate(w, cx),
            Some(Destination::StartTask(choice)) if present => {
                self.start_task(commands.chat, choice, w, cx)
            }
            Some(Destination::LocalAgent) => {
                self.open_panel(Panel::Subscriptions, w, cx);
                self.add_agent(w, cx);
            }
            Some(Destination::OpenPrompt) => self.open_prompt_link_dialog(w, cx),
            Some(Destination::CopyPrompt(with_repo)) => {
                if present {
                    self.copy_prompt_link(&commands.chat, *with_repo, w, cx);
                }
            }
            Some(Destination::Server) => self.switch_environment(w, cx),
            Some(Destination::CopyThread) if present => self.review_copy(commands.chat, w, cx),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            Some(Destination::Browser) => self.open_browser(None, w, cx),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            Some(Destination::Preview(action)) => self.browser_command(*action, w, cx),
            #[cfg(target_os = "macos")]
            Some(Destination::Snapshot) => {
                if present {
                    self.take_snapshot(w, cx);
                }
            }
            #[cfg(target_os = "macos")]
            Some(Destination::Dictate) if present => {
                if let Some(field) = commands.chat.read(cx).draft_field() {
                    field.focus_handle(cx).focus(w, cx);
                }
                self.toggle_voice(w, cx);
            }
            #[cfg(target_os = "macos")]
            Some(Destination::Dictate) => {}
            #[cfg(target_os = "macos")]
            Some(Destination::ReadAloud) => {
                if present {
                    self.toggle_read_aloud(w, cx);
                }
            }
            #[cfg(target_os = "macos")]
            Some(Destination::PauseReading) => {
                if present {
                    self.pause_read_aloud(cx);
                }
            }
            Some(Destination::History(forward)) => self.travel(*forward, w, cx),
            Some(Destination::New) => self.new_thread(w, cx),
            Some(Destination::Scratch) => self.new_scratch(w, cx),
            Some(Destination::Triage) => self.triage(w, cx),
            Some(Destination::Recall) => self.toggle_recall(w, cx),
            Some(Destination::Make) => {
                self.slide = None;
                self.welcome_step(super::welcome::Step::New, w, cx);
            }
            Some(Destination::Clone) => self.open_clone(w, cx),
            Some(Destination::Add) => self.choose_folder(w, cx),
            Some(Destination::Worktrees) if present => {
                self.choose_worktree(super::finder::Purpose::Filter, w, cx)
            }
            Some(Destination::OpenWorktree(tree, purpose)) if present => {
                self.review_worktree(tree, *purpose, w, cx)
            }
            Some(Destination::Settings) => self.open_settings(w, cx),
            Some(Destination::Themes) => self.open_themes(w, cx),
            Some(Destination::Appearance) => self.cycle_appearance(w, cx),
            Some(Destination::Popout) => self.toggle_popout(commands.chat.clone(), w, cx),
            Some(Destination::Panel(Panel::Issues)) => self.show_issues(w, cx),
            Some(Destination::Panel(Panel::Renders)) => self.open_renders(w, cx),
            Some(Destination::Panel(Panel::Move)) => self.open_moves(w, cx),
            Some(Destination::Panel(panel)) => self.open_panel(*panel, w, cx),
            Some(Destination::Welcome) => {
                self.slide = None;
                self.welcome_step(super::welcome::Step::Accounts, w, cx);
            }
            Some(Destination::Profile) => self.open_profile(w, cx),
            Some(Destination::Graph) => self.show(Page::Graph, w, cx),
            Some(Destination::Board) => self.toggle_talk(w, cx),
            Some(Destination::TeamMessages) => self.open_messages(cx),
            Some(Destination::Sidebar) => self.toggle_sidebar(w, cx),
            Some(Destination::FilterProjects) => self.open_finder(w, cx),
            Some(Destination::AllProjects) => self.clear_project_filter(w, cx),
            Some(Destination::Inbox) => self.toggle_inbox(w, cx),
            Some(Destination::Space(path)) => {
                if let Some(i) = self.spaces.iter().position(|s| &s.project.root == path) {
                    self.inbox.scope = super::inbox::Scope::Project;
                    self.switch(i, w, cx);
                }
            }
            Some(Destination::Thread(thread)) => self.open_thread(thread, w, cx),
            Some(Destination::NewTopic) => self.name_topic(commands.chat, w, cx),
            Some(Destination::JoinTopic(source, group)) => {
                self.join_topic(&commands.chat, source, group, cx);
            }
            Some(Destination::LeaveTopic(group)) => self.leave_topic(&commands.chat, group, cx),
            Some(Destination::SnoozeTopic(selection)) => {
                self.snooze_topic(&commands.chat, selection, cx);
            }
            Some(Destination::Waiting) => self.next_waiting(w, cx),
            Some(Destination::SendBackground(prompt)) => {
                self.send_background(&commands.chat, Some(prompt), w, cx);
            }
            Some(Destination::Stash(request)) if present => {
                self.prompt_stash(commands.chat, *request, w, cx);
            }
            Some(Destination::EditHere(target)) => {
                if self.chat_in_front(w, cx).as_ref() == Some(&commands.chat)
                    && let Some(files) = commands.chat.read(cx).editable_files()
                {
                    files.update(cx, |files, cx| files.edit_here(target, cx));
                }
            }
            _ => {
                let space = &self.spaces[self.active];
                if !space
                    .panes(cx)
                    .iter()
                    .any(|i| space.threads[*i] == commands.chat)
                {
                    return;
                }
                self.show(Page::Chat, w, cx);
                commands.chat.update(cx, |chat, cx| match (action, pick) {
                    (Some(Destination::PanelAction(action)), _) => chat.panel_action(action, w, cx),
                    (Some(Destination::Open(tool)), _) => chat.open_tool(*tool, w, cx),
                    (Some(Destination::Changes), _) => chat.open_review(w, cx),
                    (Some(Destination::Bring), _) => chat.ask_to_bring(w, cx),
                    (Some(Destination::StartOver), _) => chat.start_over(cx),
                    (Some(Destination::SideChat), _) => chat.new_side_chat(cx),
                    (Some(Destination::Fork(reply)), _) => chat.fork_reply(*reply, cx),
                    (Some(Destination::Settle), _) => chat.toggle_settled(cx),
                    (Some(Destination::Organize(choice)), _) => (choice.act)(chat, w, cx),
                    (Some(Destination::Back), _) => chat.leave_tool(w, cx),
                    (Some(Destination::Model), _) => chat.choose_model(w, cx),
                    (Some(Destination::Plan), _) => chat.toggle_plan(cx),
                    (Some(Destination::Workspace), _) => chat.toggle_workspace(w, cx),
                    (Some(Destination::ResumeQueue), _) => chat.resume_queue(w, cx),
                    (Some(&Destination::EditQueued(number)), _) => {
                        chat.rewrite_queued(number, w, cx);
                    }
                    (Some(&Destination::RemoveQueued(number)), _) => chat.remove_queued(number, cx),
                    (Some(&Destination::MoveQueued(number)), _) => {
                        chat.move_queued(number, None, cx)
                    }
                    (Some(Destination::Permissions), _) => chat.choose_permissions(w, cx),
                    (Some(Destination::Pictures), _) => chat.choose_pictures(w, cx),
                    (Some(Destination::Pin), _) => chat.toggle_pin(cx),
                    (Some(Destination::Rename), _) => chat.start_rename(w, cx),
                    (_, Pick::File(path)) => chat.open_file(path.clone(), None, w, cx),
                    _ => {}
                });
            }
        }
    }

    pub(super) fn command_overlay(&self, cx: &mut Context<Self>) -> Option<Div> {
        let commands = self.commands.as_ref()?;
        let panel = match &commands.view {
            View::Search(view, _) => div().w(px(580.)).h(px(360.)).child(view.clone()),
            View::NewTopic(form) => form.render(&commands.chat, cx),
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .id("dismiss-commands")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .bg(rgba(0x07070c88))
                        .acts_on(Fixed)
                        .on_click(cx.listener(|this, _, w, cx| this.pick(&Pick::Cancel, w, cx))),
                )
                .child(panel.occlude().shadow_lg()),
        )
    }
}
