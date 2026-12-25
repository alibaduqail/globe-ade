use super::phone;
use crate::{
    archive::{Archive, Worker},
    crash,
    history::Listing,
    placement::Placement,
    spaces::{Damage, Opened, Project, Settings},
    theme::Theme,
};
use async_channel::Receiver;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

/// What the shell needs from disk. None of it needs a window, so the app
/// starts reading while macOS is still creating the first one.
pub(crate) struct Startup {
    pub(super) preferences: Option<PathBuf>,
    pub(super) first_run: bool,
    pub(super) damage: Option<Damage>,
    pub(super) settings: Settings,
    pub(super) worker: Option<Worker>,
    pub(super) crashed: Option<Crash>,
    /// The threads of each space, by its index in the settings.
    pub(super) threads: Vec<(usize, Threads)>,
    /// The phone access setting, when there is somewhere to keep it.
    pub(super) phone: Option<Arc<phone::Store>>,
}

/// The last run ended without quitting.
pub(super) struct Crash {
    /// Where panics are written down. Not every crash can write one, such as a
    /// loss of power.
    pub log: Option<PathBuf>,
    /// The thread that was on screen.
    pub thread: Option<String>,
}

pub(super) type Threads = Receiver<Result<Listing, String>>;

impl Startup {
    /// Where the window was.
    pub fn placement(&self) -> Option<&Placement> {
        self.settings.window.as_ref()
    }

    pub fn begin(preferences: Option<PathBuf>) -> Self {
        let Opened {
            mut settings,
            first_run,
            damage,
        } = preferences
            .as_deref()
            .map(Settings::open)
            .unwrap_or_default();
        if settings.projects.is_empty() {
            let root = match &preferences {
                Some(file) => projects_folder(file).join("Untitled"),
                None => std::env::current_dir().unwrap_or_default(),
            };
            // On the first run the welcome asks for a project first. Then only
            // skipping it makes this folder.
            if !first_run {
                let _ = std::fs::create_dir_all(&root);
            }
            settings.projects.push(Project {
                root: root.canonicalize().unwrap_or(root),
                theme: Theme::for_space(0),
                profile: Default::default(),
                last_thread: None,
                groups: Default::default(),
                used_ms: 0,
                instructions: None,
            });
        }
        let worker = preferences
            .as_ref()
            .and_then(|p| p.parent())
            .map(|root| Worker::start(root.to_owned()));
        let crashed = worker.as_ref().filter(|worker| worker.crashed).map(|_| {
            let log = preferences.as_ref().map(|p| p.with_file_name(crash::FILE));
            Crash {
                log: log.filter(|log| log.exists()),
                thread: (settings.projects.get(settings.active))
                    .and_then(|project| project.last_thread.clone()),
            }
        });
        let threads = worker
            .as_ref()
            .map(|worker| load(&worker.archive, &settings))
            .unwrap_or_default();
        let phone = preferences
            .as_ref()
            .and_then(|p| p.parent())
            .map(|folder| Arc::new(phone::Store::read(folder.to_owned())));
        Self {
            preferences,
            first_run,
            damage,
            settings,
            crashed,
            worker,
            threads,
            phone,
        }
    }
}

/// Where Globe makes the folders of projects it is asked to start. The user's
/// work belongs in plain sight, not beside Globe's own files.
pub(super) fn projects_folder(preferences: &Path) -> PathBuf {
    let home = dirs::home_dir()
        // A test keeps to its own folder.
        .filter(|home| !cfg!(test) || preferences.starts_with(home))
        .or_else(|| Some(preferences.parent()?.to_owned()))
        .unwrap_or_default();
    home.canonicalize().unwrap_or(home).join("GlobeProjects")
}

/// The folders for someone who has not chosen a project. Earlier versions
/// kept theirs beside the settings.
pub(super) fn scratch_folders(preferences: &Path) -> [PathBuf; 2] {
    let before = preferences.with_file_name("Workspace");
    [
        projects_folder(preferences).join("Untitled"),
        before.canonicalize().unwrap_or(before),
    ]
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
