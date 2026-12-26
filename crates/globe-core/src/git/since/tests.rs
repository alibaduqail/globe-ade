use crate::git::{
    Area, Change, Stop, Target, command::text, create, diff, keep, project::tests::run, since,
};
use std::{ffi::OsStr, fs, path::Path};

fn thread(temp: &Path) -> Target {
    let temp = temp.canonicalize().expect("temp folder");
    let project = temp.join("project");
    fs::create_dir(&project).expect("folder");
    run(&project, &["init", "-q", "-b", "main"]);
    run(&project, &["config", "user.name", "Mira"]);
    run(&project, &["config", "user.email", "mira@example.invalid"]);
    for (name, text) in [("page", "one\ntwo\n"), ("old", "goes\n"), ("same", "x\n")] {
        fs::write(project.join(name), text).expect("write");
    }
    run(&project, &["add", "-A"]);
    run(&project, &["commit", "-qm", "First"]);
    let root = temp.join("copy");
    let tree = create(&project, &root, "task", None, &Stop::default()).expect("copy");
    Target {
        project,
        root,
        tree,
    }
}

fn shown(files: &[Change]) -> Vec<String> {
    let shown = files.iter().map(|file| {
        assert_eq!(file.area, Area::Since);
        let lines = file.lines.expect("text");
        let (path, kind) = (file.path.display(), file.kind);
        format!("{kind} {path} +{} -{}", lines.added, lines.removed)
    });
    shown.collect()
}

/// Whoever sent work back wants to see the answer, and not all of the work again.
#[test]
fn only_what_changed_since_then_is_there_wherever_it_is_now() {
    let temp = tempfile::tempdir().unwrap();
    let thread = thread(temp.path());
    let stores = temp.path().join("kept: \"stores\"");
    let write = |name: &str, text: &str| fs::write(thread.root.join(name), text).unwrap();
    let stop = Stop::default();
    // Before the message: one edit, one new file, and one that is staged.
    write("page", "one\ntwo\nthree\n");
    write("new", "first\n");
    write("same", "y\n");
    run(&thread.root, &["add", "same"]);
    let then = keep(&thread, &stores, "thread", true, &stop).unwrap();
    assert!(since(&thread, &then, &stores, &stop).unwrap().is_empty());

    // After it: more of the same files, one commit, and one file that isn't in Git yet.
    write("page", "one\ntwo\nthree\nfour\n");
    run(&thread.root, &["commit", "-qam", "Some of it"]);
    write("new", "first\nsecond\n");
    fs::remove_file(thread.root.join("old")).unwrap();
    write("later", "x\n");
    let status = || {
        let args = ["status", "--porcelain"].map(OsStr::new);
        text(&thread.root, &args).unwrap()
    };
    let before = status();
    assert!(before.contains("?? later"), "{before}");
    let files = since(&thread, &then, &stores, &stop).unwrap();
    assert_eq!(
        shown(&files),
        [
            "A later +1 -0",
            "M new +1 -0",
            "D old +0 -1",
            "M page +1 -0"
        ]
    );
    let page = files.iter().find(|file| file.path == Path::new("page"));
    let page = diff(&thread, page.unwrap()).unwrap().patch.unwrap();
    assert!(page.contains("\n three\n+four"), "{page}");
    assert!(!page.contains("+three"), "{page}");
    // It looks, and changes nothing. Nothing of it is left once nobody looks.
    assert_eq!(status(), before);
    assert_eq!(fs::read_dir(&stores).unwrap().count(), 2);
    drop(files);
    assert_eq!(fs::read_dir(&stores).unwrap().count(), 1);

    // What a Globe that crashed left goes with the next look.
    fs::create_dir(stores.join(".look-1-0")).unwrap();
    drop(since(&thread, &then, &stores, &stop).unwrap());
    assert_eq!(fs::read_dir(&stores).unwrap().count(), 1);

    // Everything was committed then, so there is no tree of its own.
    run(&thread.root, &["add", "-A"]);
    run(&thread.root, &["commit", "-qm", "All of it"]);
    let then = keep(&thread, &stores, "thread", true, &stop).unwrap();
    write("same", "z\n");
    let files = since(&thread, &then, &stores, &stop).unwrap();
    assert_eq!(shown(&files), ["M same +1 -1"]);
    drop(files);

    // Git ignores it from now on, and nobody deleted it.
    fs::write(thread.root.join(".gitignore"), "log\n").unwrap();
    write("log", "x\n");
    run(&thread.root, &["add", "-f", "log"]);
    let then = keep(&thread, &stores, "thread", true, &stop).unwrap();
    run(&thread.root, &["rm", "-q", "--cached", "log"]);
    let files = since(&thread, &then, &stores, &stop).unwrap();
    assert!(files.is_empty(), "{files:?}");
    drop(files);

    // The files of then are gone, and that is said.
    write("same", "a\n");
    let then = keep(&thread, &stores, "thread", true, &stop).unwrap();
    fs::remove_dir_all(stores.join("thread")).unwrap();
    let why = since(&thread, &then, &stores, &stop).unwrap_err();
    assert!(why.contains("no longer has"), "{why}");
}
