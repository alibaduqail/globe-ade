use super::{Origin, host};
use crate::{
    archive::{Archive, Worker},
    chat::scratch::Scratch,
    history::Listing,
    placement::Placement,
    spaces::{Damage, InheritedWorkspace, Opened, Project, Settings},
    theme::Theme,
};
use async_channel::Receiver;
use globe_host::crash;
use rustix::{
    fs::{self, Mode, OFlags},
    io::Errno,
};
use std::path::{Path, PathBuf};

/// What the shell needs from disk. None of it needs a window, so the app
/// starts reading while macOS is still creating the first one.
pub(crate) struct Startup {
    pub(super) launch: crate::cli::Launch,
    pub(super) folders: Vec<OpenedFolder>,
    pub(super) preferences: Option<PathBuf>,
    pub(super) scratch: Option<Scratch>,
    pub(super) unavailable_scratch: Vec<Project>,
    pub(super) first_run: bool,
    pub(super) damage: Option<Damage>,
    pub(super) settings: Settings,
    pub(super) worker: Option<Worker>,
    pub(super) crashed: Option<Crash>,
    /// The threads of each space, by its index in the settings.
    pub(super) threads: Vec<(usize, Threads)>,
    /// Where the settings are, which phone access keeps its own beside.
    pub(super) phone: Option<PathBuf>,
    /// Where the agents run, when it isn't this process.
    pub(crate) host: Option<host::At>,
    pub(crate) claim: Option<host::Claim>,
}

/// Resolve the directory and read its t3.json before the first composer is
/// created. An open project never receives a late workspace choice.
pub(super) struct OpenedFolder {
    pub root: PathBuf,
    pub workspace: InheritedWorkspace,
    pub initial_workspace: Option<crate::spaces::ThreadEnvMode>,
}

impl OpenedFolder {
    pub(super) fn workspace(root: &Path, scratch: Option<&Scratch>) -> InheritedWorkspace {
        if scratch.is_some_and(|s| s.origin(root) != Origin::Project) {
            return InheritedWorkspace::BuiltIn;
        }
        crate::environment::inherited_workspace(root)
    }

    pub(super) fn read(paths: Vec<PathBuf>, scratch: Option<&Scratch>) -> Vec<Self> {
        paths
            .into_iter()
            .filter_map(|path| {
                let root = path.canonicalize().ok()?;
                root.is_dir().then(|| Self {
                    workspace: Self::workspace(&root, scratch),
                    initial_workspace: None,
                    root,
                })
            })
            .collect()
    }
}

/// Something of Globe's ended without quitting.
pub(super) struct Crash {
    /// The window of the last run, which opens without its last thread then.
    pub window: bool,
    /// What ran the agents, which cut off their replies.
    pub host: bool,
    /// Where panics are written down. Not every crash can write one, such as a
    /// loss of power.
    pub log: Option<PathBuf>,
    /// The thread that was on screen as the window went.
    pub thread: Option<String>,
}

impl Crash {
    pub fn new(
        window: bool,
        host: bool,
        thread: Option<String>,
        preferences: Option<&Path>,
    ) -> Self {
        let log = preferences.map(|p| p.with_file_name(crash::FILE));
        Self {
            window,
            host,
            log: log.filter(|log| log.exists()),
            thread,
        }
    }
}

pub(super) type Threads = Receiver<Result<Listing, String>>;

impl Startup {
    /// Called before GPUI starts, including for paths supplied on the command line.
    pub(crate) fn set_launch(&mut self, mut launch: crate::cli::Launch) {
        let paths = std::mem::take(&mut launch.folders);
        if !paths.is_empty() {
            let scratch = self.scratch.as_ref();
            let folders = &mut self.folders;
            std::thread::scope(|scope| {
                scope.spawn(|| *folders = OpenedFolder::read(paths, scratch));
            });
            launch.missing |= self.folders.is_empty();
        }
        self.launch = launch;
    }

    /// Where the window was.
    pub fn placement(&self) -> Option<&Placement> {
        self.settings.window.as_ref()
    }

    /// Whether agents went on while no window was open. Then a click on what they
    /// had to say can be what starts Globe.
    pub fn resumes(&self) -> bool {
        let host = self.host.as_ref();
        host.is_some_and(|host| globe_host::taken(&host.data))
    }

    /// Everything in this process.
    pub fn begin(preferences: Option<PathBuf>) -> Self {
        Self::read(preferences, None, None)
    }

    /// A window whose agents run in a host, which owns the threads. The window
    /// reads what is on disk as well, so that its first frame waits for no host.
    pub fn linked(
        preferences: Option<PathBuf>,
        host: host::At,
        claim: Option<host::Claim>,
    ) -> Self {
        Self::read(preferences, Some(host), claim)
    }

    fn read(
        preferences: Option<PathBuf>,
        host: Option<host::At>,
        claim: Option<host::Claim>,
    ) -> Self {
        let Opened {
            mut settings,
            mut first_run,
            damage,
        } = preferences
            .as_deref()
            .map(Settings::open)
            .unwrap_or_default();
        let scratch = preferences.as_deref().map(scratch_folders);
        let unavailable_scratch = scratch
            .as_ref()
            .map(|scratch| super::scratch::unavailable(scratch, &mut settings))
            .unwrap_or_default();
        if let Some(scratch) = &scratch {
            let had_projects = !settings.projects.is_empty() || !unavailable_scratch.is_empty();
            check_scratch(scratch, &mut settings);
            first_run |= had_projects && settings.projects.is_empty();
        }
        if settings.projects.is_empty() {
            let root = match &preferences {
                Some(file) => {
                    // Keep the intended path even if a link is there. Only Skip
                    // may create it on a first run.
                    let root = projects_folder(file).join("Untitled");
                    if !first_run && make_scratch(&root).is_err() {
                        first_run = true;
                    }
                    root
                }
                None => std::env::current_dir().unwrap_or_default(),
            };
            settings.projects.push(Project {
                root,
                theme: Theme::for_space(0),
                profile: Default::default(),
                last_thread: None,
                groups: Default::default(),
                snoozed: Default::default(),
                used_ms: 0,
                instructions: None,
            });
        }
        let worker = preferences
            .as_ref()
            .and_then(|p| p.parent())
            .map(|root| match host {
                Some(_) => Worker::read_only(root.to_owned()),
                None => Worker::start(root.to_owned()),
            });
        // A host says by itself how the one before it ended.
        let both = worker.as_ref().is_some_and(|worker| worker.crashed);
        let window = both || claim.as_ref().is_some_and(|claim| claim.unclean);
        let crashed = window.then(|| {
            let shown = settings.projects.get(settings.active);
            let last = shown.and_then(|project| project.last_thread.clone());
            Crash::new(window, both, last, preferences.as_deref())
        });
        let threads = worker
            .as_ref()
            .filter(|_| !first_run)
            .map(|worker| load(&worker.archive, &settings))
            .unwrap_or_default();
        // Archive listing can run while the project files are being read.
        if preferences.is_some() && !first_run {
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    for project in &mut settings.projects {
                        project.profile.inherited_workspace =
                            OpenedFolder::workspace(&project.root, scratch.as_ref());
                    }
                });
            });
        }
        let phone = preferences
            .as_ref()
            .and_then(|p| p.parent())
            .map(std::path::Path::to_owned);
        Self {
            launch: Default::default(),
            folders: Vec::new(),
            preferences,
            scratch,
            unavailable_scratch,
            first_run,
            damage,
            settings,
            crashed,
            worker,
            threads,
            phone,
            host,
            claim,
        }
    }
}

/// Where Globe makes the folders of projects it is asked to start. The user's
/// work belongs in plain sight, not beside Globe's own files.
pub(super) fn projects_folder(preferences: &Path) -> PathBuf {
    let home = dirs::home_dir()
        // A test keeps to its own folder.
        .filter(|_| !cfg!(test))
        .or_else(|| Some(preferences.parent()?.to_owned()))
        .unwrap_or_default();
    home.canonicalize().unwrap_or(home).join("GlobeProjects")
}

/// The folders for someone who has not chosen a project. Earlier versions
/// kept theirs beside the settings.
fn scratch_folders(preferences: &Path) -> Scratch {
    let data = preferences.parent().unwrap_or(Path::new("."));
    Scratch {
        root: preferences.with_file_name("scratch"),
        welcome: [
            projects_folder(preferences).join("Untitled"),
            data.canonicalize()
                .unwrap_or_else(|_| data.to_owned())
                .join("Workspace"),
        ],
    }
}

fn scratch_available(folder: &Path) -> bool {
    let directory = |path: &Path| path.symlink_metadata().is_ok_and(|meta| meta.is_dir());
    folder.parent().is_some_and(directory) && directory(folder)
}

/// Create the leaf exclusively, relative to the directory we opened. A link
/// swapped in for GlobeProjects cannot redirect the creation.
pub(super) fn make_scratch(folder: &Path) -> rustix::io::Result<()> {
    if !folder.ends_with("GlobeProjects/Untitled") {
        return Err(Errno::INVAL);
    }
    let projects = folder.parent().ok_or(Errno::INVAL)?;
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let home = fs::open(projects.parent().ok_or(Errno::INVAL)?, flags, Mode::empty())?;
    let name = projects.file_name().ok_or(Errno::INVAL)?;
    match fs::mkdirat(&home, name, Mode::RWXU) {
        Ok(()) | Err(Errno::EXIST) => {}
        Err(error) => return Err(error),
    }
    let dir = fs::openat(&home, name, flags, Mode::empty())?;
    fs::mkdirat(&dir, folder.file_name().ok_or(Errno::INVAL)?, Mode::RWXU)?;
    let created = fs::statat(&dir, "Untitled", fs::AtFlags::SYMLINK_NOFOLLOW)?;
    let visible = fs::statat(fs::CWD, folder, fs::AtFlags::SYMLINK_NOFOLLOW)?;
    if !scratch_available(folder)
        || (created.st_dev, created.st_ino) != (visible.st_dev, visible.st_ino)
    {
        return Err(Errno::NOTDIR);
    }
    Ok(())
}

/// Keep a missing or redirected scratch project recoverable by reopening its
/// original folder. Never load its chats against the replacement.
fn check_scratch(scratch: &Scratch, settings: &mut Settings) {
    let active = settings.active;
    for (index, project) in std::mem::take(&mut settings.projects)
        .into_iter()
        .enumerate()
    {
        if scratch.origin(&project.root) == Origin::Welcome && !scratch_available(&project.root) {
            if index < active {
                settings.active -= 1;
            }
            settings.removed.push(project);
        } else {
            settings.projects.push(project);
        }
    }
    settings.active = settings
        .active
        .min(settings.projects.len().saturating_sub(1));
}

/// The archive reads one project at a time, so the space on screen goes first.
fn load(archive: &Archive, settings: &Settings) -> Vec<(usize, Threads)> {
    let mut order: Vec<_> = (0..settings.projects.len()).collect();
    order.sort_by_key(|&i| i != settings.active);
    order
        .into_iter()
        .map(|i| {
            let project = &settings.projects[i];
            // Only one thread is on screen, and only that one has to be read.
            let last = project.last_thread.clone();
            let last = last.filter(|_| i == settings.active);
            (i, archive.load(project.root.clone(), last))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::Startup;
    use crate::{
        history::{History, Record},
        shell::Shell,
        spaces::{Project, Settings},
        theme::Theme,
    };
    use globe_core::session::{Command, Event};
    use gpui::{AppContext, Entity, TestAppContext, VisualTestContext};
    use std::{cell::Cell, path::PathBuf, rc::Rc};

    struct Store {
        dir: tempfile::TempDir,
        projects: Vec<PathBuf>,
    }

    impl Store {
        /// Three spaces with the last one on screen.
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let projects: Vec<_> = ["a", "b", "c"].map(|p| dir.path().join(p)).into();
            Settings {
                projects: projects
                    .iter()
                    .map(|root| Project {
                        root: root.clone(),
                        theme: Theme::for_space(0),
                        profile: Default::default(),
                        last_thread: None,
                        groups: Default::default(),
                        snoozed: Default::default(),
                        used_ms: 0,
                        instructions: None,
                    })
                    .collect(),
                active: 2,
                ..Default::default()
            }
            .save(&dir.path().join("spaces.json"))
            .unwrap();
            Self { dir, projects }
        }

        fn save(&self, space: usize, title: &str, events: Vec<Event>) {
            let mut record = Record::new(self.projects[space].clone());
            record.title = title.into();
            for event in events {
                record.session.apply(event);
            }
            History::new(self.dir.path().into()).save(&record).unwrap();
        }

        /// Starts up with every thread already listed, before a window exists.
        fn begin(&self, cx: &TestAppContext) -> Startup {
            // Transcripts are read on threads of their own.
            cx.executor().allow_parking();
            let mut startup = Startup::begin(Some(self.dir.path().join("spaces.json")));
            startup.worker.as_mut().unwrap().finish();
            startup
        }
    }

    fn show(cx: &mut TestAppContext, startup: Startup) -> (Entity<Shell>, &mut VisualTestContext) {
        cx.update(crate::initialize);
        cx.add_window_view(|window, cx| Shell::new(startup, window, cx))
    }

    fn titles(shell: &Shell, cx: &gpui::App) -> Vec<(usize, String)> {
        shell
            .spaces
            .iter()
            .map(|space| {
                let selected = space.threads[space.selected].read(cx).summary().title;
                (space.threads.len(), selected.into_owned())
            })
            .collect()
    }

    #[gpui::test]
    fn redirected_scratch_folders_are_not_reopened(cx: &mut TestAppContext) {
        use std::{fs, os::unix::fs::symlink};

        let store = Store::new();
        let home = store.dir.path().canonicalize().unwrap();
        let file = home.join("spaces.json");
        let mut settings = Settings::load(&file).unwrap();
        fs::create_dir(home.join("Other")).unwrap();
        fs::create_dir(home.join("Other/Untitled")).unwrap();
        symlink(home.join("Other"), home.join("GlobeProjects")).unwrap();
        symlink(home.join("Other"), home.join("Workspace")).unwrap();
        settings.projects[0].root = home.join("GlobeProjects/Untitled");
        settings.projects[1].root = home.join("Workspace");
        fs::create_dir(&settings.projects[2].root).unwrap();
        settings.save(&file).unwrap();

        let startup = store.begin(cx);
        assert_eq!(startup.settings.projects, settings.projects[2..]);
        assert_eq!(startup.settings.active, 0);
        assert_eq!(startup.threads.len(), 1);
        // Opening the original folders again can recover their profiles.
        assert_eq!(startup.settings.removed, settings.projects[..2]);
    }

    #[gpui::test]
    fn a_missing_welcome_folder_is_not_recreated_over_old_chats(cx: &mut TestAppContext) {
        let store = Store::new();
        let home = store.dir.path().canonicalize().unwrap();
        let file = home.join("spaces.json");
        let mut settings = Settings::load(&file).unwrap();
        settings.projects.truncate(1);
        let root = home.join("GlobeProjects/Untitled");
        settings.projects[0].root = root.clone();
        settings.projects[0].snoozed.insert("waiting".into());
        settings.save(&file).unwrap();
        let startup = store.begin(cx);
        assert!(startup.first_run);
        assert!(startup.threads.is_empty());
        assert_eq!(startup.settings.removed, settings.projects);
        assert!(!root.exists());
    }

    #[gpui::test]
    fn existing_globe_projects_keep_worktrees_until_the_user_changes_the_choice(
        cx: &mut TestAppContext,
    ) {
        use crate::spaces::{InheritedWorkspace, ThreadEnvMode};
        use globe_engine::thread::WorkspaceChoice::{NewWorktree, Project};
        use std::fs;

        let store = Store::new();
        let file = store.dir.path().join("spaces.json");
        let theme = Theme::for_space(0);
        for root in &store.projects {
            fs::create_dir(root).unwrap();
            fs::write(root.join("t3.json"), r#"{"defaultThreadEnvMode":"local"}"#).unwrap();
        }
        let legacy = serde_json::json!({
            "projects": [
                {"root": store.projects[0], "theme": theme, "profile": {"name": "Existing"}},
                {"root": store.projects[1], "theme": theme,
                    "profile": {"defaultThreadEnvMode": "local"}}
            ],
            "removed": [{"root": store.projects[2], "theme": theme}]
        });
        fs::write(&file, legacy.to_string()).unwrap();
        let first = store.begin(cx);
        assert!(first.damage.is_none());
        let projects = &first.settings.projects;
        assert_eq!(
            projects[0].profile.workspace_source(),
            InheritedWorkspace::File(ThreadEnvMode::Local)
        );
        assert_eq!(projects[0].profile.starting_workspace(), NewWorktree);
        assert_eq!(projects[1].profile.starting_workspace(), Project);
        first.settings.save(&file).unwrap();
        drop(first);

        let mut next = store.begin(cx);
        assert_eq!(
            next.settings.projects[0].profile.starting_workspace(),
            NewWorktree
        );
        assert_eq!(
            next.settings.removed[0].profile.workspace,
            Some(ThreadEnvMode::Worktree)
        );
        // Choosing Inherit in the editor opts into this project's local setting.
        next.settings.projects[0].profile.workspace = None;
        next.settings.save(&file).unwrap();
        drop(next);
        let reopened = store.begin(cx);
        assert_eq!(
            reopened.settings.projects[0].profile.starting_workspace(),
            Project
        );
        assert_eq!(
            reopened.settings.projects[1].profile.workspace,
            Some(ThreadEnvMode::Local)
        );
    }

    #[gpui::test]
    fn project_workspace_launcher_reads_only_projects_before_the_first_composer(
        cx: &mut TestAppContext,
    ) {
        use crate::{chat::scratch::Scratch, cli::Launch};
        use globe_engine::thread::WorkspaceChoice;

        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let scratch = Scratch {
            root: base.join("scratch"),
            welcome: [base.join("Welcome"), base.join("Workspace")],
        };
        let project = base.join("project");
        let folders = vec![
            scratch.root.join("note"),
            scratch.welcome[0].clone(),
            project.clone(),
        ];
        for folder in &folders {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(
                folder.join("t3.json"),
                r#"{"defaultThreadEnvMode":"local"}"#,
            )
            .unwrap();
        }
        let mut startup = Startup::begin(None);
        startup.scratch = Some(scratch);
        startup.set_launch(Launch {
            folders,
            ..Launch::default()
        });
        std::fs::write(
            project.join("t3.json"),
            r#"{"defaultThreadEnvMode":"worktree"}"#,
        )
        .unwrap();
        let (shell, w) = show(cx, startup);
        shell.read_with(w, |s, cx| {
            let choices: Vec<_> = s
                .spaces
                .iter()
                .skip(1)
                .map(|space| {
                    let id = space.threads[space.selected].read(cx).id();
                    s.engine.thread(id).unwrap().read(|t| t.workspace_choice())
                })
                .collect();
            assert_eq!(
                choices,
                [
                    WorkspaceChoice::default(),
                    WorkspaceChoice::default(),
                    WorkspaceChoice::Project
                ]
            );
        });
    }

    #[gpui::test]
    fn project_workspace_applies_to_new_threads_without_replacing_a_saved_draft(
        cx: &mut TestAppContext,
    ) {
        use globe_engine::thread::WorkspaceChoice::{NewWorktree, Project};

        let store = Store::new();
        let root = &store.projects[2];
        std::fs::create_dir(root).unwrap();
        std::fs::write(root.join("t3.json"), r#"{"defaultThreadEnvMode":"local"}"#).unwrap();
        let mut saved = Record::new(root.clone());
        saved.draft = "Written before the project changed".into();
        History::new(store.dir.path().into()).save(&saved).unwrap();
        let startup = store.begin(cx);
        let (shell, w) = show(cx, startup);
        w.run_until_parked();
        let selected = |w: &VisualTestContext| {
            shell.read_with(w, |s, cx| {
                let space = &s.spaces[s.active];
                let id = space.threads[space.selected].read(cx).id();
                s.engine
                    .thread(id)
                    .unwrap()
                    .read(|t| (t.record().id.clone(), t.workspace_choice()))
            })
        };
        assert_eq!(selected(w), (saved.id, NewWorktree));
        w.update(|window, cx| shell.update(cx, |s, cx| s.new_in_project(window, cx)));
        w.run_until_parked();
        assert_eq!(selected(w).1, Project);
    }

    #[gpui::test]
    fn threads_read_before_the_window_reach_their_own_space(cx: &mut TestAppContext) {
        let store = Store::new();
        store.save(0, "First", vec![]);
        store.save(2, "Third", vec![]);
        let startup = store.begin(cx);
        let order: Vec<_> = startup.threads.iter().map(|(i, _)| *i).collect();
        assert_eq!(order, [2, 0, 1]);
        cx.update(crate::initialize);
        cx.add_window_view(|window, cx| {
            let shell = cx.new(|cx| Shell::new(startup, window, cx));
            // Listed before the first frame, not after it.
            assert_eq!(
                titles(shell.read(cx), cx),
                [
                    (1, "First".into()),
                    (1, "New thread".into()),
                    (1, "Third".into())
                ]
            );
            gpui_component::Root::new(shell, window, cx)
        });
    }

    #[gpui::test]
    fn typing_right_after_launch_goes_to_the_restored_thread(cx: &mut TestAppContext) {
        let store = Store::new();
        store.save(2, "Third", vec![]);
        cx.update(crate::initialize);
        let startup = store.begin(cx);
        let (root, cx) = cx.add_window_view(|window, cx| {
            let shell = cx.new(|cx| Shell::new(startup, window, cx));
            gpui_component::Root::new(shell, window, cx)
        });
        cx.run_until_parked();
        cx.simulate_input("hello");
        let shell = root.read_with(cx, |root, _| {
            root.view().clone().downcast::<Shell>().unwrap()
        });
        shell.read_with(cx, |s, cx| {
            let chat = s.spaces[2].threads[s.spaces[2].selected].read(cx);
            assert_eq!(chat.summary().title, "Third");
            assert_eq!(chat.draft_text(cx).as_deref(), Some("hello"));
        });
    }

    #[gpui::test]
    fn only_a_visible_change_redraws_when_a_space_loads(cx: &mut TestAppContext) {
        let store = Store::new();
        let startup = store.begin(cx);
        let (shell, cx) = show(cx, startup);
        // In the all-projects inbox the other projects are on screen too.
        shell.update(cx, |s, cx| {
            s.inbox.scope = crate::shell::inbox::Scope::Project;
            cx.notify();
        });
        cx.run_until_parked();
        let redraws = Rc::new(Cell::new(0));
        let count = redraws.clone();
        cx.update(|_, cx| {
            cx.observe(&shell, move |_, _| count.set(count.get() + 1))
                .detach();
        });
        let mut load = |space: usize, title: &str, events| {
            store.save(space, title, events);
            let history = History::new(store.dir.path().into());
            let (reply, threads) = async_channel::bounded(1);
            reply
                .try_send(history.list(&store.projects[space]))
                .unwrap();
            redraws.set(0);
            cx.update(|window, cx| {
                shell.update(cx, |s, cx| s.receive_threads(space, threads, window, cx));
            });
            cx.run_until_parked();
            redraws.get() > 0
        };
        assert!(load(2, "On screen", vec![]));
        assert!(!load(0, "Off screen", vec![]));
        // Nothing runs in a loaded thread, so the switcher has nothing to add.
        let prompt = vec![Event::Sent(Command::Prompt("Go".into()))];
        assert!(!load(1, "Interrupted", prompt));
        shell.read_with(cx, |s, cx| {
            assert!(!s.spaces[1].threads[0].read(cx).summary().busy);
        });

        // The space that loaded off screen is current as soon as it is shown.
        cx.update(|window, cx| shell.update(cx, |s, cx| s.switch(0, window, cx)));
        shell.read_with(cx, |s, cx| {
            assert_eq!(titles(s, cx)[0], (1, "Off screen".into()));
        });
    }
}
