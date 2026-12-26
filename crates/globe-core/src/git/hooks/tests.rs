use crate::git::{
    Area, Stop, Target, Workspace, changes, commit, create,
    project::tests::{add, run, website},
    push, stage,
};
use std::{fs, os::unix::fs::symlink, path::Path};

/// Writes a hook that notes `word` once Git runs it.
fn hook(folder: &Path, word: &str, said: &Path) {
    fs::create_dir_all(folder).unwrap();
    let script = format!("#!/bin/sh\necho {word} >> '{}'\n", said.display());
    globe_testing::script(&folder.join("pre-commit"), &script);
}

fn named(target: &Target) -> Vec<String> {
    let runs = changes(target).unwrap().runs;
    let runs = runs.files.union(&runs.called);
    runs.map(|path| path.display().to_string()).collect()
}

/// They run on the user's computer once they are in the project, and nobody may have
/// read them.
#[test]
fn a_file_that_git_runs_by_itself_is_named_before_it_is_added() {
    let temp = tempfile::tempdir().unwrap();
    let (project, target) = website(temp.path());
    let hook = "#!/bin/sh\n";
    for file in [
        ".husky/pre-commit",
        ".husky/notes.md",
        "tools/hooks/pre-commit",
        "scripts/check.sh",
        "lefthook.yml",
        "settings.git",
    ] {
        let path = target.root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, hook).unwrap();
    }
    let runs = || named(&target);
    let none = Vec::<String>::new();
    // Git looks in its own folder, and nothing is there but samples.
    assert_eq!(runs(), none);
    // Husky points Git to a folder of its own, beside the scripts of the project.
    for (setting, path) in [
        (".husky", ".husky/pre-commit"),
        (".husky/_", ".husky/pre-commit"),
        ("tools/hooks/", "tools/hooks/pre-commit"),
        (
            project.join("tools/hooks").to_str().unwrap(),
            "tools/hooks/pre-commit",
        ),
    ] {
        run(&project, &["config", "core.hooksPath", setting]);
        assert_eq!(runs(), [path], "{setting}");
    }
    for setting in ["/dev/null", "../elsewhere"] {
        run(&project, &["config", "core.hooksPath", setting]);
        assert_eq!(runs(), none, "{setting}");
    }
    // A folder that is a link to another one of the project.
    fs::create_dir_all(project.join("tools/hooks")).unwrap();
    symlink("tools/hooks", project.join("hooks")).unwrap();
    run(&project, &["config", "core.hooksPath", "hooks"]);
    assert_eq!(runs(), ["tools/hooks/pre-commit"]);
    run(&project, &["config", "--unset", "core.hooksPath"]);

    // A hook in the usual place that leads into the project, and one of a program that
    // reads there what to run.
    fs::create_dir_all(project.join("scripts")).unwrap();
    fs::write(project.join("scripts/check.sh"), hook).unwrap();
    let hooks = project.join(".git/hooks");
    fs::create_dir_all(&hooks).unwrap();
    symlink("../../scripts/check.sh", hooks.join("pre-commit")).unwrap();
    assert_eq!(runs(), ["lefthook.yml", "scripts/check.sh"]);
    fs::remove_file(hooks.join("pre-commit")).unwrap();
    // Settings of Git that are a file of the project can name any hook.
    fs::write(project.join("settings.git"), "[alias]\n\tx = status\n").unwrap();
    run(&project, &["config", "include.path", "../settings.git"]);
    assert_eq!(runs(), ["settings.git"]);
}

/// The agent can have written the ones in its copy, also where Git doesn't list them.
#[test]
fn a_commit_in_a_copy_runs_the_hooks_of_the_project() {
    let temp = tempfile::tempdir().unwrap();
    let (project, target) = website(temp.path());
    let said = temp.path().join("said");
    run(&project, &["config", "core.hooksPath", ".hooks"]);
    for (root, word) in [(&project, "theirs"), (&target.root, "agent")] {
        hook(&root.join(".hooks"), word, &said);
        fs::write(root.join(".hooks/.gitignore"), "*\n").unwrap();
    }
    fs::write(target.root.join("index.html"), "new").unwrap();
    add(&target, "New").unwrap();
    assert_eq!(fs::read_to_string(&said).unwrap(), "theirs\n");
}

/// What a thread can change, so that Git goes another way to its hooks.
#[test]
fn a_link_a_folder_or_a_file_that_leads_to_hooks_counts_too() {
    type Do = fn(&Path);
    let write = |root: &Path, file: &str, text: &str| {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    /// Its name, a setting of Git, what is in the project, what the agent does, and what
    /// has to be named.
    type Case = (
        &'static str,
        [&'static str; 2],
        Do,
        Do,
        &'static [&'static str],
    );
    let cases: [Case; 8] = [
        (
            "a link to the hooks that leads elsewhere now",
            ["core.hooksPath", ".husky"],
            |project| {
                fs::create_dir(project.join("mine")).unwrap();
                fs::write(project.join("mine/pre-commit"), "").unwrap();
                symlink("mine", project.join(".husky")).unwrap();
            },
            |copy| {
                fs::remove_file(copy.join(".husky")).unwrap();
                symlink("other", copy.join(".husky")).unwrap();
            },
            &[".husky"],
        ),
        (
            "a folder above the hooks that is a link now",
            ["core.hooksPath", "tools/husky"],
            |project| {
                fs::create_dir_all(project.join("tools/husky")).unwrap();
                fs::write(project.join("tools/husky/pre-commit"), "").unwrap();
            },
            |copy| {
                fs::remove_dir_all(copy.join("tools")).unwrap();
                symlink("other", copy.join("tools")).unwrap();
            },
            &["tools"],
        ),
        (
            "the disk may take one name for the other",
            ["core.hooksPath", ".husky"],
            |_| {},
            |copy| {
                fs::create_dir(copy.join(".Husky")).unwrap();
                fs::write(copy.join(".Husky/pre-commit"), "").unwrap();
            },
            &[".Husky/pre-commit"],
        ),
        (
            "a way with a detour",
            ["core.hooksPath", "x/../.hooks"],
            |_| {},
            |copy| {
                fs::create_dir(copy.join(".hooks")).unwrap();
                fs::write(copy.join(".hooks/pre-commit"), "").unwrap();
            },
            &[".hooks/pre-commit"],
        ),
        (
            "the project itself",
            ["core.hooksPath", "."],
            |_| {},
            |copy| {
                fs::write(copy.join("pre-commit"), "").unwrap();
                fs::write(copy.join("other"), "").unwrap();
            },
            &["pre-commit"],
        ),
        (
            "settings that aren't there yet",
            ["include.path", "../.gitconfig"],
            |_| {},
            |copy| fs::write(copy.join(".gitconfig"), "[core]\n").unwrap(),
            &[".gitconfig"],
        ),
        (
            "settings without any setting yet",
            ["include.path", "../team.inc"],
            |project| fs::write(project.join("team.inc"), "# none\n").unwrap(),
            |copy| fs::write(copy.join("team.inc"), "[core]\n").unwrap(),
            &["team.inc"],
        ),
        (
            "a hook that leads to a file that isn't there yet",
            ["x.y", "z"],
            |project| {
                let hooks = project.join(".git/hooks");
                fs::create_dir_all(&hooks).unwrap();
                symlink("../../check.sh", hooks.join("pre-commit")).unwrap();
            },
            |copy| {
                fs::write(copy.join("check.sh"), "").unwrap();
                fs::write(copy.join("lefthook.toml"), "").unwrap();
                fs::create_dir(copy.join(".config")).unwrap();
                fs::write(copy.join(".config/lefthook.yml"), "").unwrap();
            },
            &[".config/lefthook.yml", "check.sh", "lefthook.toml"],
        ),
    ];
    for (case, setting, before, agent, runs) in cases {
        let temp = tempfile::tempdir().unwrap();
        let (project, old) = website(temp.path());
        before(&project);
        write(&project, "page.html", "");
        run(&project, &["add", "."]);
        run(&project, &["commit", "-qm", "Before"]);
        run(&project, &["config", setting[0], setting[1]]);
        let root = old.root.with_file_name("second");
        let tree = create(&project, &root, "globe/y", None, &Stop::default()).unwrap();
        let target = Target {
            project,
            root,
            tree,
        };
        assert_eq!(named(&target), Vec::<String>::new(), "{case}");
        agent(&target.root);
        assert_eq!(named(&target), runs, "{case}");
    }
}

/// Git's folder isn't always `.git` in the project.
#[test]
fn a_copy_takes_the_hooks_of_a_project_whose_repository_is_elsewhere() {
    let temp = tempfile::tempdir().unwrap();
    let (project, old) = website(temp.path());
    let elsewhere = temp.path().join("repository");
    run(
        &project,
        &[
            "init",
            "-q",
            "--separate-git-dir",
            elsewhere.to_str().unwrap(),
        ],
    );
    run(&project, &["config", "core.hooksPath", ".hooks"]);
    let root = old.root.with_file_name("second");
    let tree = create(&project, &root, "globe/y", None, &Stop::default()).unwrap();
    let target = Target {
        project,
        root,
        tree,
    };
    let said = temp.path().join("said");
    hook(&target.project.join(".hooks"), "theirs", &said);
    hook(&target.root.join(".hooks"), "agent", &said);
    let place = Workspace::Worktree(target);
    let page = &changes(&place).unwrap().files;
    stage(&place, page).unwrap();
    commit(&place, "Page", &changes(&place).unwrap(), &Stop::default()).unwrap();
    assert_eq!(fs::read_to_string(&said).unwrap(), "theirs\n");
}

/// The hook is the project's own, and what it starts is the agent's.
#[test]
fn a_file_that_a_hook_names_is_named_too() {
    let temp = tempfile::tempdir().unwrap();
    let (project, target) = website(temp.path());
    for file in [
        "scripts/check.sh",
        "scripts/other.sh",
        "test",
        "web/package.json",
        "Makefile",
        "tools/lint",
        "index.js",
    ] {
        let path = target.root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "").unwrap();
    }
    let runs = || {
        let runs = changes(&target).unwrap().runs;
        let called = runs.called.iter().map(|path| path.display().to_string());
        (runs.hooks, called.collect::<Vec<_>>())
    };
    let hooks = project.join(".git/hooks");
    fs::create_dir_all(&hooks).unwrap();
    let cases: [(&str, &[&str]); 11] = [
        ("cargo test", &[]),
        ("# ./scripts/check.sh", &[]),
        ("sh ./scripts/check.sh --all", &["scripts/check.sh"]),
        (
            "exec \"$(git rev-parse --show-toplevel)/scripts/check.sh\"",
            &["scripts/check.sh"],
        ),
        ("npm test", &["web/package.json"]),
        ("./test && tools/lint", &["test", "tools/lint"]),
        ("(make lint)", &["Makefile"]),
        // Another file of that name, and one that isn't in the project.
        ("node src/index.js || /usr/bin/test", &[]),
        ("X=$HOME/bin ${ROOT}/tools/lint", &["tools/lint"]),
        ("$(dirname \"$0\")/../../tools/lint", &["tools/lint"]),
        ("/usr/local/bin/npm ci", &["web/package.json"]),
    ];
    let own = hooks.join("pre-commit");
    for (line, called) in cases {
        let _ = fs::remove_file(&own);
        globe_testing::script(&own, &format!("#!/bin/sh\n{line}\n"));
        let (names, found) = runs();
        assert!(names.iter().eq(["pre-commit"]), "{names:?}");
        assert_eq!(found, called, "{line}");
    }
    // Git passes over one that isn't a program.
    fs::remove_file(&own).unwrap();
    fs::write(&own, "npm test\n").unwrap();
    assert_eq!(runs(), Default::default());
    // Husky's are ordinary files, and Git starts them through its own.
    fs::create_dir_all(project.join(".husky/_")).unwrap();
    globe_testing::script(&project.join(".husky/_/commit-msg"), "#!/bin/sh\n");
    globe_testing::script(&project.join(".husky/_/pre-commit"), "#!/bin/sh\n");
    fs::write(project.join(".husky/pre-commit"), "npm test\n").unwrap();
    run(&project, &["config", "core.hooksPath", ".husky/_"]);
    let (names, called) = runs();
    assert!(names.iter().eq(["pre-commit"]), "{names:?}");
    assert_eq!(called, ["web/package.json"]);
}

/// Another thread can write there while the user reads.
#[test]
fn a_commit_refuses_a_hook_that_nobody_was_shown() {
    let temp = tempfile::tempdir().unwrap();
    let (project, target) = website(temp.path());
    let said = temp.path().join("said");
    run(&project, &["config", "core.hooksPath", ".hooks"]);
    let place = Workspace::Project(project.clone());
    fs::write(project.join("index.html"), "new").unwrap();
    stage(&place, &changes(&place).unwrap().files).unwrap();
    let shown = changes(&place).unwrap();
    hook(&project.join(".hooks"), "agent", &said);
    let why = commit(&place, "Page", &shown, &Stop::default()).unwrap_err();
    assert!(why.contains("runs by itself"), "{why}");
    assert!(!said.exists());
    // Once it was shown, the user has decided.
    commit(&place, "Page", &changes(&place).unwrap(), &Stop::default()).unwrap();
    assert!(said.exists());

    // In a copy, only what a tool reads there counts.
    let copy = Workspace::Worktree(target.clone());
    fs::write(target.root.join("index.html"), "newer").unwrap();
    stage(&copy, &changes(&copy).unwrap().files).unwrap();
    let shown = changes(&copy).unwrap();
    hook(&target.root.join(".hooks"), "copy", &said);
    fs::write(target.root.join("lefthook.yml"), "").unwrap();
    let why = commit(&copy, "Page", &shown, &Stop::default()).unwrap_err();
    assert!(why.contains("runs by itself"), "{why}");
    fs::remove_file(target.root.join("lefthook.yml")).unwrap();
    commit(&copy, "Page", &shown, &Stop::default()).unwrap();
    assert!(!fs::read_to_string(&said).unwrap().contains("copy"));

    // The hook starts a script, and there it takes the one of the copy.
    fs::write(target.root.join("index.html"), "newest").unwrap();
    let mut open = changes(&copy).unwrap().files;
    open.retain(|file| file.area == Area::Working);
    stage(&copy, &open).unwrap();
    fs::remove_file(project.join(".hooks/pre-commit")).unwrap();
    let hook = "#!/bin/sh\nsh scripts/check.sh\n";
    globe_testing::script(&project.join(".hooks/pre-commit"), hook);
    let shown = changes(&copy).unwrap();
    fs::create_dir_all(target.root.join("scripts")).unwrap();
    fs::write(target.root.join("scripts/check.sh"), "exit 0\n").unwrap();
    let why = commit(&copy, "Page", &shown, &Stop::default()).unwrap_err();
    assert!(why.contains("runs by itself"), "{why}");
    commit(&copy, "Page", &changes(&copy).unwrap(), &Stop::default()).unwrap();
}

/// Git starts another hook with a push, and in the copy.
#[test]
fn a_push_refuses_a_script_that_nobody_was_shown() {
    let temp = tempfile::tempdir().unwrap();
    let (project, target) = website(temp.path());
    let origin = temp.path().join("origin");
    run(
        &project,
        &["init", "-q", "--bare", origin.to_str().unwrap()],
    );
    run(
        &project,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    let hooks = project.join(".git/hooks");
    fs::create_dir_all(&hooks).unwrap();
    globe_testing::script(&hooks.join("pre-push"), "#!/bin/sh\nsh scripts/check.sh\n");
    let shown = changes(&target).unwrap();
    let said = temp.path().join("said");
    let script = format!("echo ran > '{}'\n", said.display());
    fs::create_dir_all(target.root.join("scripts")).unwrap();
    fs::write(target.root.join("scripts/check.sh"), script).unwrap();
    let why = push(&target, &shown, &Stop::default()).unwrap_err();
    assert!(why.contains("changed after it was shown"), "{why}");
    assert!(!said.exists());
    push(&target, &changes(&target).unwrap(), &Stop::default()).unwrap();
    assert!(said.exists());
}
