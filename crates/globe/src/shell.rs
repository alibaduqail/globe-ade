//! Each space keeps its own transcript, graph camera and theme. Only the
//! foreground folder is watched. Returning to a space refreshes its graph.

use crate::{
    chat::Chat,
    graph::Graph,
    history::Record,
    icon::Icon,
    models::{Catalog, Model},
    motion::reduce_motion,
    press::{Fixed, Press},
    spaces::{Intent, Project, Settings, Swipe},
    theme::{self, Accent, Theme},
    work::{self, Part},
};
use globe_engine::engine::{Engine, Feed};
use gpui::{prelude::*, *};
pub(crate) use host::{At, Claim};
use pane::{Pane, reusable};
use phone::PhoneAccess;
use settings::Panel;
pub(crate) use sidebar::SpaceTip;
pub(crate) use startup::Startup;
use std::{collections::BTreeMap, path::PathBuf, sync::Arc, time::Instant};
use subscriptions::Subscriptions;

actions!(
    globe,
    [
        OpenCommands,
        OpenMainChat,
        ToggleThreads,
        OpenSettings,
        ImportProjects,
        ShowWelcome,
        ToggleSidebar,
        ToggleTerminal,
        NewThread,
        SettleThread,
        PreviousSpace,
        NextSpace,
        EditSpace,
        Quit,
        StopAndQuit
    ]
);

pub(crate) fn register_menu(cx: &mut App) {
    shortcuts::bind(cx);
    // The window answers both first. These are for when it isn't in front, as
    // when it is minimized.
    cx.on_action(|_: &Quit, cx| ask_shell(cx, |shell, w, cx| shell.quit(&Quit, w, cx)));
    cx.on_action(|_: &StopAndQuit, cx| {
        ask_shell(cx, |shell, w, cx| shell.stop_and_quit(&StopAndQuit, w, cx));
    });
    cx.set_menus([Menu::new("globe").items([
        MenuItem::action("Command bar…", OpenCommands),
        MenuItem::action("New thread", NewThread),
        MenuItem::action("Main Chat", OpenMainChat),
        MenuItem::action("Show or hide threads", ToggleThreads),
        MenuItem::action("Settle or reopen thread", SettleThread),
        MenuItem::action("Toggle terminal", ToggleTerminal),
        MenuItem::action("Import projects…", ImportProjects),
        MenuItem::action("Welcome to Globe…", ShowWelcome),
        MenuItem::action("Toggle sidebar", ToggleSidebar),
        MenuItem::action("Next space", NextSpace),
        MenuItem::action("Previous space", PreviousSpace),
        MenuItem::action("Space profile…", EditSpace),
        MenuItem::action("Settings…", OpenSettings),
        MenuItem::separator(),
        MenuItem::action("Stop All Agents and Quit", StopAndQuit),
        MenuItem::action("Quit globe", Quit),
    ])]);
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
    }
}

/// The shell that decides what quitting does to the agents.
struct Front(AnyWindowHandle, WeakEntity<Shell>);

impl Global for Front {}

/// Brings the window to the front and has its shell answer. Without one there
/// is nothing to ask.
fn ask_shell(
    cx: &mut App,
    answer: impl FnOnce(&mut Shell, &mut Window, &mut Context<Shell>) + 'static,
) {
    // The window may be the one that is passing the action on.
    cx.defer(move |cx| {
        let front = cx.try_global::<Front>().map(|f| (f.0, f.1.clone()));
        let asked = front.is_some_and(|(window, shell)| {
            let asked = window.update(cx, |_, window, cx| {
                window.activate_window();
                shell.update(cx, |shell, cx| answer(shell, window, cx))
            });
            matches!(asked, Ok(Ok(())))
        });
        if !asked {
            cx.quit();
        }
    });
}

const SIDEBAR_TOP: Pixels = px(44.);
const CARD_INSET: Pixels = px(8.);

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
    page: Page,
    threads: Vec<Entity<Chat>>,
    pane_scroll: ScrollHandle,
    column: Entity<Pane>,
    selected: usize,
    restore_latest: bool,
    show_settled: bool,
    show_archived: bool,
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
    watcher: Option<(PathBuf, Task<()>)>,
    grain: Arc<RenderImage>,
    welcome: Option<welcome::Step>,
    placeholder: bool,
    importing: Option<&'static str>,
    panel: Option<Panel>,
    commands: Option<commands::Commands>,
    scan: Option<Task<()>>,
    picker: Option<imports::Picker>,
    profile: Option<profile::Editor>,
    dial: dial::Dial,
    focus: FocusHandle,
    subscriptions: Entity<Subscriptions>,
    phone: Entity<PhoneAccess>,
    swipe: Swipe,
    slide: Option<Slide>,
    error: Option<&'static str>,
    unread: unread::Unread,
    /// What agents write after `@` to reach the user.
    username: String,
    /// The field for it, while its page is open.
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
            threads,
            phone,
            host,
            claim,
        } = startup;
        let engine = match host {
            Some(_) => Engine::linked(worker),
            None => Engine::new(worker),
        };
        let unclean = claim.as_ref().is_some_and(|claim| claim.unclean);
        let host = host::Host::new(host, claim);
        if !test {
            // Decoding the artwork for the Dock takes longer than building the
            // shell. The second callback runs once the first frame is on screen.
            cx.on_next_frame(window, |_, window, cx| {
                cx.on_next_frame(window, |this, _, _| this.icon.apply());
            });
        }
        let mut this = Self {
            spaces: Vec::new(),
            active: settings.active,
            switcher: Self::pane(Self::switcher, cx),
            icon: settings.icon,
            sidebar_width: settings.sidebar_width,
            // A collapsed sidebar would hide what couldn't be read.
            sidebar_collapsed: settings.sidebar_collapsed && damage.is_none(),
            sidebar_drag_offset: None,
            peek: None,
            finder: None,
            thread_menu: None,
            lifted: None,
            phone: cx.new(|cx| PhoneAccess::new(engine.clone(), phone, host.apart(), cx)),
            engine,
            host,
            preferences,
            watcher: None,
            grain: theme::dither(),
            welcome: None,
            placeholder: first_run,
            importing: None,
            panel: None,
            commands: None,
            scan: None,
            picker: None,
            profile: None,
            dial: dial::Dial::new(cx),
            focus: cx.focus_handle(),
            subscriptions: cx.new(Subscriptions::new),
            swipe: Swipe::default(),
            slide: None,
            error: None,
            unread: unread::Unread::new(damage),
            username: settings.username,
            name_field: None,
            talk: None,
            talk_side: Self::pane(Self::talk_column, cx),
            older: false,
            needs: board::NeedsPage::new(Self::pane(Self::needs_page, cx)),
            side_list: Self::pane(Self::side_tasks, cx),
            side_focus: cx.focus_handle(),
            covered: false,
        };
        for project in settings.projects {
            this.insert(project, window, cx);
        }
        this.share_spaces();
        // A window that didn't close may have died drawing its last thread.
        if unclean {
            for space in &mut this.spaces {
                space.restore_latest = false;
            }
        }
        for (index, reply) in threads {
            this.receive_threads(index, reply, window, cx);
        }
        // Opening a folder below saves the spaces, which clears the message.
        let load_error = this.error;
        Self::settle_idle_threads(cx);
        // Outside the settings, only a chat shows model names, and it draws itself.
        crate::models::share(&this.engine, cx);
        this.follow_engine(window, cx);
        this.link(window, cx);
        cx.observe_global::<Catalog>(|shell, cx| {
            crate::models::share(&shell.engine, cx);
            if shell.panel.is_some() {
                cx.notify();
            }
        })
        .detach();
        cx.on_release(Self::shutdown).detach();
        cx.on_app_quit(|this, cx| {
            this.shutdown(cx);
            async {}
        })
        .detach();
        cx.set_global(Front(window.window_handle(), cx.weak_entity()));
        Self::follow_return(window, cx);
        if let Some(preferences) = &this.preferences {
            let folder = startup::scratch_folder(preferences);
            cx.set_global(crate::chat::scratch::Scratch(folder));
        }
        let paths: Vec<_> = std::env::args_os()
            .skip(1)
            .map(PathBuf::from)
            .filter(|p| !test && p.is_dir())
            .collect();
        if first_run && paths.is_empty() {
            this.welcome_step(welcome::Step::Accounts, window, cx);
        } else {
            this.activate(window, cx);
            this.open_folders(paths, window, cx);
        }
        this.error = this.error.or(load_error);
        this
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
                        if let Some(chat) = chat.cloned() {
                            chat.update(cx, |_, cx| cx.notify());
                        }
                    }
                    Feed::Created(thread) => shell.show_created(&thread, window, cx),
                    Feed::Lost => shell.lost(window, cx),
                    Feed::Host(said) => match serde_json::from_value(said) {
                        Ok(globe_host::Said::Phone(status)) => {
                            shell.phone.update(cx, |phone, cx| phone.report(status, cx));
                        }
                        Ok(globe_host::Said::Board(told)) => shell.hear_board(told, cx),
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

    /// Gives a test shell somewhere to save.
    #[cfg(test)]
    fn use_storage(&mut self, root: PathBuf, cx: &App) {
        self.engine = Engine::new(Some(crate::archive::Worker::start(root)));
        crate::models::share(&self.engine, cx);
    }

    fn shutdown(&mut self, cx: &mut App) {
        // Phones first, so that none asks a stopping engine for anything.
        self.phone.update(cx, |phone, _| phone.shutdown());
        // A copy that is closed while it is linked closes the host's thread too,
        // so the link goes first.
        if self.host.apart() {
            self.host.leave(&self.engine);
        } else {
            self.engine.shutdown();
        }
        for space in &self.spaces {
            space.shutdown(cx);
        }
    }

    fn insert(&mut self, project: Project, window: &mut Window, cx: &mut Context<Self>) {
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
        let chat = self.chat(
            Record::new(project.root.clone()),
            &project.profile.model,
            environment.clone(),
            graph.clone(),
            window,
            cx,
        );
        let board = self.board(&project, window, cx);
        self.spaces.push(Space {
            project,
            environment,
            graph,
            page: Page::Chat,
            threads: vec![chat],
            pane_scroll: ScrollHandle::new(),
            column: Self::pane(Self::space_column, cx),
            selected: 0,
            restore_latest: true,
            show_settled: false,
            show_archived: false,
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

    /// Tells the engine what the spaces are, for its other clients.
    fn share_spaces(&self) {
        let spaces = self.spaces.iter().map(|space| shared(&space.project));
        self.engine.set_spaces(spaces.collect());
    }

    fn save(&mut self) {
        self.share_spaces();
        if self.welcome.is_some() {
            return;
        }
        if let Some(file) = &self.preferences
            && !self.unread.holds_the_only_copy()
        {
            let snapshot = Settings {
                active: self.active,
                icon: self.icon,
                sidebar_width: self.sidebar_width,
                sidebar_collapsed: self.sidebar_collapsed,
                username: self.username.clone(),
                projects: self.spaces.iter().map(|s| s.project.clone()).collect(),
            };
            self.error = snapshot.save(file).err().map(|_| "Couldn’t save spaces");
        }
    }

    fn watch_selected(&mut self, cx: &mut Context<Self>) {
        if cx.background_executor().is_test() {
            return;
        }
        let space = &self.spaces[self.active];
        let root = space.threads[space.selected].read(cx).working_directory();
        if self.watcher.as_ref().is_none_or(|(path, _)| path != &root) {
            let task = space.graph.update(cx, |g, cx| g.watch(root.clone(), cx));
            self.watcher = Some((root, task));
        }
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
        self.talk = talk;
        self.profile = None;
        self.finder = None;
        let from = self.active;
        self.touch_space(from);
        self.touch_space(index);
        self.spaces[from].graph.update(cx, |g, _| g.stop());
        self.active = index;
        if let Some(board::Spot::At(place)) = talk {
            self.channel(index, place, window, cx);
        }
        self.activate(window, cx);
        self.look(window, cx);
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

    fn open_folders(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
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
                self.watcher = None;
            }
            opened = true;
            target = if let Some(i) = self.spaces.iter().position(|s| s.project.root == root) {
                i
            } else {
                let i = self.spaces.len();
                self.insert(
                    Project {
                        profile: profiles.remove(&root).unwrap_or_default(),
                        root,
                        theme: Theme::for_space(i),
                        last_thread: None,
                        groups: Default::default(),
                        used_ms: 0,
                        seen: 0,
                    },
                    window,
                    cx,
                );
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
    }

    fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let result = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some("Open in Globe".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let paths = result.await;
            let _ = cx.update(|window, cx| {
                let _ = this.update(cx, |shell, cx| match paths {
                    Ok(Ok(Some(folders))) => shell.open_folders(folders, window, cx),
                    Ok(Ok(None)) => {}
                    _ => {
                        shell.error = Some("Couldn’t open folder");
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }

    fn find(&self, space: EntityId) -> Option<usize> {
        self.spaces.iter().position(|s| s.id() == space)
    }

    fn remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.spaces.len() == 1 {
            return;
        }
        self.slide = None;
        self.profile = None;
        self.spaces.remove(self.active).shutdown(cx);
        self.active = self.active.min(self.spaces.len() - 1);
        self.activate(window, cx);
        self.save();
        cx.notify();
    }

    fn on_swipe(&mut self, e: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.commands.is_some() || cx.has_active_drag() {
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
        let now = cx.background_executor().now();
        let over_globe =
            page == Some(Page::Graph) && !over_peek && space.graph.read(cx).contains(e.position);
        match self.swipe.feed(e, now, over_globe) {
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
            .bg(rgb(0x1b1b1f))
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
            .h(px(53.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgba(0xffffff13))
            .flex()
            .items_center()
            .pl(px(23.))
            .pr(px(14.))
            .text_size(px(13.))
            .child(
                div()
                    .truncate()
                    .max_w(relative(0.28))
                    .text_color(rgb(0xaaa7b7))
                    .child(space.project.name()),
            )
            .child(div().text_color(rgb(0xaaa7b7)).child("   /   "))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Project graph"),
            )
            .child(div().flex_1())
            .child(
                div()
                    .id("back")
                    .debug_selector(|| "back".into())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .cursor_pointer()
                    .text_color(rgb(0xbab8cc))
                    .hover(|s| s.text_color(white()))
                    .child("Back to thread")
                    .acts_on(Fixed)
                    .on_click(cx.listener(|this, _, window, cx| this.show(Page::Chat, window, cx))),
            );
        card.child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .pb(px(10.))
                    .bg(rgb(0x17171e))
                    .child(space.graph.clone()),
            )
            .child(
                div()
                    .text_center()
                    .pb(px(18.))
                    .text_size(px(12.))
                    .text_color(rgb(0xaba9b7))
                    .bg(rgb(0x17171e))
                    .child("Two-finger scroll to spin  ·  Click to stop  ·  Hover for a path"),
            )
    }

    /// The size of the open sidebar, also while the user drags its edge.
    fn sidebar_size(&self, window: &Window) -> Size<Pixels> {
        let viewport = window.viewport_size();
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

    fn sidebar_rail(&self, sidebar: Size<Pixels>, frame: &SlideFrame, window: &Window) -> Div {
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
            .child(
                div()
                    .h(px(42.))
                    .flex_shrink_0()
                    .child(reusable(&self.switcher, window)),
            )
    }
}

fn window_button(
    id: &'static str,
    label: &'static str,
    symbol: &'static str,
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
        .text_size(px(20.))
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
        .child(symbol)
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        work::drew(Part::Window);
        // Every way to change the space or its theme ends in a render, so the colour follows here.
        let ink = self.spaces[self.active].project.theme.palette().ink;
        if cx.global::<Accent>().0 != ink {
            cx.set_global(Accent(ink));
        }
        let viewport = window.viewport_size();
        let width = self.sidebar_size(window).width;
        let collapsed = self.sidebar_collapsed && self.panel.is_none();
        let mut root = div()
            .on_mouse_down(MouseButton::Left, move |event, window, _| {
                let pos = event.position;
                if event.click_count == 2
                    && (pos.y < CARD_INSET || (pos.y < SIDEBAR_TOP && (collapsed || pos.x < width)))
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
            .on_action(cx.listener(Self::quit))
            .on_action(cx.listener(Self::stop_and_quit))
            .when(
                cfg!(target_os = "linux")
                    && matches!(window.window_decorations(), Decorations::Client { .. })
                    && !window.is_fullscreen(),
                |root| {
                    root.child(
                        deferred(
                            div()
                                .absolute()
                                .top_0()
                                .right_0()
                                .flex()
                                .h(px(36.))
                                .child(window_button(
                                    "window-minimize",
                                    "Minimize",
                                    "−",
                                    |window| window.minimize_window(),
                                ))
                                .child(window_button(
                                    "window-maximize",
                                    "Maximize or restore",
                                    "□",
                                    |window| window.zoom_window(),
                                ))
                                .child(window_button("window-close", "Close", "×", |window| {
                                    window.remove_window()
                                })),
                        )
                        .with_priority(2),
                    )
                },
            );
        if let Some(stage) = self.importing {
            return root
                .bg(rgb(0x1b1b1f))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(15.))
                .child(
                    self.spaces[self.active]
                        .project
                        .theme
                        .backdrop(&self.grain, None),
                )
                .child(
                    svg()
                        .data(include_bytes!("../../../assets/globe-mark.svg"))
                        .size(px(68.))
                        .text_color(rgb(0xd1ffed)),
                )
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(24.))
                        .child("Importing projects"),
                )
                .child(
                    div()
                        .debug_selector(|| "import-progress".into())
                        .text_size(px(14.))
                        .child(stage),
                );
        }
        if let Some(step) = self.welcome {
            return root
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, w, cx| {
                    match (step, event.keystroke.key.as_str()) {
                        (welcome::Step::Accounts, "enter") => {
                            this.welcome_step(welcome::Step::Projects, w, cx)
                        }
                        (welcome::Step::Projects, "escape") => {
                            this.welcome_step(welcome::Step::Accounts, w, cx)
                        }
                        _ => return,
                    }
                    cx.stop_propagation();
                }))
                .child(self.welcome_view(step, viewport, cx));
        }
        root = root.on_action(cx.listener(|this, _: &OpenSettings, w, cx| {
            this.commands = None;
            this.open_settings(w, cx)
        }));
        if let Some(panel) = self.panel {
            let ink = self.spaces[self.active].project.theme.palette().ink;
            return root
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        if this.profile.is_some() {
                            this.escape_profile(window, cx);
                        } else {
                            this.close_settings(window, cx);
                        }
                        cx.stop_propagation();
                    }
                }))
                .child(self.settings_view(panel, viewport, width, cx))
                .child(self.title_bar(width, ink, cx))
                .child(self.sidebar_handle(width, cx));
        }
        root = root.capture_action(cx.listener(|this, _: &OpenCommands, w, cx| {
            cx.stop_propagation();
            this.toggle_commands(w, cx);
        }));
        if self.commands.is_none() {
            root = root
                .on_action(cx.listener(|this, _: &ShowWelcome, w, cx| {
                    this.slide = None;
                    this.welcome_step(welcome::Step::Accounts, w, cx);
                }))
                .on_action(cx.listener(|this, _: &ImportProjects, w, cx| {
                    this.open_settings(w, cx);
                    this.select_panel(Panel::Import, w, cx);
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
                        s.child(self.sidebar_rail(size(width, viewport.height), &frame, window))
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
            })
            .child(self.title_bar(width, frame.palette.ink, cx))
            .when(!collapsed && self.slide.is_none(), |s| {
                s.child(self.sidebar_handle(width, cx))
            })
            .children(self.thread_menu_view())
            .children(self.command_overlay(cx))
    }
}

mod board;
mod commands;
mod dial;
mod finder;
mod host;
mod imports;
mod pane;
mod peek;
mod phone;
mod profile;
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
mod unread;
mod username;
mod welcome;

#[cfg(test)]
mod perf;
#[cfg(test)]
mod tests;
