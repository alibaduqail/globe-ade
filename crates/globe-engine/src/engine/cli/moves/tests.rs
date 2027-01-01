#![allow(clippy::unwrap_used)]

use super::*;
use crate::{
    archive::Worker,
    engine::cli::{Command, LaunchWorkspace, common},
    models::Model,
    thread::Action as Change,
};
use globe_core::{
    portable::Exchange,
    runtime::{InteractionMode, Permissions},
};
use std::process::{Command as Process, Stdio};

fn git(folder: &Path, args: &[&str]) {
    let done = Process::new("git")
        .current_dir(folder)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(done.success(), "git {args:?}");
}

struct Computer {
    engine: Engine,
    space: Space,
    data: PathBuf,
}

#[test]
fn a_window_cannot_act_as_the_host_for_a_move() {
    let directory = tempfile::tempdir().unwrap();
    let replica = Engine::linked(Some(Worker::read_only(directory.path().to_owned())));
    let error = profile(&replica, directory.path()).unwrap_err();
    assert!(error.contains("own"), "{error}");
    replica.shutdown();
}

impl Computer {
    fn open(data: &Path, project: &Path) -> Self {
        let space = Space {
            root: project.to_owned(),
            name: "Project".into(),
            symbol: "P".into(),
            colors: (0, 0),
            model: Model::default(),
            instructions: Some(false),
        };
        let engine = Engine::new(Some(Worker::start(data.to_owned())));
        engine.set_spaces(vec![space.clone()]);
        engine.load(&space.root, space.model.clone()).unwrap();
        Self {
            engine,
            space,
            data: data.to_owned(),
        }
    }

    fn run<T: serde::de::DeserializeOwned>(&self, action: Action) -> Result<T, String> {
        action
            .run(&self.engine)
            .map(|value| serde_json::from_value(value).unwrap())
    }

    fn review(&self, thread: &str) -> Result<Review, String> {
        self.run(Action::Review {
            thread: thread.into(),
            files: None,
        })
    }

    fn inspect(&self, package: &Package) -> Result<Arrival, String> {
        self.run(Action::Inspect {
            project: ProjectRef::Id(self.space.id()),
            package: Box::new(package.clone()),
        })
    }

    fn import(&self, package: &Package) -> Result<Imported, String> {
        self.run(Action::Import {
            approved: Box::new(self.inspect(package)?),
            package: Box::new(package.clone()),
        })
    }

    fn empty(&self) -> bool {
        self.engine.slots().is_empty()
            && fs::read_dir(self.data.join("worktrees")).map_or(0, Iterator::count) == 0
    }
}

/// Two clones of one project, each with a Globe profile of its own. The first
/// has a conversation, a commit that nobody pushed and edits.
struct Pair {
    _dir: tempfile::TempDir,
    from: Computer,
    to: Computer,
    thread: String,
}

impl Pair {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (first, second) = (root.join("first"), root.join("second"));
        let origin = root.join("origin");
        fs::create_dir(&origin).unwrap();
        git(&origin, &["init", "-q", "-b", "main"]);
        fs::write(origin.join("kept.txt"), "one\n").unwrap();
        git(&origin, &["add", "."]);
        git(&origin, &["commit", "-qm", "Base"]);
        for clone in [&first, &second] {
            let clone = clone.to_str().unwrap();
            git(&root, &["clone", "-q", origin.to_str().unwrap(), clone]);
        }
        fs::write(first.join("committed.txt"), "not pushed\n").unwrap();
        git(&first, &["add", "."]);
        git(&first, &["commit", "-qm", "Not pushed"]);
        fs::write(first.join("kept.txt"), "one\ntwo\n").unwrap();
        fs::write(first.join("new.txt"), "new\n").unwrap();

        let from = Computer::open(&root.join("from"), &first);
        let to = Computer::open(&root.join("to"), &second);
        let exchange = |user: &str, assistant: &str| Exchange {
            user: user.into(),
            assistant: assistant.into(),
        };
        let copy = ThreadCopy::select(
            "original",
            2,
            [
                exchange("Add a line", "Added."),
                exchange("Another", "Done."),
            ]
            .into_iter(),
        )
        .unwrap();
        from.engine
            .import_copy(&from.space, copy)
            .recv_blocking()
            .unwrap()
            .unwrap();
        let thread = from.engine.slots()[0].id.clone();
        from.engine
            .thread(&thread)
            .unwrap()
            .desk(Change::SetHistory {
                index: 1,
                enabled: true,
            })
            .unwrap();
        Self {
            _dir: dir,
            from,
            to,
            thread,
        }
    }

    fn package(&self) -> Package {
        let review = self.from.review(&self.thread).unwrap();
        self.from.run(Action::Export(Box::new(review))).unwrap()
    }
}

#[test]
fn a_move_brings_messages_commits_and_edits_and_leaves_the_original() {
    let pair = Pair::new();
    let before = pair.from.review(&pair.thread).unwrap();
    assert_eq!(before.manifest.commits, 1);
    let mut files: Vec<_> = before.manifest.files.iter().map(|f| &*f.path).collect();
    files.sort_unstable();
    assert_eq!(files, ["kept.txt", "new.txt"]);

    let package = pair.package();
    let done = pair.to.import(&package).unwrap();
    assert!(done.created);
    for (name, text) in [
        ("committed.txt", "not pushed\n"),
        ("kept.txt", "one\ntwo\n"),
        ("new.txt", "new\n"),
    ] {
        let moved = fs::read_to_string(done.checkout.join(name)).unwrap();
        assert_eq!(moved, text, "{name}");
    }
    // The project folder of the recipient is left alone.
    assert!(!pair.to.space.root.join("new.txt").exists());
    let handle = pair.to.engine.thread(&done.thread_id).unwrap();
    handle.read(|thread| {
        assert!(!thread.at_work());
        assert!(thread.agent().is_none());
        assert_eq!(thread.record().turn_count(), 2);
        assert_eq!(thread.record().permissions, Permissions::Manual);
        let folder = thread.working_directory().canonicalize().unwrap();
        assert_eq!(folder, done.checkout.canonicalize().unwrap());
    });
    assert!(pair.from.review(&pair.thread).unwrap() == before);
    pair.from.engine.shutdown();
    pair.to.engine.shutdown();
}

#[test]
fn the_same_file_arrives_once_even_after_a_restart() {
    let pair = Pair::new();
    let package = pair.package();
    let first = pair.to.import(&package).unwrap();
    let again = pair.to.import(&package).unwrap();
    assert!(!again.created);
    assert_eq!(again.thread_id, first.thread_id);
    pair.to.engine.shutdown();

    let to = Computer::open(&pair.to.data, &pair.to.space.root);
    let again = to.import(&package).unwrap();
    assert!(!again.created);
    assert_eq!(again.thread_id, first.thread_id);
    assert_eq!(to.engine.slots().len(), 1);
    to.engine.shutdown();
    pair.from.engine.shutdown();
}

#[test]
fn an_interrupted_import_goes_on_with_its_own_checkout() {
    let pair = Pair::new();
    let package = pair.package();
    let approved = pair.to.inspect(&package).unwrap();
    let folder = checkouts(&pair.to.data.canonicalize().unwrap()).unwrap();
    let interrupted = pair.to.engine.import_move(
        &pair.to.space,
        package.copy.clone(),
        &package.title,
        &package.origin(&pair.to.space.id()).unwrap(),
        |id| {
            move_checkout::import(
                &pair.to.space.root,
                &folder.join(id),
                &approved.destination,
                &package.payload,
            )?;
            Err("interrupted".into())
        },
    );
    assert_eq!(interrupted, Err(Rejection::Failed("interrupted".into())));
    assert!(pair.to.engine.slots().is_empty());
    assert!(pair.to.import(&package).unwrap().created);
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
    pair.from.engine.shutdown();
    pair.to.engine.shutdown();
}

#[test]
fn anything_that_changes_after_the_review_stops_the_export() {
    let pair = Pair::new();
    let handle = pair.from.engine.thread(&pair.thread).unwrap();
    let export = |review: Review| {
        pair.from
            .run::<Package>(Action::Export(Box::new(review)))
            .err()
    };

    let review = pair.from.review(&pair.thread).unwrap();
    fs::write(pair.from.space.root.join("new.txt"), "changed\n").unwrap();
    assert!(export(review).is_some());

    let mut review = pair.from.review(&pair.thread).unwrap();
    review.title = "Another title".into();
    assert_eq!(export(review).as_deref(), Some(CHANGED));

    let review = pair.from.review(&pair.thread).unwrap();
    let history = |enabled| {
        handle
            .desk(Change::SetHistory { index: 1, enabled })
            .unwrap();
    };
    history(false);
    assert!(export(review).is_some());
    assert!(pair.from.review(&pair.thread).is_err());
    history(true);
    assert!(pair.from.review(&pair.thread).is_ok());
    pair.from.engine.shutdown();
    pair.to.engine.shutdown();
}

#[test]
fn a_conversation_at_work_in_the_same_folder_stops_the_review() {
    let pair = Pair::new();
    let provider = pair.from.data.join("provider");
    let gate = pair.from.data.join("gate");
    let wait = common::hold(gate.to_str().unwrap());
    globe_testing::script(&provider, &format!("#!/bin/sh\n{wait}\n"));
    pair.from.engine.use_program(provider);
    let started = Command::Start {
        project: ProjectRef::Id(pair.from.space.id()),
        workspace: LaunchWorkspace::Local,
        interaction: InteractionMode::Default,
        model: Model::default(),
        title: None,
        prompt: "Work on it".into(),
        share_history: false,
        wait: false,
    };
    let engine = pair.from.engine.clone();
    // The fake agent never answers, so this returns only when it goes away.
    let waiting = std::thread::spawn(move || started.execute(&engine, "other"));
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let busy = || {
        pair.from
            .engine
            .slots()
            .into_iter()
            .any(|slot| pair.from.engine.handle(slot).read(Thread::at_work))
    };
    while !busy() {
        assert!(
            std::time::Instant::now() < until,
            "the other agent never began"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let refused = pair.from.review(&pair.thread).err().unwrap();
    assert!(refused.contains("Another conversation"), "{refused}");
    fs::write(&gate, "").unwrap();
    pair.from.engine.shutdown();
    let _ = waiting.join().unwrap();
    pair.to.engine.shutdown();
}

#[test]
fn an_import_takes_only_the_reviewed_file_from_another_project() {
    let pair = Pair::new();
    let package = pair.package();
    let own = pair.from.inspect(&package).err().unwrap();
    assert!(own.contains("came from this project"), "{own}");

    let altered = |change: &dyn Fn(&mut Package)| {
        let mut other = package.clone();
        change(&mut other);
        other
    };
    for bad in [
        altered(&|p| p.format = 2),
        altered(&|p| p.source = "someone".into()),
        altered(&|p| p.thread = "../elsewhere".into()),
        altered(&|p| p.title = "Two\nlines".into()),
        altered(&|p| p.copy.turns[0].user = "password: hunter2".into()),
        altered(&|p| p.copy.turns.clear()),
    ] {
        assert_eq!(pair.to.inspect(&bad).err().as_deref(), Some(INVALID));
    }

    // The user agreed to one file, and another one took its place.
    let approved = pair.to.inspect(&package).unwrap();
    let swapped = altered(&|p| p.copy.turns[0].assistant = "Something else.".into());
    let refused = pair.to.run::<Imported>(Action::Import {
        approved: Box::new(approved),
        package: Box::new(swapped),
    });
    assert!(refused.err().unwrap().contains("changed after your review"));
    assert!(pair.to.empty());
    pair.from.engine.shutdown();
    pair.to.engine.shutdown();
}
