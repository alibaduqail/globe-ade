// A glob import would bring in `gpui::test` and make `#[gpui::test]` expand into itself.
use super::{spaces_message, threads_message};
use crate::{
    history::{History, Record},
    shell::{Shell, Startup},
    spaces::{Damage, Project, Settings},
    theme::Theme,
};
use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// A data folder with a saved space for each of the projects `a`, `b` and `c`.
struct Store {
    dir: tempfile::TempDir,
    projects: Vec<PathBuf>,
}

impl Store {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let projects: Vec<_> = ["a", "b", "c"].map(|name| root.join(name)).into();
        for project in &projects {
            fs::create_dir(project).unwrap();
        }
        let store = Self { dir, projects };
        Settings {
            projects: store
                .projects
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
        .save(&store.file())
        .unwrap();
        store
    }

    fn file(&self) -> PathBuf {
        self.dir.path().join("spaces.json")
    }

    /// Changes the saved spaces as another build of Globe might have written them.
    fn edit(&self, change: impl FnOnce(&mut serde_json::Value)) -> Vec<u8> {
        let mut saved = serde_json::from_slice(&fs::read(self.file()).unwrap()).unwrap();
        change(&mut saved);
        self.write(&saved.to_string())
    }

    /// Saves two threads in this project and cuts a file of one short.
    fn damage_thread(&self, project: usize) -> PathBuf {
        let history = History::new(self.dir.path().into());
        let [kept, damaged] = [(); 2].map(|()| Record::new(self.projects[project].clone()));
        history.save(&kept).unwrap();
        history.save(&damaged).unwrap();
        let mut projects = fs::read_dir(self.dir.path().join("threads/v2")).unwrap();
        let folder = projects.next().unwrap().unwrap().path();
        let file = folder.join(&damaged.id).join("meta.json");
        fs::write(&file, "{").unwrap();
        file
    }

    fn write(&self, text: &str) -> Vec<u8> {
        fs::write(self.file(), text).unwrap();
        text.into()
    }

    /// Whether a file in the data folder still holds exactly these bytes.
    fn holds(&self, original: &[u8]) -> bool {
        fs::read_dir(self.dir.path())
            .unwrap()
            .any(|entry| fs::read(entry.unwrap().path()).is_ok_and(|bytes| bytes == original))
    }
}

/// Opens the app on a data folder, with every thread already read.
fn open<'a>(cx: &'a mut TestAppContext, file: &Path) -> (Entity<Shell>, &'a mut VisualTestContext) {
    let mut startup = Startup::begin(Some(file.into()));
    startup.worker.as_mut().unwrap().finish();
    show(cx, startup)
}

fn show(cx: &mut TestAppContext, startup: Startup) -> (Entity<Shell>, &mut VisualTestContext) {
    // Transcripts are read on threads of their own.
    cx.executor().allow_parking();
    cx.update(crate::initialize);
    let (root, cx) = cx.add_window_view(|window, cx| {
        let shell = cx.new(|cx| Shell::new(startup, window, cx));
        gpui_component::Root::new(shell, window, cx)
    });
    let shell = root.read_with(cx, |root, _| {
        root.view().clone().downcast::<Shell>().unwrap()
    });
    cx.simulate_resize(size(px(1320.), px(840.)));
    cx.run_until_parked();
    (shell, cx)
}

/// Adds a folder, which saves the spaces.
fn add_folder(shell: &Entity<Shell>, cx: &mut VisualTestContext, folder: &Path) {
    cx.update(|window, cx| {
        shell.update(cx, |s, cx| s.open_folders(vec![folder.into()], window, cx))
    });
    cx.run_until_parked();
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let place = cx.debug_bounds(selector).unwrap().center();
    cx.simulate_click(place, Modifiers::default());
    cx.run_until_parked();
}

fn roots(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Vec<PathBuf> {
    shell.read_with(cx, |s, _| {
        s.spaces
            .iter()
            .map(|space| space.project.root.clone())
            .collect()
    })
}

#[gpui::test]
fn changing_projects_preserves_connect_settings_and_inbox_snoozes(cx: &mut TestAppContext) {
    let store = Store::new();
    let elsewhere = serde_json::json!([{
        "computer": "desk", "root": "/other", "last_thread": "remote", "used_ms": 7
    }]);
    store.edit(|saved| {
        saved["username"] = "baker".into();
        saved["elsewhere"] = elsewhere.clone();
        saved["projects"][1]["snoozed"] = serde_json::json!(["waiting"]);
    });
    let (shell, cx) = open(cx, &store.file());
    add_folder(&shell, cx, &store.projects[0]);
    let saved = Settings::load(&store.file()).unwrap();
    assert_eq!(saved.active, 0);
    assert_eq!(saved.username, "baker");
    assert_eq!(serde_json::to_value(saved.elsewhere).unwrap(), elsewhere);
    assert!(saved.projects[1].snoozed.contains("waiting"));
}

#[gpui::test]
fn a_damaged_spaces_file_is_kept_and_is_not_a_first_run(cx: &mut TestAppContext) {
    let store = Store::new();
    let original = store.write("{\"projects\": [");
    let (shell, cx) = open(cx, &store.file());
    shell.read_with(cx, |s, _| {
        assert!(s.welcome.is_none());
        assert!(!s.placeholder);
    });
    add_folder(&shell, cx, &store.projects[0]);
    assert!(store.holds(&original), "the damaged file was replaced");
    assert!(cx.debug_bounds("unread-spaces").is_some());
}

#[gpui::test]
fn a_project_this_build_cannot_read_does_not_take_the_others(cx: &mut TestAppContext) {
    let store = Store::new();
    let original = store.edit(|saved| saved["projects"][1]["theme"]["top"] = "Neon".into());
    let (shell, cx) = open(cx, &store.file());
    let [a, _, c] = &store.projects[..] else {
        unreachable!()
    };
    assert_eq!(roots(&shell, cx), [a.clone(), c.clone()]);
    // The space that was on screen still is.
    shell.read_with(cx, |s, _| assert_eq!(&s.spaces[s.active].project.root, c));
    add_folder(&shell, cx, &store.projects[1]);
    assert!(store.holds(&original), "the original was replaced");
    assert!(cx.debug_bounds("unread-spaces").is_some());
}

#[cfg(unix)]
#[gpui::test]
fn a_spaces_file_that_cannot_be_kept_is_never_saved_over(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;
    let store = Store::new();
    let original = fs::read(store.file()).unwrap();
    let mode = |mode| {
        fs::set_permissions(store.file(), fs::Permissions::from_mode(mode)).unwrap();
    };
    mode(0o000);
    let (shell, cx) = open(cx, &store.file());
    add_folder(&shell, cx, &store.projects[0]);
    // So do other changes, such as hiding the sidebar.
    for _ in 0..2 {
        shell.update_in(cx, |s, window, cx| s.toggle_sidebar(window, cx));
    }
    cx.run_until_parked();
    mode(0o600);
    assert_eq!(fs::read(store.file()).unwrap(), original);
    assert!(cx.debug_bounds("unread-spaces").is_some());
}

#[gpui::test]
fn a_thread_that_cannot_be_read_is_reported_in_its_space(cx: &mut TestAppContext) {
    let store = Store::new();
    let damaged = store.damage_thread(2);

    let (shell, cx) = open(cx, &store.file());
    assert!(cx.debug_bounds("unread-threads").is_some());
    // The file stays where it was.
    assert_eq!(fs::read_to_string(&damaged).unwrap(), "{");
    // Another space has nothing to report.
    cx.update(|window, cx| shell.update(cx, |s, cx| s.switch(0, window, cx)));
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(cx.debug_bounds("unread-threads").is_none());
}

#[gpui::test]
fn a_thread_is_read_when_it_is_first_shown(cx: &mut TestAppContext) {
    let store = Store::new();
    let history = History::new(store.dir.path().into());
    let records = ["On screen", "Elsewhere", "Broken"].map(|title| {
        let mut record = Record::new(store.projects[2].clone());
        record.title = title.into();
        record.pinned = true;
        let session = &mut record.session;
        session.import_exchange(format!("Ask about {title}"), "An answer.".into());
        history.save(&record).unwrap();
        record
    });
    store.edit(|saved| saved["projects"][2]["last_thread"] = records[0].id.clone().into());
    let folder = fs::read_dir(store.dir.path().join("threads/v2")).unwrap();
    let folder = folder.last().unwrap().unwrap().path();
    let broken = folder.join(&records[2].id).join("snapshot.json");
    fs::write(&broken, "{").unwrap();

    let startup = Startup::begin(Some(store.file()));
    // The first frame has the lists. The engine of a linked window still needs
    // the storage thread, so this doesn't end it.
    while startup
        .threads
        .iter()
        .any(|(_, listing)| listing.is_empty())
    {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let (shell, cx) = show(cx, startup);
    assert!(
        cx.debug_bounds("unread-threads").is_none(),
        "nobody read it yet"
    );
    // It came with the list, so the first frame has it.
    let shows_reply = |cx: &mut VisualTestContext| cx.debug_bounds("live-answer").is_some();
    assert!(shows_reply(cx));

    let select = |title: &str, cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            shell.update(cx, |s, cx| {
                let threads = &s.spaces[s.active].threads;
                let wanted = threads
                    .iter()
                    .find(|chat| chat.read(cx).summary().title == title);
                let id = wanted.unwrap().entity_id();
                s.select_thread(id, window, cx);
            })
        });
        cx.run_until_parked();
    };
    let wait = |cx: &mut VisualTestContext, done: &dyn Fn(&mut VisualTestContext) -> bool| {
        let start = std::time::Instant::now();
        while !done(cx) {
            assert!(start.elapsed().as_secs() < 10, "the thread never opened");
            std::thread::sleep(std::time::Duration::from_millis(5));
            cx.run_until_parked();
        }
    };
    select("Elsewhere", cx);
    wait(cx, &shows_reply);
    select("Broken", cx);
    wait(cx, &|cx| cx.debug_bounds("thread-error").is_some());
    assert!(!shows_reply(cx));
    assert_eq!(fs::read_to_string(&broken).unwrap(), "{");
}

#[test]
fn each_message_says_how_much_is_missing_and_where_it_is() {
    let damage = |left_out, copy: Option<&str>| Damage {
        file: "/data/spaces.json".into(),
        left_out,
        folders: Vec::new(),
        copy: copy.map(Into::into),
    };
    let kept = Some("/data/spaces-unreadable-1.json");
    let named = Damage {
        folders: vec!["/work/bakery".into()],
        ..damage(Some(1), kept)
    };
    assert!(spaces_message(&named).starts_with("Couldn’t read the project /work/bakery."));
    assert_eq!(
        spaces_message(&damage(None, kept)),
        "Couldn’t read your saved projects. Add your folders again to get their threads back. \
         The earlier file is kept at /data/spaces-unreadable-1.json"
    );
    assert!(
        spaces_message(&damage(Some(1), kept))
            .starts_with("Couldn’t read 1 project. Add its folder again to get its threads back.")
    );
    assert!(spaces_message(&damage(Some(3), kept)).starts_with("Couldn’t read 3 projects."));
    assert_eq!(
        spaces_message(&damage(Some(0), kept)),
        "Couldn’t read some settings. The earlier file is kept at /data/spaces-unreadable-1.json"
    );
    assert_eq!(
        spaces_message(&damage(None, None)),
        "Couldn’t read your saved projects or copy the file, so changes to spaces won’t be saved. \
         Check /data/spaces.json, then restart Globe."
    );
    let folder = dirs::home_dir().unwrap().join("threads");
    assert_eq!(
        threads_message(1, &folder),
        "Couldn’t read 1 thread. Its file is still in ~/threads"
    );
    assert_eq!(
        threads_message(2, Path::new("/data/threads")),
        "Couldn’t read 2 threads. Their files are still in /data/threads"
    );
}

#[gpui::test]
fn the_notes_leave_room_for_threads_in_the_smallest_window(cx: &mut TestAppContext) {
    let store = Store::new();
    store.edit(|saved| saved["projects"][1]["theme"]["top"] = "Neon".into());
    store.damage_thread(2);

    let (_, cx) = open(cx, &store.file());
    cx.simulate_resize(size(px(720.), px(500.)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("unread-spaces").is_some());
    assert!(cx.debug_bounds("unread-threads").is_some());
    // Room for the heading and a few rows, above the row of spaces.
    let new_thread = cx.debug_bounds("new-thread").unwrap();
    assert!(new_thread.bottom() < px(330.), "{new_thread:?}");
}

#[gpui::test]
fn after_a_crash_globe_opens_without_the_last_thread(cx: &mut TestAppContext) {
    let store = Store::new();
    let mut record = Record::new(store.projects[2].clone());
    record.title = "Breaks the window".into();
    History::new(store.dir.path().into()).save(&record).unwrap();
    let id = record.id.clone();
    store.edit(|saved| {
        saved["projects"][2]["last_thread"] = id.into();
        saved["sidebar_collapsed"] = true.into();
    });
    let title = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
        shell.read_with(cx, |s, cx| {
            let space = &s.spaces[s.active];
            let title = space.threads[space.selected].read(cx).summary().title;
            (space.threads.len(), title.into_owned())
        })
    };

    // What a Globe that never quit leaves behind.
    let running = store.dir.path().join("running");
    fs::create_dir(&running).unwrap();
    fs::write(running.join("dead.agents"), "").unwrap();
    let (shell, w) = open(cx, &store.file());
    assert_eq!(title(&shell, w), (2, "New thread".into()));
    assert!(w.debug_bounds("crashed").is_some());
    // This crash left no log to show.
    assert!(w.debug_bounds("show-crashed").is_none());
    assert_eq!(fs::read_dir(&running).unwrap().count(), 0);
    click(w, "close-crashed");
    assert!(w.debug_bounds("crashed").is_none());

    fs::write(running.join("dead.agents"), "").unwrap();
    fs::write(store.dir.path().join(globe_host::crash::FILE), "").unwrap();
    let (shell, w) = open(cx, &store.file());
    assert!(w.debug_bounds("show-crashed").is_some());
    // The note leads to the thread it means.
    click(w, "open-crashed");
    assert_eq!(title(&shell, w).1, "Breaks the window");
    assert!(w.debug_bounds("crashed").is_none());

    // That run quit, so the next one goes back to the thread.
    let (shell, w) = open(cx, &store.file());
    assert_eq!(title(&shell, w), (1, "Breaks the window".into()));
    assert!(w.debug_bounds("crashed").is_none());
}
