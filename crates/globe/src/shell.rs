//! Each space keeps its own transcript, graph camera and theme. Folders are
//! watched by what shows their files, and only while it is on screen.

use crate::{
    chat::{
        Chat,
        scratch::{Origin, Scratch},
    },
    glyph::{self, Glyph},
    graph::{Graph, OpenFile},
    icon::Icon,
    models::{Catalog, Model},
    motion::{self, Motion, reduce_motion},
    placement::Placement,
    press::{Fixed, Press},
    spaces::{Intent, Project, Saver, Settings, Swipe},
    text_size::{LargerText, SmallerText, TextSize, UsualTextSize},
    theme::{self, Theme},
    ui::{self, button},
    work::{self, Part},
};
use connect::{Asking, GlobeConnect};
use globe_core::{login_shell, runtime::Own};
use globe_engine::engine::{Engine, Feed};
use globe_host::Say;
use gpui::{prelude::*, *};
pub(crate) use host::{At, Claim};
pub(crate) use leave::close_all;
pub(crate) use notify::expect_click;
use pane::{Pane, reusable};
use phone::PhoneAccess;
use settings::Panel;
use startup::OpenedFolder;
pub(crate) use startup::Startup;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
use subscriptions::Subscriptions;
pub(crate) use switcher::project_badge;
use usage::{OpenThread, UsageView};

actions!(
    globe,
    [
        OpenCommands,
        OpenBoard,
        OpenSettings,
        OpenSchedules,
        OpenWorkflows,
        OpenRepositories,
        OpenIssues,
        PopOutThread,
        ChangeTheme,
        ChangeAppearance,
        OpenDevices,
        OpenRenders,
        OpenUpdates,
        OpenTools,
        GitHubSettings,
        ImportProjects,
        ShowWelcome,
        ToggleSidebar,
        ToggleTerminal,
        NewThread,
        NewScratch,
        SettleThread,
        PreviousSpace,
        NextSpace,
        NextThread,
        NextWaiting,
        LastThread,
        CloseWindow,
        PreviousThread,
        PaneLeft,
        PaneRight,
        EditSpace,
        SendBackground,
        DelegateDraft,
        AllowRequest,
        DenyRequest,
        StopReply,
        TakeBack,
        ShowShortcuts,
        Quit,
        StopAndQuit
    ]
);

#[cfg(any(target_os = "macos", target_os = "linux"))]
actions!(globe, [OpenBrowser]);

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[derive(Clone, PartialEq, Action)]
#[action(no_json)]
pub(crate) struct PreviewAddress(pub String);

/// The keys that allow a request, as its button shows them.
pub(crate) fn allow_keys(cx: &App) -> String {
    shortcuts::label(&AllowRequest, cx)
}

/// The keys that decline a request, as its button shows them.
pub(crate) fn deny_keys(cx: &App) -> String {
    shortcuts::label(&DenyRequest, cx)
}

/// The keys that settle a thread, as a menu shows them.
pub(crate) fn settle_keys(cx: &App) -> String {
    shortcuts::label(&SettleThread, cx)
}

/// The keys that open the terminal, as a tooltip shows them.
pub(crate) fn terminal_keys(cx: &App) -> String {
    shortcuts::label(&ToggleTerminal, cx)
}

pub(crate) fn register_menu(cx: &mut App) {
    shortcuts::bind(cx);
    cx.on_action(|_: &Quit, cx| leave::quit(cx));
    cx.on_action(|_: &StopAndQuit, cx| leave::stop_and_quit(cx));
    refresh_menus(cx);
}

fn refresh_menus(cx: &App) {
    use gpui_base::input::{Copy, Cut, Paste, SelectAll};
    cx.set_menus([
        Menu::new("Globe ADE").items([
            MenuItem::action("Command bar…", OpenCommands),
            MenuItem::action("Message board", OpenBoard),
            MenuItem::action("New thread", NewThread),
            MenuItem::action("New thread without a project", NewScratch),
            MenuItem::action("Stash or restore prompt", stash::StashPrompt),
            MenuItem::action("Open prompt link…", prompt_links::OpenPromptLink),
            MenuItem::action("Copy prompt link", prompt_links::CopyPromptLink),
            MenuItem::action(
                "Copy prompt link with repository and model",
                prompt_links::CopyPromptLinkWithRepo,
            ),
            MenuItem::action("Delegate draft…", DelegateDraft),
            #[cfg(target_os = "macos")]
            MenuItem::action("Start or stop dictation", voice::ToggleVoice),
            #[cfg(target_os = "macos")]
            MenuItem::action("Read latest reply aloud or stop", voice::ToggleReadAloud),
            #[cfg(target_os = "macos")]
            MenuItem::action("Pause or resume reading", voice::PauseReadAloud),
            #[cfg(target_os = "macos")]
            MenuItem::action("Attach window snapshot…", snapshots::TakeSnapshot),
            MenuItem::action("Go back", navigation::GoBack),
            MenuItem::action("Go forward", navigation::GoForward),
            MenuItem::action("Next thread", NextThread),
            MenuItem::action("Previous thread", PreviousThread),
            MenuItem::action("Next thread that needs you", NextWaiting),
            MenuItem::action("Last thread", LastThread),
            MenuItem::action("Settle or reopen thread", SettleThread),
            MenuItem::action("Toggle terminal", ToggleTerminal),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            MenuItem::action("Open browser…", OpenBrowser),
            MenuItem::action("Repositories…", OpenRepositories),
            MenuItem::action("Issues…", OpenIssues),
            MenuItem::action("Devices…", OpenDevices),
            MenuItem::action("Tools and skills…", OpenTools),
            MenuItem::action("Updates…", OpenUpdates),
            MenuItem::action("Visuals…", OpenRenders),
            MenuItem::action("Scheduled tasks…", OpenSchedules),
            MenuItem::action("Workflows…", OpenWorkflows),
            MenuItem::action("Find in thread…", reading::Find),
            MenuItem::action("Find in all threads…", reading::FindEverywhere),
            MenuItem::action("Larger text", LargerText),
            MenuItem::action("Smaller text", SmallerText),
            MenuItem::action("Usual text size", UsualTextSize),
            MenuItem::action("Import projects…", ImportProjects),
            MenuItem::action("Switch environment", server::SwitchEnvironment),
            MenuItem::action("Welcome to Globe ADE…", ShowWelcome),
            MenuItem::action("Toggle sidebar", ToggleSidebar),
            MenuItem::action("Next project", NextSpace),
            MenuItem::action("Previous project", PreviousSpace),
            MenuItem::action("Edit project…", EditSpace),
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::action("Keyboard shortcuts", ShowShortcuts),
            MenuItem::separator(),
            MenuItem::action("Close window", CloseWindow),
            MenuItem::action("Stop All Agents and Quit", StopAndQuit),
            MenuItem::action("Quit Globe ADE", Quit),
        ]),
        Menu::new("Edit").items([
            MenuItem::action("Cut", Cut),
            MenuItem::action("Copy", Copy),
            MenuItem::action("Paste", Paste),
            MenuItem::separator(),
            MenuItem::action("Select All", SelectAll),
        ]),
    ]);
}

const SIDEBAR_TOP: Pixels = px(44.);
const CARD_INSET: Pixels = px(8.);
/// As many removed spaces as Globe remembers.
const REMEMBERED: usize = 20;
/// Moving a window tells of every step on the way.
const WINDOW_RESTS: Duration = Duration::from_millis(500);

fn fit_sidebar(width: Pixels, viewport: Pixels) -> Pixels {
    let room = viewport - CARD_INSET - px(448.);
    width.min(room).clamp(px(220.), px(480.))
}

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Board(board::Spot),
    Graph,
    Chat,
}

struct Space {
    project: Project,
    origin: Origin,
    environment: Entity<crate::environment::Environment>,
    graph: Entity<Graph>,
    page: Page,
    board: Entity<board::Board>,
    places: HashMap<board::Place, Entity<board::Channel>>,
    glance: board::Glance,
    threads: Vec<Entity<Chat>>,
    side_panel: Option<(EntityId, EntityId)>,
    pane_scroll: ScrollHandle,
    /// How wide the row of panes was when it last drew.
    pane_room: Rc<Cell<Pixels>>,
    column: Entity<Pane>,
    list_scroll: ScrollHandle,
    selected: usize,
    /// The sidebar has yet to scroll to the thread that was opened without a
    /// click on its row.
    reveal: bool,
    restore_latest: bool,
    show_snoozed: bool,
    show_settled: bool,
}

impl Space {
    /// The graph lives as long as its space, so its id names the space.
    fn id(&self) -> EntityId {
        self.graph.entity_id()
    }

    fn shutdown(&self, cx: &mut App) {
        for thread in &self.threads {
            thread.update(cx, |chat, _| chat.shutdown());
        }
    }
}

struct Slide {
    from: usize,
    direction: f32,
    start: Instant,
    offset: f32,
}

impl Slide {
    fn offset_at(&self, now: Instant) -> Option<f32> {
        let progress = now.saturating_duration_since(self.start).as_secs_f32() / 0.24;
        (progress < 1.).then(|| self.offset * (1. - progress).powi(3))
    }
}

struct SlideFrame {
    active_x: f32,
    other: Option<(usize, f32)>,
    palette: theme::Palette,
}

pub struct Shell {
    spaces: Vec<Space>,
    active: usize,
    switcher: Entity<Pane>,
    needs: board::NeedsPage,
    older: bool,
    board_name: String,
    username: String,
    elsewhere: Vec<crate::spaces::Elsewhere>,
    board_save: Option<Task<()>>,
    inbox: inbox::Inbox,
    icon: Icon,
    sidebar_width: Pixels,
    sidebar_collapsed: bool,
    sidebar_drag_offset: Option<Pixels>,
    peek: Option<peek::Peek>,
    finder: Option<finder::Finder>,
    thread_menu: Option<thread_menu::ThreadMenu>,
    popouts: popout::Popouts,
    visits: navigation::Visits,
    appearance: appearance::Appearance,
    /// The thread the user is dragging. It outlives the drag.
    lifted: Option<EntityId>,
    preferences: Option<PathBuf>,
    /// Owns every thread and what saves them, or holds copies of the host's.
    engine: Engine,
    host: host::Host,
    sharing: sharing::Sharing,
    grain: Arc<RenderImage>,
    welcome: Option<welcome::Step>,
    servers: server::Servers,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    browser: browser::Browser,
    #[cfg(target_os = "macos")]
    voice: voice::Voice,
    #[cfg(target_os = "macos")]
    snapshots: snapshots::Snapshots,
    workflows: workflows::Workflows,
    repositories: repositories::Repositories,
    issues: issues::Issues,
    tools: tools::Tools,
    updates: updates::Updates,
    renders: renders::Renders,
    moves: moves::Moves,
    devices: devices::Devices,
    ssh: ssh::Ssh,
    secrets: secrets::Secrets,
    forge_prompt: Option<String>,
    peer_handoff: Option<peer_handoff::Review>,
    approved_setup: Option<peer_handoff::ApprovedSetup>,
    generation: generation::Generation,
    prompt_links: prompt_links::PromptLinks,
    shortcuts: shortcuts::Shortcuts,
    service: service::Service,
    schedules: schedules::Schedules,
    editor: Option<Entity<crate::document::Document>>,
    placeholder: bool,
    making_scratch: bool,
    scratch_draft: Option<EntityId>,
    unavailable_scratch: Vec<Project>,
    new_project: Option<new_project::Form>,
    importing: Option<imports::Import>,
    panel: Option<Panel>,
    archive: Option<organization::Archive>,
    commands: Option<commands::Commands>,
    stash: Option<Task<()>>,
    delegating: std::collections::HashSet<EntityId>,
    /// The search through all threads.
    recall: Option<recall::Open>,
    /// Threads that go on from another one, while their copies are made.
    making: Vec<branch::Making>,
    recalled: Option<recall::Last>,
    /// The thread that was open before the one that is.
    last: Option<WeakEntity<Chat>>,
    scan: Option<Task<()>>,
    picker: Option<imports::Picker>,
    profile: Option<profile::Editor>,
    dial: dial::Dial,
    /// The page of Settings that is open.
    settings_scroll: ScrollHandle,
    page_scroll: ScrollHandle,
    focus: FocusHandle,
    subscriptions: Entity<Subscriptions>,
    usage: Entity<UsageView>,
    github_account: Entity<github_account::AccountView>,
    phone: Entity<PhoneAccess>,
    connect: Entity<GlobeConnect>,
    asking: Entity<Asking>,
    peer_computer: Option<Entity<peer_computer::PeerComputer>>,
    swipe: Swipe,
    /// The allow key has been pressed and not yet let go.
    /// The key of the last answer, until it comes up.
    answer_down: Option<String>,
    slide: Option<Slide>,
    error: Option<&'static str>,
    crashed: Option<startup::Crash>,
    unread: unread::Unread,
    /// What the sidebar said last about threads that a limit stopped.
    limited: RefCell<limits::Stopped>,
    /// The threads from which **Don’t** for all took the time.
    stayed: limits::Stopped,
    stayed_at: Option<Instant>,
    saver: Saver,
    project_change: Option<Arc<project_save::Pending>>,
    save_on_link: bool,
    /// Where the window is, for the next start.
    placement: Option<Placement>,
    placement_rests: Option<Task<()>>,
    removed: Vec<Project>,
    question: Option<leave::Question>,
    undo: Option<undo::Undo>,
    notify: notify::Notify,
    pulls: pulls::Pulls,
    pull_request_links_open_in_app: bool,
    activity: crate::chat::activity::Preferences,
    text_size: TextSize,
    motion: Motion,
    /// What Claude Code gets of the user's own setup, as it was last saved.
    own: Own,
    environment_workspace: Option<crate::spaces::ThreadEnvMode>,
    local_agents: Vec<globe_engine::models::LocalAgent>,
    agent_form: Option<agents::Form>,
}

impl Shell {
    #[cfg(test)]
    pub fn open(preferences: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new(Startup::begin(preferences), window, cx)
    }

    pub fn new(startup: Startup, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let test = cx.background_executor().is_test();
        let Startup {
            launch,
            folders,
            preferences,
            scratch,
            unavailable_scratch,
            first_run,
            damage,
            settings,
            worker,
            crashed,
            threads,
            phone,
            host,
            claim,
        } = startup;
        let engine = match host {
            Some(_) => Engine::linked(worker),
            None => Engine::new(worker),
        };
        engine.set_thread_groups_enabled(settings.thread_groups_enabled);
        let host = host::Host::new(host, claim);
        if !test {
            // Decoding the artwork for the Dock takes longer than building the
            // shell. The second callback runs once the first frame is on screen.
            cx.on_next_frame(window, |_, window, cx| {
                cx.on_next_frame(window, |this, _, _| this.icon.apply());
            });
        }
        let focus = cx.focus_handle();
        let phone = cx.new(|cx| PhoneAccess::new(engine.clone(), phone, host.apart(), cx));
        let connect = cx.new(|cx| GlobeConnect::new(engine.clone(), phone.clone(), cx));
        let asking = cx.new(|cx| Asking::new(connect.clone(), focus.clone(), window, cx));
        cx.subscribe_in(&connect, window, Self::open_computer)
            .detach();
        let mut this = Self {
            spaces: Vec::new(),
            active: settings.active,
            switcher: Self::pane(Self::switcher, cx),
            needs: board::NeedsPage::new(Self::pane(Self::needs_page, cx)),
            older: false,
            board_name: String::new(),
            username: settings.username,
            elsewhere: settings.elsewhere,
            board_save: None,
            inbox: inbox::Inbox::default(),
            icon: settings.icon,
            sidebar_width: settings.sidebar_width,
            // A collapsed sidebar would hide what went wrong.
            sidebar_collapsed: settings.sidebar_collapsed
                && damage.is_none()
                && crashed.is_none()
                && unavailable_scratch.is_empty(),
            sidebar_drag_offset: None,
            peek: None,
            finder: None,
            thread_menu: None,
            popouts: popout::Popouts::new(settings.popout_windows),
            visits: Default::default(),
            appearance: Default::default(),
            lifted: None,
            phone,
            connect,
            asking,
            peer_computer: None,
            usage: cx.new(|cx| UsageView::new(engine.archive(), cx)),
            engine,
            host,
            sharing: sharing::Sharing::default(),
            preferences,
            grain: theme::dither(),
            welcome: None,
            servers: server::Servers::new(settings.server_routes),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            browser: Default::default(),
            #[cfg(target_os = "macos")]
            voice: Default::default(),
            #[cfg(target_os = "macos")]
            snapshots: Default::default(),
            workflows: Default::default(),
            repositories: Default::default(),
            issues: Default::default(),
            tools: Default::default(),
            updates: Default::default(),
            renders: Default::default(),
            moves: Default::default(),
            devices: Default::default(),
            ssh: ssh::Ssh::new(window, cx),
            secrets: Default::default(),
            forge_prompt: None,
            peer_handoff: None,
            approved_setup: None,
            generation: Default::default(),
            prompt_links: Default::default(),
            shortcuts: Default::default(),
            service: Default::default(),
            schedules: Default::default(),
            editor: None,
            placeholder: first_run,
            making_scratch: false,
            scratch_draft: None,
            unavailable_scratch,
            new_project: None,
            importing: None,
            panel: None,
            archive: None,
            commands: None,
            stash: None,
            delegating: Default::default(),
            recall: None,
            making: Vec::new(),
            recalled: None,
            last: None,
            scan: None,
            picker: None,
            profile: None,
            dial: dial::Dial::new(cx),
            settings_scroll: ScrollHandle::new(),
            page_scroll: ScrollHandle::new(),
            focus,
            subscriptions: cx.new(Subscriptions::new),
            github_account: cx.new(github_account::AccountView::new),
            swipe: Swipe::default(),
            answer_down: None,
            slide: None,
            error: None,
            crashed,
            unread: unread::Unread::new(damage),
            limited: RefCell::default(),
            stayed: Vec::new(),
            stayed_at: None,
            saver: Saver::new(cx.background_executor().clone()),
            project_change: None,
            save_on_link: false,
            placement: settings.window,
            placement_rests: None,
            removed: settings.removed,
            question: None,
            undo: None,
            notify: notify::Notify::new(settings.notify, settings.stay_awake),
            pulls: pulls::Pulls::default(),
            pull_request_links_open_in_app: settings.pull_request_links_open_in_app,
            activity: settings.activity,
            text_size: settings.text_size,
            motion: settings.motion,
            own: settings.own,
            environment_workspace: settings.workspace,
            local_agents: settings.local_agents,
            agent_form: None,
        };
        cx.update_global(|catalog: &mut Catalog, _| {
            catalog.set_own(settings.own);
            catalog.set_local_agents(this.local_agents.clone());
        });
        cx.set_global(this.text_size);
        cx.set_global(this.activity);
        this.load_appearance(window, cx);
        this.follow_popouts(window, cx);
        this.motion.choose(cx);
        if let Some(scratch) = scratch {
            cx.set_global(scratch);
        }
        for project in settings.projects {
            this.insert(project, window, cx);
        }
        this.share_spaces();
        if !test {
            // After the spaces, which can't supply an agent's program.
            login_shell::learn();
            crate::open::look_for_editor(cx);
            crate::models::refresh(cx);
        }
        for (index, reply) in threads {
            this.receive_threads(index, reply, window, cx);
        }
        Self::settle_idle_threads(cx);
        this.load_shortcuts(cx);
        this.load_hidden_skills(cx);
        this.load_generation(cx);
        this.load_suggestions(cx);
        // Outside the settings, only a chat shows model names, and it draws itself.
        crate::models::share(&this.engine, cx);
        this.follow_engine(window, cx);
        this.link(window, cx);
        this.follow_saves(cx);
        let shell = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            let asks = shell.update(cx, |shell, cx| shell.stays_open(window, cx));
            !asks.unwrap_or(false)
        });
        cx.observe_window_bounds(window, |this, window, cx| this.follow_window(window, cx))
            .detach();
        let titles = cx.weak_entity();
        this.usage.update(cx, |view, _| {
            view.titles = Some(Rc::new(move |cx| {
                let Some(shell) = titles.upgrade() else {
                    return HashMap::new();
                };
                let threads = shell.read(cx).spaces.iter().flat_map(|s| &s.threads);
                let named = threads.map(|chat| {
                    let chat = chat.read(cx);
                    (chat.id().to_owned(), chat.summary().title.into_owned())
                });
                named.collect()
            }));
        });
        cx.subscribe_in(
            &this.usage,
            window,
            |shell, _, OpenThread(id), window, cx| {
                shell.open_told(id.clone(), window, cx);
            },
        )
        .detach();
        cx.observe_global::<crate::usage::Plans>(|shell, cx| shell.follow_limits(cx))
            .detach();
        // The rows name times.
        cx.observe_global::<crate::usage::Zone>(|_, cx| cx.notify())
            .detach();
        cx.observe_global::<Catalog>(|shell, cx| {
            crate::models::share(&shell.engine, cx);
            let own = cx.global::<Catalog>().own();
            if std::mem::replace(&mut shell.own, own) != own {
                shell.save();
            }
            if shell.panel.is_some() {
                cx.notify();
            }
        })
        .detach();
        cx.observe_window_activation(window, |shell, window, cx| {
            Self::see(cx);
            if !window.is_window_active() {
                shell.finish_recent(false, window, cx);
            }
            shell.sync_appearance(window, cx);
            shell.look_at_board(window, cx);
        })
        .detach();
        cx.observe_window_appearance(window, |shell, window, cx| {
            Self::see(cx);
            shell.sync_appearance(window, cx);
        })
        .detach();
        cx.on_release(Self::shutdown).detach();
        cx.on_app_quit(|this, cx| {
            this.shutdown(cx);
            async {}
        })
        .detach();
        // A button that was pressed with a key can go away with that, as **Try again**
        // does. Without a focus, no shortcut works any more.
        cx.on_focus_lost(window, |_, window, cx| {
            // This runs while a frame is drawn. What gets the focus there takes no text
            // before the next one, and nothing asks for that.
            let lost = window.focused(cx);
            cx.defer_in(window, move |shell, window, cx| {
                if window.focused(cx) == lost {
                    if shell.refocus_connect(window, cx) {
                        return;
                    }
                    if let Some(editor) = &shell.editor {
                        if shell.question.is_none() {
                            editor.focus_handle(cx).focus(window, cx);
                        }
                    } else {
                        shell.focus_message(window, cx);
                    }
                }
            });
        })
        .detach();
        Self::follow_return(window, cx);
        Self::follow_attention(window, cx);
        Self::follow_pulls(window, cx);
        if launch.missing {
            this.error = Some("Couldn’t find the folder that Globe ADE was started with");
        } else if !this.unavailable_scratch.is_empty() {
            this.error = Some(
                "Some scratch folders are missing or have been redirected. Restore the original folders and restart Globe to reopen those threads.",
            );
        }
        if first_run && folders.is_empty() {
            this.welcome_step(welcome::Step::Accounts, window, cx);
        } else {
            this.activate(window, cx);
            this.add_projects(folders, Default::default(), window, cx);
        }
        this.open_clicked(window, cx);
        if launch.connect {
            this.switch_environment(window, cx);
        }
        this
    }

    /// Someone who left for the system's settings may have asked for more contrast,
    /// or for less motion.
    fn see(cx: &mut App) {
        let looks = ui::look_again();
        if looks {
            crate::live::colour_code(cx);
        }
        if motion::look_again(cx) || looks {
            cx.refresh_windows();
        }
    }

    fn pane(
        draw: fn(&mut Self, EntityId, &mut Window, &mut Context<Self>) -> AnyElement,
        cx: &mut Context<Self>,
    ) -> Entity<Pane> {
        let shell = cx.entity();
        cx.new(|cx| Pane::new(&shell, draw, cx))
    }

    /// Passes on what the engine says about threads no chat listens to, and
    /// about those another client started.
    fn follow_engine(&self, window: &mut Window, cx: &mut Context<Self>) {
        let feed = self.engine.feed();
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(told) = feed.recv().await {
                let heard = this.update_in(cx, |shell, window, cx| match told {
                    Feed::Thread(id) => {
                        let chats = shell.spaces.iter().flat_map(|space| &space.threads);
                        let chat = chats.into_iter().find(|chat| chat.read(cx).id() == id);
                        // Only the end of a reply is counted.
                        let ended = chat.is_none_or(|chat| !chat.read(cx).summary().busy);
                        if ended && shell.panel == Some(Panel::Usage) {
                            shell.usage.update(cx, |view, cx| view.check_soon(cx));
                        }
                        if let Some(chat) = chat.cloned() {
                            chat.update(cx, |_, cx| cx.notify());
                        }
                        shell.refresh_secrets(cx);
                        shell.refresh_device_request(cx);
                    }
                    Feed::Created(thread) => shell.show_created(&thread, window, cx),
                    Feed::Lost => {
                        shell.approved_setup = None;
                        if shell.peer_handoff.is_some() {
                            shell.clear_handoff();
                            shell.focus_page(window, cx);
                        }
                        shell.forge_prompt = None;
                        shell.close_devices(cx);
                        shell.clear_theme_tool(cx);
                        shell.secrets.clear();
                        shell.lost(window, cx)
                    }
                    Feed::Visuals { thread } => shell.visuals_changed(&thread, window, cx),
                    Feed::DesktopTool { id, thread, action } => {
                        use globe_engine::engine::cli::DesktopAction;
                        match action {
                            action @ (DesktopAction::Browser(_) | DesktopAction::HtmlPreview(_)) => {
                                #[cfg(any(target_os = "macos", target_os = "linux"))]
                                shell.request_preview(id, thread, action, window, cx);
                                #[cfg(not(any(target_os = "macos", target_os = "linux")))]
                                {
                                    let _ = (thread, action);
                                    shell.engine.answer_desktop_tool(id, Err("Browser control requires Linux or macOS.".into()));
                                }
                            }
                            DesktopAction::Forge(request) => {
                                let host = shell.engine.clone();
                                shell.confirm_forge(id.clone(), thread, *request, window, cx, move |result| {
                                    host.answer_desktop_tool(id, result);
                                });
                            }
                            DesktopAction::Secret(request) => shell.request_secret(id, thread, *request, window, cx),
                            DesktopAction::DevicePair { secret_ref } => shell.offer_pairing(id, thread, secret_ref, window, cx),
                            DesktopAction::EnvironmentPreferences(action) => shell.environment_preferences_tool(id, thread, action, window, cx),
                            DesktopAction::McpServers(action) => shell.mcp_servers_tool(id, thread, mcp_servers::Review::Settings(action), window, cx),
                            DesktopAction::PeerLink(action) => shell.mcp_servers_tool(id, thread, mcp_servers::Review::Peer(action), window, cx),
                            DesktopAction::PeerDestination { project, choices } => {
                                let host = shell.engine.clone();
                                let request = peer_handoff::Request::Destination { project, choices };
                                shell.review_handoff(id.clone(), thread, request, window, cx, move |result| {
                                    host.answer_desktop_tool(id, result);
                                });
                            }
                            DesktopAction::PeerHandoff { project, source_thread, destination, title, copy, continuation_prompt, has_patch } => {
                                let host = shell.engine.clone();
                                let request = peer_handoff::Request::Copy { project, source_thread, destination, title, copy, continuation_prompt, has_patch };
                                shell.review_handoff(id.clone(), thread, request, window, cx, move |result| {
                                    host.answer_desktop_tool(id, result);
                                });
                            }
                            DesktopAction::QueueSetup(request, folder) => {
                                shell.queue_setup(id, thread, *request, folder, window, cx);
                            }
                            DesktopAction::WorktreeSetup(review) => {
                                let host = shell.engine.clone();
                                shell.review_handoff(id.clone(), thread, peer_handoff::Request::Setup(review), window, cx, move |result| {
                                    host.answer_desktop_tool(id, result);
                                });
                            }
                            DesktopAction::ProjectDelete(request) => shell.confirm_project_delete(id, thread, *request, window, cx),
                            DesktopAction::ProjectCreate(request) => shell.confirm_project_create(id, thread, *request, window, cx),
                            DesktopAction::ProjectClone { project, source, destination } => {
                                let host = shell.engine.clone();
                                let request = project_clone::Review { project, source, destination };
                                shell.confirm_clone(id.clone(), thread, request, window, cx, move |result| {
                                    host.answer_desktop_tool(id, result);
                                });
                            }
                            DesktopAction::ProjectUpdate(request) => {
                                let host = shell.engine.clone();
                                shell.confirm_project_update(id.clone(), thread, *request, window, cx, move |result| {
                                    host.answer_desktop_tool(id, result);
                                });
                            }
                            DesktopAction::Devices(request) => shell.request_device(id, thread, *request, window, cx),
                            DesktopAction::Theme(action) => shell.theme_tool(id, thread, action, window, cx),
                            DesktopAction::Confirm(request) => {
                                let host = shell.engine.clone();
                                shell.confirm_action(id.clone(), thread, *request, window, cx, move |result| {
                                    host.answer_desktop_tool(id, result);
                                });
                            }
                            DesktopAction::Cancel => {
                                shell.cancel_setup(&id);
                                shell.finish_handoff(&id, None, window, cx);
                                if shell.forge_prompt.as_ref() == Some(&id) {
                                    shell.forge_prompt = None;
                                }
                                shell.cancel_device_request(&id, cx);
                                shell.cancel_theme_tool(&id, cx);
                                shell.cancel_secret(&id, cx);
                                shell.cancel_pairing_request(&id, cx);
                            }
                            DesktopAction::Schedule(spec) => {
                                let result = shell.propose_schedule(*spec, window, cx)
                                    .map(|()| serde_json::json!({"status":"awaitingUserConfirmation","scheduled":false}));
                                shell.engine.answer_desktop_tool(id, result);
                            }
                        }
                    }
                    Feed::Limits(provider, limits) => crate::usage::heard(provider, limits, cx),
                    Feed::Host(said) => match serde_json::from_value(said) {
                        Ok(Say::Board(told)) => shell.hear_board(told, cx),
                        Ok(Say::Connect(status)) => shell.hear_connect(status, cx),
                        Ok(Say::Phone(status)) => {
                            shell.phone.update(cx, |phone, cx| phone.report(status, cx));
                        }
                        Ok(Say::Open(thread)) => {
                            cx.activate(true);
                            window.activate_window();
                            shell.open_told(thread, window, cx);
                        }
                        Err(_) => {}
                    },
                });
                if heard.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Hears how each save of the spaces ended.
    fn follow_saves(&self, cx: &mut Context<Self>) {
        let outcomes = self.saver.outcomes.clone();
        cx.spawn(async move |this, cx| {
            while let Ok(outcome) = outcomes.recv().await {
                let heard = this.update(cx, |shell, cx| {
                    if outcome.is_ok() {
                        shell.link_saved_boards(cx);
                    }
                    let failed = outcome.err().map(|error| error.kind().to_string());
                    if shell.unread.unsaved != failed {
                        // A hidden sidebar would hide what went wrong.
                        shell.sidebar_collapsed &= failed.is_none();
                        shell.unread.unsaved = failed;
                        cx.notify();
                    }
                });
                if heard.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn follow_window(&mut self, window: &Window, cx: &mut Context<Self>) {
        let place = Some(Placement::of(window, cx));
        if self.placement == place {
            return;
        }
        self.placement = place;
        self.placement_rests = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(WINDOW_RESTS).await;
            let _ = this.update(cx, |shell, _| shell.save());
        }));
    }

    /// Gives a test shell somewhere to save.
    #[cfg(test)]
    fn use_storage(&mut self, root: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let engine = Engine::new(Some(crate::archive::Worker::start(root)));
        engine.set_thread_groups_enabled(self.engine.thread_groups_enabled());
        self.engine = engine;
        self.follow_engine(window, cx);
        crate::models::share(&self.engine, cx);
    }

    fn shutdown(&mut self, cx: &mut App) {
        self.notify.closing = true;
        if self.placement_rests.take().is_some() || self.board_save.is_some() {
            self.save();
        }
        self.saver.finish();
        for making in self.making.drain(..) {
            making.cancel();
        }
        // Revoke the window's connections before the engine leaves.
        self.clear_handoff();
        self.close_devices(cx);
        self.return_pool_leases();
        self.close_repositories();
        self.close_issues();
        self.secrets.clear();
        self.sharing.shutdown();
        self.ssh.shutdown();
        self.phone.update(cx, |phone, _| phone.shutdown());
        // Closing the window leaves everything to the host. Quitting ends it.
        if !(self.host.apart() && self.host.keep) {
            for chat in self.spaces.iter().flat_map(|space| &space.threads) {
                chat.update(cx, |chat, _| chat.stay());
            }
        }
        // A copy that is closed while it is linked closes the host's thread too,
        // so the link goes first.
        if self.host.apart() {
            for chat in self.spaces.iter().flat_map(|space| &space.threads) {
                chat.update(cx, |chat, _| {
                    chat.leave_queue();
                    chat.keep_comments();
                });
            }
            self.host.leave(&self.engine);
        } else {
            self.engine.shutdown();
        }
        for space in &self.spaces {
            space.shutdown(cx);
        }
    }

    fn insert(&mut self, mut project: Project, window: &mut Window, cx: &mut Context<Self>) {
        if Origin::of(&project.root, cx) == Origin::Project {
            project.profile.environment_workspace = self.environment_workspace;
        }
        self.insert_with_draft(project.new_thread(), project, window, cx);
    }

    fn insert_with_draft(
        &mut self,
        draft: crate::history::Record,
        project: Project,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let environment = cx.new(|_| project.profile.environment.clone());
        cx.observe(&environment, |shell, settings, cx| {
            if let Some(space) = shell.spaces.iter_mut().find(|s| s.environment == settings) {
                space.project.profile.environment = settings.read(cx).clone();
                shell.save();
                cx.notify();
            }
        })
        .detach();
        let graph = cx.new(|_| Graph::new(project.theme));
        cx.subscribe_in(&graph, window, |shell, _, OpenFile(path), window, cx| {
            shell.show(Page::Chat, window, cx);
            let chat = shell.focused_chat(window, cx);
            chat.update(cx, |chat, cx| {
                chat.open_file(path.clone(), None, window, cx)
            });
        })
        .detach();
        let chat = self.chat(
            draft,
            &project,
            environment.clone(),
            graph.clone(),
            window,
            cx,
        );
        self.spaces.push(Space {
            board: self.board(&project, window, cx),
            places: HashMap::new(),
            glance: board::Glance::default(),
            origin: Origin::of(&project.root, cx),
            project,
            environment,
            graph,
            page: Page::Chat,
            threads: vec![chat],
            side_panel: None,
            pane_scroll: ScrollHandle::new(),
            pane_room: Rc::default(),
            column: Self::pane(Self::space_column, cx),
            list_scroll: ScrollHandle::new(),
            selected: 0,
            reveal: false,
            // The thread on screen may be what Globe can't draw.
            restore_latest: self.crashed.is_none(),
            show_snoozed: false,
            show_settled: false,
        });
    }

    fn apply_default(&mut self, index: usize, model: Model, cx: &mut Context<Self>) {
        let space = &mut self.spaces[index];
        space.project.profile.model = model.clone();
        for chat in &space.threads {
            chat.update(cx, |chat, cx| chat.set_space_default(model.clone(), cx));
        }
        self.share_teams(cx);
        cx.notify();
    }

    fn set_instructions(&mut self, index: usize, answer: Option<bool>, cx: &mut Context<Self>) {
        let space = &mut self.spaces[index];
        space.project.instructions = answer;
        for chat in &space.threads {
            chat.update(cx, |chat, cx| chat.set_instructions(answer, cx));
        }
        if let Some(main) = space.places.get(&board::Place::Main) {
            main.update(cx, |main, cx| main.ask_about(Vec::new(), cx));
        }
        self.save();
        cx.notify();
    }

    /// Tells the engine what the spaces are, for its other clients.
    fn share_spaces(&self) {
        // The welcome has not yet opened or created a project.
        if self.placeholder {
            return;
        }
        self.engine.set_spaces(
            self.spaces
                .iter()
                .map(|space| project_save::shared(&space.project))
                .collect(),
        );
    }

    fn save(&mut self) {
        self.board_save = None;
        let Some(file) = &self.preferences else {
            self.share_spaces();
            return;
        };
        if self.welcome.is_some() || self.unread.holds_the_only_copy() {
            return;
        }
        let snapshot = Settings {
            active: self.active,
            username: self.username.clone(),
            elsewhere: self.elsewhere.clone(),
            icon: self.icon,
            sidebar_width: self.sidebar_width,
            sidebar_collapsed: self.sidebar_collapsed,
            notify: self.notify.on,
            stay_awake: self.notify.stay_awake,
            activity: self.activity,
            pull_request_links_open_in_app: self.pull_request_links_open_in_app,
            popout_windows: self.popouts.enabled,
            text_size: self.text_size,
            motion: self.motion,
            own: self.own,
            workspace: self.environment_workspace,
            thread_groups_enabled: self.engine.thread_groups_enabled(),
            local_agents: self.local_agents.clone(),
            server_routes: self.servers.saved.clone(),
            projects: self
                .spaces
                .iter()
                .map(|s| &s.project)
                .chain(&self.unavailable_scratch)
                .cloned()
                .collect(),
            window: self.placement.clone(),
            removed: self.removed.clone(),
        };
        // Some tests supply a settings file to an otherwise in-memory shell.
        if cfg!(test) && self.engine.archive().is_none() {
            self.share_spaces();
            let file = file.clone();
            self.saver.save(move || snapshot.save(&file));
            return;
        }
        let ticket = self.engine.prepare_spaces_save();
        self.save_on_link = !ticket.available();
        let count = self.spaces.len();
        let pending = self.project_change.clone();
        self.saver
            .save(move || project_save::write(ticket, snapshot, count, pending));
    }

    /// Shows the folder of the selected thread in the graph of its space.
    fn watch_selected(&mut self, cx: &mut Context<Self>) {
        let space = &self.spaces[self.active];
        let chat = space.threads[space.selected].read(cx);
        let (root, working) = (chat.working_directory(), chat.summary().busy);
        let graph = space.graph.clone();
        graph.update(cx, |graph, cx| graph.follow(root, working, cx));
    }

    fn activate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_settings_target(cx);
        self.look_at_board(window, cx);
        self.watch_selected(cx);
        self.focus_page(window, cx);
    }

    fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_finder(window, cx);
        self.sidebar_collapsed = !self.sidebar_collapsed;
        self.sidebar_drag_offset = None;
        self.peek = None;
        self.swipe = Swipe::default();
        self.slide = None;
        self.save();
        cx.notify();
    }

    fn can_slide(&self, cx: &App) -> bool {
        !self.all_projects()
            && !self.in_inbox()
            && self.panel.is_none()
            && self.sidebar_drag_offset.is_none()
            && !reduce_motion(cx)
    }

    fn change_project(&mut self, index: usize, cx: &mut Context<Self>) -> Option<usize> {
        if index == self.active || index >= self.spaces.len() {
            return None;
        }
        self.profile = None;
        self.finder = None;
        let from = self.active;
        self.touch_space(from);
        self.touch_space(index);
        self.spaces[from].graph.update(cx, |g, _| g.stop());
        self.active = index;
        if self.spaces[index].origin == Origin::Scratch && !self.in_inbox() {
            self.inbox.scope = inbox::Scope::All;
        }
        Some(from)
    }

    fn switch(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(from) = self.change_project(index, cx) else {
            return;
        };
        self.activate(window, cx);
        self.slide = self.can_slide(cx).then(|| Slide {
            from,
            direction: if index > from { 1. } else { -1. },
            start: cx.background_executor().now(),
            offset: if index > from { 1. } else { -1. }
                * f32::from(fit_sidebar(
                    self.sidebar_width,
                    window.viewport_size().width,
                )),
        });
        self.save();
        cx.notify();
    }

    /// Tests that set up an entire project in one GPUI update supply the same
    /// prepared folders as the picker and launcher.
    #[cfg(test)]
    fn open_folders(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let folders = OpenedFolder::read(paths, cx.try_global::<Scratch>());
        self.add_projects(folders, Default::default(), window, cx);
    }

    fn open_selected(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
        opened: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let scratch = cx.try_global::<Scratch>().cloned();
        let active = self.spaces[self.active].id();
        let read = cx.background_spawn(async move { OpenedFolder::read(paths, scratch.as_ref()) });
        cx.spawn_in(window, async move |this, cx| {
            let folders = read.await;
            let _ = this.update_in(cx, |shell, window, cx| {
                if shell.spaces[shell.active].id() != active || folders.is_empty() {
                    return;
                }
                shell.add_projects(folders, Default::default(), window, cx);
                opened(shell, window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn add_projects(
        &mut self,
        folders: Vec<OpenedFolder>,
        mut profiles: std::collections::BTreeMap<PathBuf, crate::spaces::Profile>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let count = self.spaces.len();
        let space = &self.spaces[self.active];
        let from = space.threads[space.selected].clone();
        let mut opened = false;
        let mut target = self.active;
        for OpenedFolder {
            root,
            workspace,
            initial_workspace,
        } in folders
        {
            if self.placeholder && !opened {
                self.spaces.remove(0).shutdown(cx);
            }
            opened = true;
            target = if let Some(i) = self.spaces.iter().position(|s| s.project.root == root) {
                i
            } else {
                let i = self.spaces.len();
                let profile = profiles.remove(&root);
                let known = self.removed.iter().position(|p| p.root == root);
                let mut project = match known {
                    Some(known) => self.removed.remove(known),
                    None => Project {
                        profile: crate::spaces::Profile {
                            workspace: initial_workspace,
                            ..self.initial_profile(cx)
                        },
                        root,
                        theme: self.free_theme(),
                        last_thread: None,
                        groups: Default::default(),
                        snoozed: Default::default(),
                        used_ms: 0,
                        instructions: None,
                    },
                };
                if known.is_none()
                    && let Some(mut profile) = profile
                {
                    profile.workspace = project.profile.workspace;
                    project.profile = profile;
                }
                project.profile.inherited_workspace = workspace;
                self.insert(project, window, cx);
                self.load_threads(i, window, cx);
                i
            };
        }
        if !opened {
            return;
        }
        // A request typed before there was a project belongs in the project.
        let typed = from.update(cx, |chat, cx| chat.take_scratch_draft(window, cx));
        if self.placeholder {
            self.active = target;
            self.finish_welcome(window, cx);
        } else if self.welcome.is_some() {
            self.switch(target, window, cx);
            self.finish_welcome(window, cx);
        } else if self.spaces.len() != count && target == self.active {
            self.save();
            cx.notify();
        } else {
            self.switch(target, window, cx);
        }
        for index in count..self.spaces.len() {
            if self.spaces[index].project.profile.board.opened {
                self.enable_board(index, cx);
            }
        }
        if let Some(text) = typed {
            self.new_in_project(window, cx);
            let space = &self.spaces[self.active];
            let chat = space.threads[space.selected].clone();
            chat.update(cx, |chat, cx| chat.give_draft(&text, window, cx));
        }
    }

    /// Colours that no other space has, as long as there are some.
    fn free_theme(&self) -> Theme {
        let count = self.spaces.len();
        let mut themes = (count..count + Theme::USUAL).map(Theme::for_space);
        let used = |theme: &Theme| self.spaces.iter().any(|s| s.project.theme == *theme);
        themes
            .find(|theme| !used(theme))
            .unwrap_or_else(|| Theme::for_space(count))
    }

    fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_folder(None, window, cx);
    }

    fn pick_folder(
        &mut self,
        purpose: Option<finder::Purpose>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let result = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: self.new_project.is_none() && purpose != Some(finder::Purpose::Start),
            prompt: Some(match self.new_project {
                Some(_) => "Choose".into(),
                None => "Open in Globe ADE".into(),
            }),
        });
        cx.spawn_in(window, async move |this, cx| {
            let paths = result.await;
            let _ = cx.update(|window, cx| {
                let _ = this.update(cx, |shell, cx| match paths {
                    Ok(Ok(Some(folders))) => {
                        // The new project form asks for a parent, not a project.
                        if let (Some(form), Some(path)) = (&mut shell.new_project, folders.first())
                        {
                            form.put_in(path);
                            cx.notify();
                            return;
                        }
                        let single = folders.len() == 1;
                        shell.open_selected(folders, window, cx, move |shell, window, cx| {
                            match purpose {
                                Some(finder::Purpose::Filter) => {
                                    shell.inbox.scope = if single {
                                        inbox::Scope::Project
                                    } else {
                                        inbox::Scope::All
                                    };
                                }
                                Some(finder::Purpose::Start) => shell.new_in_project(window, cx),
                                None => {}
                            }
                        });
                    }
                    Ok(Ok(None)) => {}
                    Ok(Err(error)) => {
                        shell.error = Some(no_picker(&error.to_string()));
                        shell.sidebar_collapsed = false;
                        cx.notify();
                    }
                    // The picker went away with the app.
                    Err(_) => {}
                });
            });
        })
        .detach();
    }

    fn find(&self, space: EntityId) -> Option<usize> {
        self.spaces.iter().position(|s| s.id() == space)
    }

    fn detach_space(&mut self, index: usize, cx: &mut Context<Self>) -> Project {
        self.slide = None;
        self.profile = None;
        let removed_active = self.active == index;
        let space = self.spaces.remove(index);
        self.sharing.project_removed(&space.project.root);
        for chat in &space.threads {
            chat.update(cx, |chat, _| chat.stay());
        }
        space.shutdown(cx);
        if self.active > index {
            self.active -= 1;
        }
        self.active = self.active.min(self.spaces.len() - 1);
        if removed_active || self.spaces.len() == 1 {
            self.inbox.scope = inbox::Scope::All;
        }
        space.project
    }

    fn remove(&mut self, space: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.find(space).filter(|_| self.spaces.len() > 1) else {
            return;
        };
        if self.deleting_project() {
            return;
        }
        let windows: Vec<_> = self.spaces[index]
            .threads
            .iter()
            .filter(|chat| self.popped(chat))
            .map(|chat| chat.entity_id())
            .collect();
        for id in windows {
            self.restore_popout(id, true, window, cx);
        }
        if self.spaces[index]
            .threads
            .iter()
            .any(|chat| self.popped(chat))
        {
            self.error =
                Some("Finish editing in the separate window before removing this project.");
            cx.notify();
            return;
        }
        let project = self.detach_space(index, cx);
        let root = project.root.clone();
        self.removed.retain(|project| project.root != root);
        self.removed.push(project);
        let extra = self.removed.len().saturating_sub(REMEMBERED);
        self.removed.drain(..extra);
        self.offer_space(root, index, cx);
        self.activate(window, cx);
        self.save();
        cx.notify();
    }

    fn on_swipe(&mut self, e: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlaid() || self.question.is_some() || cx.has_active_drag() {
            return;
        }
        if self.sidebar_drag_offset.is_some() {
            cx.stop_propagation();
            return;
        }
        let over_peek = self.over_peek(e.position.x, window);
        let space = &self.spaces[self.active];
        if self.spaces.len() < 2 && space.page != Page::Graph {
            return;
        }
        if space.page == Page::Chat
            && !over_peek
            && space.panes(cx).len() > 1
            && space.pane_scroll.max_offset().x > px(0.)
            && space.pane_scroll.bounds().contains(&e.position)
        {
            return;
        }
        // What is open in a chat scrolls sideways itself, or has nothing to do with spaces.
        // So does a wide table in a reply.
        let over_page = self.sidebar_collapsed || e.position.x >= self.sidebar_size(window).width;
        let scrolls_itself = |&chat: &usize| {
            let chat = space.threads[chat].read(cx);
            !chat.shows_only_chat(cx) || chat.has_table(e.position, cx)
        };
        if space.page == Page::Chat
            && !over_peek
            && over_page
            && space.panes(cx).iter().any(scrolls_itself)
        {
            return;
        }
        let now = cx.background_executor().now();
        let over_globe =
            space.page == Page::Graph && !over_peek && space.graph.read(cx).contains(e.position);
        let linux = cx.platform_info().os == OperatingSystem::Linux;
        let swiped = ScrollEvent {
            delta: Swipe::distance(e.delta, linux),
            ..e.clone()
        };
        match self.swipe.feed(&swiped, now, over_globe) {
            Intent::Rotate => space.graph.update(cx, |g, cx| g.scroll(e, now, cx)),
            Intent::Pass => return,
            Intent::Preview(dx) => {
                if self.can_slide(cx) {
                    self.slide = None;
                    let direction = if dx < 0. { 1 } else { -1 };
                    if let Some(index) = self.neighbor(direction, window, cx) {
                        self.slide = Some(Slide {
                            from: index,
                            direction: -(direction as f32),
                            start: now,
                            offset: dx,
                        });
                        cx.notify();
                    }
                }
            }
            Intent::Switch(direction) => {
                let offset = self
                    .slide
                    .as_ref()
                    .filter(|s| s.direction == -(direction as f32))
                    .and_then(|s| s.offset_at(now))
                    .unwrap_or(0.);
                if let Some(index) = self.neighbor(direction, window, cx) {
                    self.switch(index, window, cx);
                    if let Some(slide) = self.slide.as_mut() {
                        slide.offset += offset.clamp(-84., 84.);
                    }
                }
            }
            Intent::Consume => {}
        }
        cx.stop_propagation();
    }

    fn show(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        self.finder = None;
        let space = &mut self.spaces[self.active];
        self.swipe = Swipe::default();
        space.page = page;
        space.column.update(cx, |_, cx| cx.notify());
        space.graph.update(cx, |g, _| g.stop());
        self.focus_page(window, cx);
        cx.notify();
    }

    fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        let space = &mut self.spaces[self.active];
        space.project.theme = theme;
        space.graph.update(cx, |g, cx| {
            g.theme = theme;
            cx.notify()
        });
        self.save();
        cx.notify();
    }

    fn content(&self, index: usize, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let space = &self.spaces[index];
        let card = div()
            .debug_selector(|| "card".into())
            .size_full()
            .flex()
            .flex_col()
            .bg(ui::CARD)
            .overflow_hidden();
        if let Page::Board(spot) = space.page {
            return card.child(self.talk_content(index, spot, window));
        }
        if space.page == Page::Chat {
            return card.child(self.thread_content(index, window, cx));
        }
        let header = div()
            .on_mouse_down(MouseButton::Left, |event, window, _| {
                if event.click_count == 2 {
                    window.zoom_window();
                }
            })
            .h(ui::HEADER)
            .flex_shrink_0()
            .border_b_1()
            .border_color(ui::BORDER)
            .flex()
            .items_center()
            .pl(px(23.))
            .pr(px(14.))
            .text_size(px(13.))
            .child(
                div()
                    .truncate()
                    .max_w(relative(0.28))
                    .text_color(ui::MUTED)
                    .child(space.project.name()),
            )
            .child(div().text_color(ui::MUTED).child("   /   "))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Project graph"),
            )
            .child(div().flex_1())
            .child(
                button("back", "Back to chat")
                    .small()
                    .acts_on(Fixed)
                    .on_click(cx.listener(|this, _, window, cx| this.show(Page::Chat, window, cx))),
            );
        card.child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .pb(px(10.))
                    .child(space.graph.clone()),
            )
            .child(
                div()
                    .text_center()
                    .pb(px(18.))
                    .text_size(px(12.))
                    .text_color(ui::MUTED)
                    .child("Two-finger scroll to spin  ·  Click to stop  ·  Hover for a path"),
            )
    }

    /// The size of the open sidebar, also while the user drags its edge.
    fn sidebar_size(&self, window: &Window) -> Size<Pixels> {
        let viewport = content_size(window);
        let requested = self
            .sidebar_drag_offset
            .map_or(self.sidebar_width, |offset| {
                window.mouse_position().x - offset
            });
        size(fit_sidebar(requested, viewport.width), viewport.height)
    }

    fn space_sidebar(
        &self,
        index: usize,
        x: f32,
        sidebar: Size<Pixels>,
        window: &Window,
    ) -> Stateful<Div> {
        div()
            .id(("space-panel", index))
            .absolute()
            .top_0()
            .left(px(x))
            .size_full()
            .overflow_hidden()
            .child(self.sidebar(index, sidebar, window))
    }

    fn slide_frame(&mut self, width: Pixels, window: &mut Window, cx: &App) -> SlideFrame {
        let palette = self.spaces[self.active].project.theme.palette();
        if let Some(slide) = &self.slide
            && !reduce_motion(cx)
            && let Some(x) = slide.offset_at(cx.background_executor().now())
        {
            let width = f32::from(width);
            let other = self.spaces[slide.from].project.theme.palette();
            window.request_animation_frame();
            return SlideFrame {
                active_x: x,
                other: Some((slide.from, x - slide.direction * width)),
                palette: palette.blend(other, x.abs() / width),
            };
        }
        self.slide = None;
        SlideFrame {
            active_x: 0.,
            other: None,
            palette,
        }
    }

    fn sidebar_rail(
        &self,
        sidebar: Size<Pixels>,
        frame: &SlideFrame,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let panels = div()
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .when_some(frame.other, |s, (index, x)| {
                s.child(self.space_sidebar(index, x, sidebar, window))
            })
            .child(self.space_sidebar(self.active, frame.active_x, sidebar, window));
        div()
            .h_full()
            .w(sidebar.width)
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(ui::SIDEBAR)
            .border_r_1()
            .border_color(ui::BORDER)
            .child(panels)
            .when(!self.sidebar_collapsed, |rail| {
                let bar = self.undo_bar(cx);
                rail.children(bar.map(|bar| bar.mx(px(14.)).my(px(6.))))
            })
            .child(
                div()
                    .h(px(42.))
                    .flex_shrink_0()
                    .child(reusable(&self.switcher, window)),
            )
    }
}

const TITLE_HEIGHT: Pixels = px(36.);

fn needs_title_bar(window: &Window) -> bool {
    cfg!(target_os = "linux")
        && matches!(window.window_decorations(), Decorations::Client { .. })
        && !window.is_fullscreen()
}

fn content_size(window: &Window) -> Size<Pixels> {
    let mut size = window.viewport_size();
    if needs_title_bar(window) {
        size.height -= TITLE_HEIGHT;
    }
    size
}

/// Why there is no folder picker, and what to do about it.
fn no_picker(error: &str) -> &'static str {
    if error.contains("xdg-desktop-portal") {
        "This desktop has no folder picker. Install xdg-desktop-portal-gtk and sign in again, or \
         start Globe ADE in a terminal with a folder: globe ~/my-project"
    } else {
        "Couldn’t open the folder picker. Try again, or start Globe ADE in a terminal with a folder: \
         globe ~/my-project"
    }
}

fn window_button(
    id: &'static str,
    label: &'static str,
    icon: Glyph,
    action: fn(&mut Window),
) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .role(Role::Button)
        .aria_label(label)
        .w(px(40.))
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .text_color(rgb(0xe8e8ed))
        .cursor_pointer()
        .hover(|button| button.bg(rgba(0xffffff22)))
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .acts_on(Fixed)
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            action(window);
        })
        .child(icon.draw(px(18.), rgb(0xe8e8ed)))
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = self
            .render_content(window, cx)
            .children(self.recent_overlay(cx))
            .children(self.chat_announcements(window, cx));
        #[cfg(target_os = "macos")]
        let content = self.voice_view(content, window, cx);
        #[cfg(target_os = "macos")]
        let content = self.snapshots_view(content, window, cx);
        let content = self.prompt_links_view(content, window, cx);
        let content = self.copy_view(content, cx);
        let content = self.secrets_view(content, window, cx);
        let content = self.handoff_view(content, cx);
        let content = self.connect_view(content, cx);
        if !needs_title_bar(window) {
            return content.into_any_element();
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .h(TITLE_HEIGHT)
                    .bg(rgb(0x29292b))
                    .text_color(rgb(0xe8e8ed))
                    .child(div().flex_1().h_full().on_mouse_down(
                        MouseButton::Left,
                        |event, window, _| {
                            if event.click_count == 2 {
                                window.zoom_window();
                            } else {
                                window.start_window_move();
                            }
                        },
                    ))
                    .child(window_button(
                        "window-minimize",
                        "Minimize",
                        glyph::MINUS,
                        |window| window.minimize_window(),
                    ))
                    .child(window_button(
                        "window-maximize",
                        "Maximize or restore",
                        glyph::BOX,
                        |window| window.zoom_window(),
                    ))
                    .child(window_button(
                        "window-close",
                        "Close",
                        glyph::CLOSE,
                        leave::close,
                    )),
            )
            .child(div().relative().flex_1().min_h_0().child(content))
            .into_any_element()
    }
}

impl Shell {
    fn render_content(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        work::drew(Part::Window);
        self.record_visit(cx);
        // Every way to change the space or its theme ends in a render, so the colour follows here.
        ui::enter(match self.welcome {
            Some(_) if !self.makes_another() => welcome::THEME,
            _ => self.spaces[self.active].project.theme,
        });
        // A remote thread has no local checkout. Keep every local file,
        // terminal and thread shortcut out of its focus path.
        if self.panel == Some(Panel::Phone)
            && self.question.is_none()
            && let Some(peer) = &self.peer_computer
        {
            return div().size_full().child(peer.clone());
        }
        if self.deleting_project() {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .child("Waiting for Globe to confirm project deletion…")
                .children(self.host_note(cx))
                .children(self.question_view(cx));
        }
        if let Some(editor) = &self.editor {
            return div()
                .size_full()
                .relative()
                .overflow_hidden()
                .font_family(ui::text_font(cx))
                .track_focus(&self.focus)
                .children(self.question_view(cx))
                .on_action(|_: &CloseWindow, window, _| leave::close(window))
                .child(editor.clone());
        }
        let viewport = content_size(window);
        let width = self.sidebar_size(window).width;
        let collapsed = self.sidebar_collapsed && self.panel.is_none();
        let mut root = div()
            .on_mouse_down(MouseButton::Left, move |event, window, _| {
                let pos = event.position;
                let top = if needs_title_bar(window) {
                    TITLE_HEIGHT
                } else {
                    px(0.)
                };
                if event.click_count == 2
                    && pos.y - top < SIDEBAR_TOP
                    && (collapsed || pos.x < width)
                {
                    window.zoom_window();
                }
            })
            .size_full()
            .relative()
            .overflow_hidden()
            .font_family(ui::text_font(cx))
            .text_color(ui::STRONG)
            .track_focus(&self.focus)
            .children(self.question_view(cx))
            .map(|root| Self::text_size_keys(root, cx))
            .map(|root| Self::history_keys(root, cx));
        if let Some(import) = &self.importing {
            return self.import_view(import, root, cx);
        }
        root = root.on_action(cx.listener(|this, _: &server::SwitchEnvironment, w, cx| {
            this.switch_environment(w, cx);
        }));
        if let Some(server) = self.server_view() {
            return root.child(server);
        }
        if self.question.is_none()
            && self.new_project.is_none()
            && !(self.welcome == Some(welcome::Step::Accounts) && self.editing_agent().is_some())
        {
            root = root.on_action(cx.listener(|this, _: &NewScratch, w, cx| {
                this.new_scratch(w, cx);
            }));
        }
        if let Some(step) = self.welcome {
            return root
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, w, cx| {
                    match (step, event.keystroke.key.as_str()) {
                        (welcome::Step::Accounts, "escape") if this.editing_agent().is_some() => {
                            this.pause_agent(w, cx);
                        }
                        (welcome::Step::Accounts, "enter") if this.editing_agent().is_some() => {
                            return;
                        }
                        (welcome::Step::Accounts, "enter") => {
                            this.welcome_step(welcome::Step::Projects, w, cx)
                        }
                        (welcome::Step::Projects, "enter")
                            if this.picker.as_ref().is_none_or(|p| p.selected().is_empty()) =>
                        {
                            this.choose_folder(w, cx)
                        }
                        (welcome::Step::Projects, "escape") => {
                            if !this
                                .picker
                                .as_mut()
                                .is_some_and(imports::Picker::close_options)
                            {
                                this.welcome_step(welcome::Step::Accounts, w, cx)
                            }
                        }
                        (welcome::Step::New, "escape") => this.leave_new_project(w, cx),
                        _ => return,
                    }
                    cx.stop_propagation();
                }))
                .child(self.welcome_view(step, viewport, cx));
        }
        let asking = self.question.is_some() || self.asking.read(cx).is_open();
        if !asking {
            root = root
                .on_action(cx.listener(|this, _: &OpenBoard, w, cx| {
                    if this.has_board(this.active) {
                        this.leave_overlays(cx);
                        if this.panel.is_some() {
                            this.close_settings(w, cx);
                        }
                        this.toggle_talk(w, cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &OpenSettings, w, cx| {
                    this.leave_overlays(cx);
                    this.open_settings(w, cx)
                }))
                .on_action(cx.listener(|this, _: &OpenWorkflows, w, cx| {
                    this.leave_overlays(cx);
                    this.open_panel(Panel::Workflows, w, cx);
                }))
                .on_action(cx.listener(|this, _: &OpenDevices, w, cx| {
                    this.leave_overlays(cx);
                    this.open_panel(Panel::Devices, w, cx);
                }))
                .on_action(cx.listener(|this, _: &ChangeTheme, w, cx| this.open_themes(w, cx)))
                .on_action(
                    cx.listener(|this, _: &ChangeAppearance, w, cx| this.cycle_appearance(w, cx)),
                )
                .on_action(cx.listener(|this, _: &PopOutThread, w, cx| {
                    let chat = this.focused_chat(w, cx);
                    this.toggle_popout(chat, w, cx);
                }))
                .on_action(cx.listener(|this, _: &OpenIssues, w, cx| {
                    this.leave_overlays(cx);
                    this.show_issues(w, cx);
                }))
                .on_action(cx.listener(|this, _: &OpenRepositories, w, cx| {
                    this.leave_overlays(cx);
                    this.open_panel(Panel::Repositories, w, cx);
                }))
                .on_action(cx.listener(|this, _: &OpenTools, w, cx| {
                    this.leave_overlays(cx);
                    this.open_panel(Panel::Tools, w, cx);
                }))
                .on_action(cx.listener(|this, _: &OpenUpdates, w, cx| {
                    this.leave_overlays(cx);
                    this.open_panel(Panel::Updates, w, cx);
                }))
                .on_action(cx.listener(|this, _: &OpenRenders, w, cx| {
                    this.leave_overlays(cx);
                    this.open_renders(w, cx);
                }))
                .on_action(cx.listener(|this, _: &OpenSchedules, w, cx| {
                    this.leave_overlays(cx);
                    this.open_panel(Panel::Schedules, w, cx);
                }))
                .on_action(cx.listener(|this, _: &GitHubSettings, w, cx| {
                    this.leave_overlays(cx);
                    this.open_panel(Panel::GitHub, w, cx);
                }))
                .on_action(cx.listener(|this, _: &ShowShortcuts, w, cx| {
                    this.leave_overlays(cx);
                    this.open_panel(Panel::Shortcuts, w, cx);
                }))
                .capture_action(cx.listener(|this, _: &OpenCommands, w, cx| {
                    cx.stop_propagation();
                    if this.panel.is_some() {
                        this.close_settings(w, cx);
                    }
                    this.close_recall(w, cx);
                    this.toggle_commands(w, cx);
                }))
                .capture_action(cx.listener(|this, _: &reading::FindEverywhere, w, cx| {
                    cx.stop_propagation();
                    if this.panel.is_some() {
                        this.close_settings(w, cx);
                    }
                    // What was typed into the command bar needn't be typed again.
                    let commands = this.commands.as_ref();
                    let words = commands.map(|commands| commands.words(cx));
                    this.close_commands(w, cx);
                    this.recall_for(&words.unwrap_or_default(), w, cx);
                }));
            root = Self::undo_key(root, cx);
            root = self.control_bindings(root, cx);
        }
        if let Some(panel) = self.panel {
            let ink = self.spaces[self.active].project.theme.palette().ink;
            return root
                .when(!asking, |root| Self::settings_keys(root, cx))
                .child(self.settings_view(panel, viewport, width, cx))
                .child(self.title_bar(width, ink, cx))
                .child(self.sidebar_handle(width, cx));
        }
        if !self.overlaid() && !asking {
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            {
                root = root
                    .on_action(cx.listener(
                        |this, action: &shortcuts::preview::BrowserCommand, w, cx| {
                            this.browser_command(*action, w, cx);
                        },
                    ))
                    .on_action(cx.listener(|this, _: &OpenBrowser, w, cx| {
                        this.open_browser(None, w, cx);
                    }))
                    .on_action(cx.listener(|this, address: &PreviewAddress, w, cx| {
                        this.open_browser(Some(&address.0), w, cx);
                    }));
            }
            root = root
                .on_action(cx.listener(|this, _: &ShowWelcome, w, cx| {
                    this.slide = None;
                    this.welcome_step(welcome::Step::Accounts, w, cx);
                }))
                .on_action(cx.listener(|this, _: &ImportProjects, w, cx| {
                    this.open_panel(Panel::Import, w, cx);
                }))
                .on_action(cx.listener(|this, _: &ToggleSidebar, w, cx| this.toggle_sidebar(w, cx)))
                .on_action(
                    cx.listener(|this, _: &DelegateDraft, w, cx| this.choose_delegate(w, cx)),
                )
                .on_action(cx.listener(|this, _: &ToggleTerminal, w, cx| {
                    let chat = this.focused_chat(w, cx);
                    if this.forward_to_popout(&chat, &ToggleTerminal, cx) {
                        return;
                    }
                    if this.spaces[this.active].page != Page::Chat {
                        this.show(Page::Chat, w, cx);
                    }
                    chat.update(cx, |chat, cx| {
                        chat.open_tool(crate::chat::Tool::Terminal, w, cx)
                    });
                }))
                .on_action(cx.listener(|this, _: &NewThread, w, cx| this.new_thread(w, cx)))
                .on_action(cx.listener(|this, _: &SettleThread, w, cx| this.settle_current(w, cx)))
                .on_action(cx.listener(|this, _: &EditSpace, w, cx| this.open_profile(w, cx)))
                .on_action(cx.listener(|this, _: &NextSpace, w, cx| this.cycle(true, w, cx)))
                .on_action(cx.listener(|this, _: &PreviousSpace, w, cx| this.cycle(false, w, cx)))
                .capture_key_down(cx.listener(|this, event: &KeyDownEvent, w, cx| {
                    if event.keystroke.key == "escape" && cx.stop_active_drag(w) {
                        this.focus_page(w, cx);
                        cx.stop_propagation();
                    }
                }));
            root = Self::keyboard(root, cx);
            root = <Self as answer_keys::ChatWindow>::answer_keys(root, cx);
            root = reading::reading_keys(root, cx);
        }
        let listener = cx.listener(Self::on_swipe);
        root = root.child(
            canvas(
                |_, _, _| (),
                move |_, _, window, _| {
                    window.on_mouse_event(move |e: &ScrollEvent, phase, w, cx| {
                        if phase == DispatchPhase::Capture {
                            listener(e, w, cx);
                        }
                    })
                },
            )
            .absolute()
            .size_full(),
        );
        let frame = self.slide_frame(width, window, cx);
        root.bg(ui::SIDEBAR)
            .child(
                div()
                    .relative()
                    .size_full()
                    .flex()
                    .when(!collapsed, |s| {
                        s.child(self.sidebar_rail(size(width, viewport.height), &frame, window, cx))
                    })
                    .child(
                        div()
                            .id(("space-content", self.active))
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .when(collapsed, |s| s.pt(SIDEBAR_TOP))
                            .child(self.content(self.active, window, cx)),
                    ),
            )
            .when(collapsed, |s| {
                s.child(self.peek_view(size(width, viewport.height), &frame, window, cx))
                    // In the free strip above the card.
                    .children(self.undo_bar(cx).map(|bar| {
                        let room = viewport.width - width - px(130.);
                        bar.absolute()
                            .top(px(4.))
                            .left(width)
                            .max_w(room.clamp(px(180.), px(320.)))
                    }))
            })
            .child(self.title_bar(width, frame.palette.ink, cx))
            .when(!collapsed && self.slide.is_none(), |s| {
                s.child(self.sidebar_handle(width, cx))
            })
            .children(self.thread_menu_view())
            .children(self.command_overlay(cx))
            .children(self.recall_overlay(cx))
    }
}

mod agents;
mod answer_keys;
mod board;
mod branch;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod browser;
mod commands;
mod compare;
mod connect;
mod controls;
mod devices;
mod diagnostics;
mod dial;
mod editor;
mod environment_preferences;
mod finder;
mod forge;
pub(crate) mod generation;
mod github_account;
mod host;
mod imports;
mod inbox;
mod issues;
mod keyboard;
mod leave;
mod limits;
mod mcp_servers;
mod moves;
mod navigation;
mod new_project;
mod notify;
mod organization;
mod pane;
mod peek;
mod peer_computer;
mod peer_handoff;
mod phone;
mod policy;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod preview;
mod profile;
mod project_clone;
mod project_create;
mod project_delete;
mod project_save;
mod project_tools;
mod pulls;
pub(crate) mod reading;
mod recall;
mod renders;
mod repositories;
mod schedules;
mod scratch;
mod secrets;
mod server;
pub(crate) use server::SavedRoutes;
mod service;
mod ssh;
pub(crate) use server::inspect::{Changes as ReviewedDiff, Patch as ReviewedPatch};
mod activity;
mod appearance;
mod popout;
pub(crate) mod prompt_links;
mod settings;
mod sharing;
mod shortcuts;
pub(crate) use shortcuts::ScriptGuard;
mod side_chat;
mod sidebar;
mod startup;
mod stash;
mod status;
mod subscriptions;
pub(crate) mod suggestions;
mod switcher;
mod team;
mod thread_groups;
pub(crate) use popout::enabled as popouts_enabled;
mod thread_menu;
mod threads;
mod tools;
pub(crate) use tools::HiddenSkills;
#[cfg(target_os = "macos")]
pub(crate) mod snapshots;
mod undo;
mod unread;
mod updates;
mod usage;
#[cfg(target_os = "macos")]
pub(crate) mod voice;
mod welcome;
mod workflows;

#[cfg(test)]
mod perf;
#[cfg(test)]
mod tests;
