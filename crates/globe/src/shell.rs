//! Each space keeps its own transcript, graph camera and theme. Folders are
//! watched by what shows their files, and only while it is on screen.

use crate::{
    chat::{Chat, Home},
    computer::Computer,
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
use globe_engine::board::Told;
use globe_engine::engine::{Engine, Feed};
use globe_host::Said;
use gpui::{prelude::*, *};
pub(crate) use host::{At, Claim};
pub(crate) use leave::close_all;
pub(crate) use notify::expect_click;
use pane::{Pane, reusable};
use phone::PhoneAccess;
use settings::Panel;
pub(crate) use startup::Startup;
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
use subscriptions::Subscriptions;
use usage::{OpenThread, UsageView};

actions!(
    globe,
    [
        OpenCommands,
        OpenMainChat,
        ToggleThreads,
        OpenSettings,
        GitHubSettings,
        ImportProjects,
        ShowWelcome,
        ToggleSidebar,
        ToggleTerminal,
        NewThread,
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
        AllowRequest,
        DenyRequest,
        StopReply,
        TakeBack,
        ShowShortcuts,
        Quit,
        StopAndQuit
    ]
);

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
    use gpui_base::input::{Copy, Cut, Paste, SelectAll};
    cx.set_menus([
        Menu::new("globe").items([
            MenuItem::action("Command bar…", OpenCommands),
            MenuItem::action("New thread", NewThread),
            MenuItem::action("Next thread", NextThread),
            MenuItem::action("Previous thread", PreviousThread),
            MenuItem::action("Next thread that needs you", NextWaiting),
            MenuItem::action("Last thread", LastThread),
            MenuItem::action("Main Chat", OpenMainChat),
            MenuItem::action("Show or hide threads", ToggleThreads),
            MenuItem::action("Settle or reopen thread", SettleThread),
            MenuItem::action("Toggle terminal", ToggleTerminal),
            MenuItem::action("Find in thread…", reading::Find),
            MenuItem::action("Find in all threads…", reading::FindEverywhere),
            MenuItem::action("Larger text", LargerText),
            MenuItem::action("Smaller text", SmallerText),
            MenuItem::action("Usual text size", UsualTextSize),
            MenuItem::action("Import projects…", ImportProjects),
            MenuItem::action("Welcome to Globe…", ShowWelcome),
            MenuItem::action("Toggle sidebar", ToggleSidebar),
            MenuItem::action("Next space", NextSpace),
            MenuItem::action("Previous space", PreviousSpace),
            MenuItem::action("Edit space…", EditSpace),
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::action("Keyboard shortcuts", ShowShortcuts),
            MenuItem::separator(),
            MenuItem::action("Close window", CloseWindow),
            MenuItem::action("Stop All Agents and Quit", StopAndQuit),
            MenuItem::action("Quit Globe", Quit),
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

/// A space as the engine and its other clients know it.
fn shared(project: &Project) -> globe_engine::engine::Space {
    globe_engine::engine::Space {
        root: project.root.clone(),
        name: project.name(),
        symbol: project.profile.symbol.clone(),
        colors: (
            project.theme.top.colors().0,
            project.theme.bottom.colors().0,
        ),
        model: project.profile.model.clone(),
        instructions: project.instructions,
    }
}

const SIDEBAR_TOP: Pixels = px(44.);
const CARD_INSET: Pixels = px(8.);
/// As many removed spaces as Globe remembers.
const REMEMBERED: usize = 20;
/// Moving a window or typing changes something many times a second.
const RESTS: Duration = Duration::from_millis(500);

fn fit_sidebar(width: Pixels, viewport: Pixels) -> Pixels {
    let room = viewport - CARD_INSET - px(448.);
    width.min(room).clamp(px(220.), px(480.))
}

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Graph,
    Chat,
}

struct Space {
    project: Project,
    environment: Entity<crate::environment::Environment>,
    graph: Entity<Graph>,
    /// Where the space is, unless it is on this computer.
    computer: Option<Entity<Computer>>,
    /// The other computer no longer has it.
    lost: bool,
    page: Page,
    threads: Vec<Entity<Chat>>,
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
    show_settled: bool,
    board: Entity<board::Board>,
    /// What shows of the board while it is off screen.
    glance: board::Glance,
    /// The places on the board that were opened, with their drafts.
    places: BTreeMap<board::Place, Entity<board::Channel>>,
    /// What the panel beside the chat shows, if it is open.
    side: Option<board::Side>,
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
    icon: Icon,
    sidebar_width: Pixels,
    sidebar_collapsed: bool,
    sidebar_drag_offset: Option<Pixels>,
    peek: Option<peek::Peek>,
    finder: Option<finder::Finder>,
    thread_menu: Option<thread_menu::ThreadMenu>,
    /// The thread the user is dragging. It outlives the drag.
    lifted: Option<EntityId>,
    preferences: Option<PathBuf>,
    /// Owns every thread and what saves them, or holds copies of the host's.
    engine: Engine,
    host: host::Host,
    grain: Arc<RenderImage>,
    welcome: Option<welcome::Step>,
    placeholder: bool,
    new_project: Option<new_project::Form>,
    importing: Option<imports::Import>,
    panel: Option<Panel>,
    commands: Option<commands::Commands>,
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
    page_scroll: ScrollHandle,
    focus: FocusHandle,
    subscriptions: Entity<Subscriptions>,
    usage: Entity<UsageView>,
    github_account: Entity<github_account::AccountView>,
    phone: Entity<PhoneAccess>,
    connect: Entity<GlobeConnect>,
    /// The devices that want to join, over everything else.
    asking: Entity<Asking>,
    swipe: Swipe,
    /// The allow key has been pressed and not yet let go.
    /// The key of the last answer, until it comes up.
    answer_down: Option<String>,
    slide: Option<Slide>,
    error: Option<&'static str>,
    crashed: Option<startup::Crash>,
    unread: unread::Unread,
    others: elsewhere::Others,
    /// What the sidebar said last about threads that a limit stopped.
    limited: RefCell<limits::Stopped>,
    username: username::Username,
    /// The field for it, while it is on the page.
    name_field: Option<Entity<gpui_component::input::InputState>>,
    /// Main Chat covers the active space.
    talk: Option<board::Spot>,
    /// The sidebar while Main Chat is open.
    talk_side: Entity<Pane>,
    /// The closed tasks show in it too.
    older: bool,
    needs: board::NeedsPage,
    /// The tasks beside a chat.
    side_list: Entity<Pane>,
    side_focus: FocusHandle,
    /// The panel has no room beside the chat, so it hides it.
    covered: bool,
    /// The threads from which **Don’t** for all took the time.
    stayed: limits::Stopped,
    stayed_at: Option<Instant>,
    saver: Saver,
    /// Where the window is, for the next start.
    placement: Option<Placement>,
    /// Saves the spaces once nothing changed for a moment.
    rests: Option<Task<()>>,
    removed: Vec<Project>,
    question: Option<leave::Question>,
    undo: Option<undo::Undo>,
    notify: notify::Notify,
    pulls: pulls::Pulls,
    text_size: TextSize,
    motion: Motion,
    /// What Claude Code gets of the user's own setup, as it was last saved.
    own: Own,
}

impl Shell {
    #[cfg(test)]
    pub fn open(preferences: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new(Startup::begin(preferences), window, cx)
    }

    pub fn new(startup: Startup, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let test = cx.background_executor().is_test();
        let Startup {
            preferences,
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
        let mut this = Self {
            spaces: Vec::new(),
            active: settings.active,
            switcher: Self::pane(Self::switcher, cx),
            icon: settings.icon,
            sidebar_width: settings.sidebar_width,
            // A collapsed sidebar would hide what went wrong.
            sidebar_collapsed: settings.sidebar_collapsed && damage.is_none() && crashed.is_none(),
            sidebar_drag_offset: None,
            peek: None,
            finder: None,
            thread_menu: None,
            lifted: None,
            phone,
            connect,
            asking,
            usage: cx.new(|cx| UsageView::new(engine.archive(), cx)),
            engine,
            host,
            preferences,
            grain: theme::dither(),
            welcome: None,
            placeholder: first_run,
            new_project: None,
            importing: None,
            panel: None,
            commands: None,
            recall: None,
            making: Vec::new(),
            recalled: None,
            last: None,
            scan: None,
            picker: None,
            profile: None,
            dial: dial::Dial::new(cx),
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
            others: elsewhere::Others {
                kept: settings.elsewhere,
                ..Default::default()
            },
            limited: RefCell::default(),
            username: username::Username::kept(settings.username),
            name_field: None,
            talk: None,
            talk_side: Self::pane(Self::talk_column, cx),
            older: false,
            needs: board::NeedsPage::new(Self::pane(Self::needs_page, cx)),
            side_list: Self::pane(Self::side_tasks, cx),
            side_focus: cx.focus_handle(),
            covered: false,
            stayed: Vec::new(),
            stayed_at: None,
            saver: Saver::new(cx.background_executor().clone()),
            placement: settings.window,
            rests: None,
            removed: settings.removed,
            question: None,
            undo: None,
            notify: notify::Notify::new(settings.notify, settings.stay_awake),
            pulls: pulls::Pulls::default(),
            text_size: settings.text_size,
            motion: settings.motion,
            own: settings.own,
        };
        cx.update_global(|catalog: &mut Catalog, _| catalog.set_own(settings.own));
        cx.set_global(this.text_size);
        this.motion.choose(cx);
        for project in settings.projects {
            this.insert(project, None, window, cx);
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
        cx.observe_window_activation(window, |_, _, cx| Self::see(cx))
            .detach();
        cx.observe_window_appearance(window, |_, _, cx| Self::see(cx))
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
                    shell.focus_message(window, cx);
                }
            });
        })
        .detach();
        Self::follow_return(window, cx);
        // A button that had the keyboard is gone, as when a device was removed.
        cx.on_focus_lost(window, |this, window, cx| {
            if this.asking.read(cx).is_open() {
                this.asking.read(cx).focus.clone().focus(window, cx);
            } else if this.panel == Some(Panel::Phone) {
                this.focus_page(window, cx);
            }
        })
        .detach();
        Self::follow_attention(window, cx);
        Self::follow_pulls(window, cx);
        if let Some(preferences) = &this.preferences {
            let folders = startup::scratch_folders(preferences);
            cx.set_global(crate::chat::scratch::Scratch(folders));
        }
        let named = std::env::args_os().skip(1).filter(|_| !cfg!(test));
        let named = named.filter(|word| !word.as_encoded_bytes().starts_with(b"-"));
        let (paths, missing): (Vec<_>, Vec<_>) = named.map(PathBuf::from).partition(|p| p.is_dir());
        if !missing.is_empty() {
            this.error = Some("Couldn’t find the folder that Globe was started with");
        }
        if first_run && paths.is_empty() {
            this.welcome_step(welcome::Step::Accounts, window, cx);
        } else {
            this.activate(window, cx);
            this.open_folders(paths, window, cx);
        }
        this.open_clicked(window, cx);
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
                    }
                    Feed::Created(thread) => shell.show_created(&thread, window, cx),
                    Feed::Lost => shell.lost(window, cx),
                    Feed::Limits(provider, limits) => crate::usage::heard(provider, limits, cx),
                    // These threads are on this computer. See `hear_computer`.
                    Feed::Far(_) => {}
                    Feed::Host(said) => match serde_json::from_value(said) {
                        Ok(Said::Connect(status)) => shell.hear_connect(status, window, cx),
                        Ok(Said::Phone(status)) => {
                            shell.phone.update(cx, |phone, cx| phone.report(status, cx));
                        }
                        Ok(Said::Open(thread)) => {
                            cx.activate(true);
                            window.activate_window();
                            shell.open_told(thread, window, cx);
                        }
                        Ok(Said::Board(Told::Name { name, problem })) => {
                            shell.hear_name(name, problem, window, cx);
                        }
                        Ok(Said::Board(told)) => shell.hear_board(told, cx),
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

    fn hear_connect(
        &mut self,
        status: globe_host::connect::Status,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was = self.connect.read(cx).is_set_up();
        self.connect
            .update(cx, |connect, cx| connect.report(status, cx));
        self.follow_computers(window, cx);
        self.ready_name_field(window, cx);
        // The entry in the settings has another name then.
        if was != self.connect.read(cx).is_set_up() {
            cx.notify();
        }
    }

    /// Hears how each save of the spaces ended.
    fn follow_saves(&self, cx: &mut Context<Self>) {
        let outcomes = self.saver.outcomes.clone();
        cx.spawn(async move |this, cx| {
            while let Ok(outcome) = outcomes.recv().await {
                let heard = this.update(cx, |shell, cx| {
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
        self.save_soon(cx);
    }

    /// Saves what changes many times a second, such as text while it is typed.
    fn save_soon(&mut self, cx: &mut Context<Self>) {
        self.rests = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RESTS).await;
            let _ = this.update(cx, |shell, _| shell.save());
        }));
    }

    /// Gives a test shell somewhere to save.
    #[cfg(test)]
    fn use_storage(&mut self, root: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.engine = Engine::new(Some(crate::archive::Worker::start(root)));
        self.follow_engine(window, cx);
        crate::models::share(&self.engine, cx);
    }

    fn shutdown(&mut self, cx: &mut App) {
        self.notify.closing = true;
        if self.rests.take().is_some() {
            self.save();
        }
        self.saver.finish();
        for making in self.making.drain(..) {
            making.cancel();
        }
        // Phones first, so that none asks a stopping engine for anything.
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
        // Before the chats close, because a new thread's text goes with them.
        self.leave_computers(cx);
        for space in &self.spaces {
            space.shutdown(cx);
        }
    }

    /// Adds a space at the end. Call [`Self::arrange`] once all are in.
    fn insert(
        &mut self,
        project: Project,
        computer: Option<Entity<Computer>>,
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
            project.new_thread(),
            &project,
            Home {
                environment: environment.clone(),
                graph: graph.clone(),
                computer: computer.clone(),
            },
            window,
            cx,
        );
        let board = self.board(&project, window, cx);
        self.spaces.push(Space {
            project,
            environment,
            graph,
            computer,
            lost: false,
            page: Page::Chat,
            threads: vec![chat],
            pane_scroll: ScrollHandle::new(),
            pane_room: Rc::default(),
            column: Self::pane(Self::space_column, cx),
            list_scroll: ScrollHandle::new(),
            selected: 0,
            reveal: false,
            // The thread on screen may be what Globe can't draw.
            restore_latest: self.crashed.is_none(),
            show_settled: false,
            board,
            glance: Default::default(),
            places: BTreeMap::new(),
            side: None,
        });
    }

    fn set_default(&mut self, model: Model, cx: &mut Context<Self>) {
        let space = &mut self.spaces[self.active];
        space.project.profile.model = model.clone();
        for chat in &space.threads {
            chat.update(cx, |chat, cx| chat.set_space_default(model.clone(), cx));
        }
        self.save();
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
        let own = &self.spaces[..self.own_spaces()];
        let spaces = own.iter().map(|space| shared(&space.project));
        self.engine.set_spaces(spaces.collect());
    }

    fn save(&mut self) {
        self.share_spaces();
        if self.welcome.is_some() {
            return;
        }
        self.keep_elsewhere();
        if let Some(file) = &self.preferences
            && !self.unread.holds_the_only_copy()
        {
            let snapshot = Settings {
                active: self.own_active(),
                icon: self.icon,
                sidebar_width: self.sidebar_width,
                sidebar_collapsed: self.sidebar_collapsed,
                username: self.username.old().to_owned(),
                notify: self.notify.on,
                stay_awake: self.notify.stay_awake,
                text_size: self.text_size,
                motion: self.motion,
                own: self.own,
                projects: self.spaces[..self.own_spaces()]
                    .iter()
                    .map(|space| space.project.clone())
                    .collect(),
                elsewhere: self.others.kept.clone(),
                window: self.placement.clone(),
                removed: self.removed.clone(),
            };
            self.saver.save(file.clone(), snapshot);
        }
    }

    /// Shows the folder of the selected thread in the graph of its space.
    fn watch_selected(&mut self, cx: &mut Context<Self>) {
        let space = &self.spaces[self.active];
        // The files of another computer can't be watched from here.
        if space.is_elsewhere() {
            return;
        }
        let chat = space.threads[space.selected].read(cx);
        let (root, working) = (chat.working_directory(), chat.summary().busy);
        let graph = space.graph.clone();
        graph.update(cx, |graph, cx| graph.follow(root, working, cx));
    }

    fn activate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
        self.panel.is_none()
            && self.talk.is_none()
            && self.sidebar_drag_offset.is_none()
            && !reduce_motion(cx)
    }

    /// Opens a space, also from Main Chat.
    fn switch(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.talk.take().is_some() {
            cx.notify();
            if index == self.active {
                return self.activate(window, cx);
            }
        }
        self.turn_to(index, window, cx);
    }

    /// Makes another space active, and stays in Main Chat if that is open.
    fn turn_to(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let main = board::Spot::At(board::Place::Main);
        self.turn(index, self.talk.map(|_| main), window, cx);
    }

    fn turn(
        &mut self,
        index: usize,
        talk: Option<board::Spot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index == self.active || index >= self.spaces.len() {
            return;
        }
        // Another computer's space has no board here, so Main Chat closes.
        let talk = talk.filter(|_| self.has_board(index));
        self.talk = talk;
        self.profile = None;
        self.finder = None;
        let from = self.active;
        self.touch_space(from);
        self.touch_space(index);
        self.spaces[from].graph.update(cx, |g, _| g.stop());
        self.active = index;
        if let Some(board::Spot::At(place)) = talk {
            self.enter(place, window, cx);
        }
        self.activate(window, cx);
        self.look_at_board(window, cx);
        self.clear_lost(from, window, cx);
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
        self.sweep(cx);
        self.save();
        cx.notify();
    }

    fn open_folders(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        // While a new project is on screen, the picker asks where it goes.
        if let (Some(form), Some(path)) = (&mut self.new_project, paths.first()) {
            form.put_in(path);
            cx.notify();
            return;
        }
        self.add_projects(paths, Default::default(), window, cx);
    }

    fn add_projects(
        &mut self,
        paths: Vec<PathBuf>,
        mut profiles: std::collections::BTreeMap<PathBuf, crate::spaces::Profile>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let count = self.spaces.len();
        let space = &self.spaces[self.active];
        let from = space.threads[space.selected].clone();
        let mut opened = false;
        let mut target = self.active;
        for path in paths {
            let Ok(root) = path.canonicalize() else {
                continue;
            };
            if !root.is_dir() {
                continue;
            }
            if self.placeholder && !opened {
                self.spaces.remove(0).shutdown(cx);
            }
            opened = true;
            target = if let Some(i) = self.spaces[..self.own_spaces()]
                .iter()
                .position(|s| s.project.root == root)
            {
                i
            } else {
                let i = self.own_spaces();
                let profile = profiles.remove(&root);
                let known = self.removed.iter().position(|p| p.root == root);
                let mut project = match known {
                    Some(known) => self.removed.remove(known),
                    None => Project {
                        profile: Default::default(),
                        root,
                        theme: self.free_theme(),
                        last_thread: None,
                        groups: Default::default(),
                        used_ms: 0,
                        seen: 0,
                        instructions: None,
                        drafts: Default::default(),
                    },
                };
                if let Some(profile) = profile {
                    project.profile = profile;
                }
                self.insert(project, None, window, cx);
                self.arrange(cx);
                self.load_threads(i, window, cx);
                // The host has to know the space before it hears of its board.
                self.share_spaces();
                self.spaces[i].board.update(cx, |board, _| board.link());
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
        if let Some(text) = typed {
            self.new_thread(window, cx);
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
        let result = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: self.new_project.is_none(),
            prompt: Some(match self.new_project {
                Some(_) => "Choose".into(),
                None => "Open in Globe".into(),
            }),
        });
        cx.spawn_in(window, async move |this, cx| {
            let paths = result.await;
            let _ = cx.update(|window, cx| {
                let _ = this.update(cx, |shell, cx| match paths {
                    Ok(Ok(Some(folders))) => shell.open_folders(folders, window, cx),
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

    fn remove(&mut self, space: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        let own = self.own_spaces();
        let Some(index) = self.find(space).filter(|&index| own > 1 && index < own) else {
            return;
        };
        self.slide = None;
        self.profile = None;
        let left = self.active == index;
        let space = self.spaces.remove(index);
        for chat in &space.threads {
            chat.update(cx, |chat, _| chat.stay());
        }
        space.shutdown(cx);
        if self.active > index {
            self.active -= 1;
        }
        self.active = self.active.min(self.spaces.len() - 1);
        if !self.has_board(self.active) {
            self.talk = None;
        } else if left && matches!(self.talk, Some(board::Spot::At(_))) {
            self.talk = Some(board::Spot::At(board::Place::Main));
            self.enter(board::Place::Main, window, cx);
        }
        let root = space.project.root.clone();
        self.removed.retain(|project| project.root != root);
        self.removed.push(space.project);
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
        let page = match self.talk {
            Some(_) => None,
            None => Some(space.page),
        };
        if self.spaces.len() < 2 && page != Some(Page::Graph) {
            return;
        }
        if page == Some(Page::Chat)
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
        if page == Some(Page::Chat)
            && !over_peek
            && over_page
            && space.panes(cx).iter().any(scrolls_itself)
        {
            return;
        }
        let now = cx.background_executor().now();
        let over_globe =
            page == Some(Page::Graph) && !over_peek && space.graph.read(cx).contains(e.position);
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
                    self.turn_to(index, window, cx);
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
        self.talk = None;
        let space = &mut self.spaces[self.active];
        // The user asked for something that the panel would hide.
        if std::mem::take(&mut self.covered) {
            space.side = None;
        }
        self.swipe = Swipe::default();
        space.page = page;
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

    fn content(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let card = div()
            .debug_selector(|| "card".into())
            .size_full()
            .flex()
            .flex_col()
            .bg(ui::CARD)
            .rounded(px(12.))
            .shadow_lg()
            .overflow_hidden();
        self.covered = false;
        if let Some(spot) = self.talk {
            return card.child(self.talk_content(spot, window, cx));
        }
        let space = &self.spaces[index];
        if space.page == Page::Chat {
            let chat = move |this: &mut Self, w: &mut Window, cx: &mut Context<Self>| {
                this.thread_content(index, w, cx)
            };
            return card.child(self.with_side(chat, window, cx));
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
            .child(match self.talk {
                Some(_) => self.talk_sidebar(sidebar, window),
                None => self.space_sidebar(self.active, frame.active_x, sidebar, window),
            });
        div()
            .h_full()
            .w(sidebar.width)
            .flex_shrink_0()
            .flex()
            .flex_col()
            .pb(px(10.))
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
         start Globe in a terminal with a folder: globe ~/my-project"
    } else {
        "Couldn’t open the folder picker. Try again, or start Globe in a terminal with a folder: \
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
        let content = self.render_content(window, cx);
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
        self.look(cx);
        // Every way to change the space or its theme ends in a render, so the colour follows here.
        ui::enter(match self.welcome {
            Some(_) if !self.makes_another() => welcome::THEME,
            _ => self.spaces[self.active].project.theme,
        });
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
                    && (pos.y - top < CARD_INSET
                        || (pos.y - top < SIDEBAR_TOP && (collapsed || pos.x < width)))
                {
                    window.zoom_window();
                }
            })
            .size_full()
            .relative()
            .overflow_hidden()
            .font_family(".SystemUIFont")
            .text_color(rgb(0xf2f2f4))
            .track_focus(&self.focus)
            .children(self.question_view(cx))
            .map(|root| Self::text_size_keys(root, cx));
        if let Some(import) = &self.importing {
            return self.import_view(import, root, cx);
        }
        if let Some(step) = self.welcome {
            return root
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, w, cx| {
                    match (step, event.keystroke.key.as_str()) {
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
                .child(self.welcome_view(step, viewport, cx))
                .child(self.asking.clone());
        }
        // The sheet of a device that wants to join is over everything else.
        let asking = self.question.is_some() || self.asking.read(cx).is_open();
        if !asking {
            root = root
                .on_action(cx.listener(|this, _: &OpenSettings, w, cx| {
                    this.leave_overlays(cx);
                    this.open_settings(w, cx)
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
        }
        if let Some(panel) = self.panel {
            let ink = self.spaces[self.active].project.theme.palette().ink;
            return root
                .when(!asking, |root| Self::settings_keys(root, cx))
                .child(self.settings_view(panel, viewport, width, cx))
                .child(self.title_bar(width, ink, cx))
                .child(self.sidebar_handle(width, cx))
                .child(self.asking.clone());
        }
        if !self.overlaid() && !asking {
            root = root
                .on_action(cx.listener(|this, _: &ShowWelcome, w, cx| {
                    this.slide = None;
                    this.welcome_step(welcome::Step::Accounts, w, cx);
                }))
                .on_action(cx.listener(|this, _: &ImportProjects, w, cx| {
                    this.open_panel(Panel::Import, w, cx);
                }))
                .on_action(cx.listener(|this, _: &ToggleSidebar, w, cx| this.toggle_sidebar(w, cx)))
                .on_action(cx.listener(|this, _: &ToggleTerminal, w, cx| {
                    let chat = this.focused_chat(w, cx);
                    if this.talk.is_some() || this.spaces[this.active].page != Page::Chat {
                        this.show(Page::Chat, w, cx);
                    }
                    chat.update(cx, |chat, cx| {
                        chat.open_tool(crate::chat::Tool::Terminal, w, cx)
                    });
                }))
                .on_action(cx.listener(|this, _: &NewThread, w, cx| this.new_thread(w, cx)))
                .on_action(cx.listener(|this, _: &OpenMainChat, w, cx| this.toggle_talk(w, cx)))
                .on_action(cx.listener(|this, _: &ToggleThreads, w, cx| this.toggle_side(w, cx)))
                .on_action(cx.listener(|this, _: &SettleThread, w, cx| this.settle_current(w, cx)))
                .on_action(cx.listener(|this, _: &EditSpace, w, cx| this.open_profile(w, cx)))
                .on_action(cx.listener(|this, _: &NextSpace, w, cx| this.cycle(true, w, cx)))
                .on_action(cx.listener(|this, _: &PreviousSpace, w, cx| this.cycle(false, w, cx)))
                .capture_key_down(cx.listener(|this, event: &KeyDownEvent, w, cx| {
                    if event.keystroke.key == "escape" && cx.stop_active_drag(w) {
                        this.focus_page(w, cx);
                        cx.stop_propagation();
                    }
                }))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, w, cx| {
                    let key = &event.keystroke;
                    if key.modifiers.secondary(cx)
                        && !key.modifiers.alt
                        && !key.modifiers.shift
                        && let Ok(number @ 1..=9) = key.key.parse::<usize>()
                    {
                        this.switch(number - 1, w, cx);
                        cx.stop_propagation();
                    }
                }));
            root = Self::keyboard(root, cx);
            root = Self::answer_keys(root, cx);
            root = Self::reading_keys(root, cx);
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
        let left = if collapsed { CARD_INSET } else { width };
        let frame = self.slide_frame(width, window, cx);
        root.child(frame.palette.backdrop(&self.grain, Some(left)))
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
                            .py(CARD_INSET)
                            .pr(CARD_INSET)
                            .when(collapsed, |s| s.pl(CARD_INSET).pt(SIDEBAR_TOP))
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
            .child(self.asking.clone())
    }
}

mod answer_keys;
mod board;
mod branch;
mod commands;
mod connect;
mod dial;
mod elsewhere;
mod finder;
mod github_account;
mod host;
mod imports;
mod keyboard;
mod leave;
mod limits;
mod new_project;
mod notify;
mod pane;
mod peek;
mod phone;
mod profile;
mod pulls;
mod reading;
mod recall;
mod settings;
mod shortcuts;
mod sidebar;
mod startup;
mod status;
mod subscriptions;
mod switcher;
mod team;
mod thread_groups;
mod thread_menu;
mod threads;
mod undo;
mod unread;
mod usage;
mod username;
mod welcome;

#[cfg(test)]
mod perf;
#[cfg(test)]
mod tests;
