//! Globe as the Dock or a launcher starts it: with a short PATH, and tools that
//! only the user's shell knows. The answer belongs to the whole process, so each
//! case runs in its own.

#![allow(clippy::disallowed_methods)]

use globe_core::{
    git::{Stop, Target, Workspace, bring_home, changes, commit, create, init},
    login_shell,
    runtime::{Settings, Update, start_claude},
    session::{Event, Session},
};
use globe_testing::script;
use std::{
    env, fs,
    path::Path,
    process::{Command, Stdio},
};

const CHILD: &str = "GLOBE_LOGIN_SHELL_TEST";

/// Runs the test of that name again, as started from the Dock.
fn from_the_dock(name: &str, home: &Path, start_file: &str) {
    // Stands in for the user's shell, so that no real start file is read.
    let shell = home.join("shell");
    script(
        &shell,
        &format!("#!/bin/sh\n{start_file}\nfor last; do :; done\neval \"$last\"\n"),
    );
    let child = Command::new(env::current_exe().expect("this test"))
        .args([name, "--exact", "--nocapture"])
        .env(CHILD, "1")
        .env("GLOBE_SESSION", "parent-session")
        .env("GLOBE_MCP_ROUTE", "parent-route")
        .env("ORBIT_SESSION", "other-parent-session")
        .env("HOME", home)
        .env("SHELL", &shell)
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start this test again");
    let output = child.wait_with_output().expect("wait for it");
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("/usr/bin/git")
        .args(args)
        .current_dir(dir)
        .stdout(Stdio::null())
        .status();
    assert!(status.expect("run Git").success(), "{args:?}");
}

#[test]
fn an_agent_and_a_git_hook_find_the_tools_of_the_users_shell() {
    if env::var_os(CHILD).is_none() {
        let dir = tempfile::tempdir().expect("a home folder");
        let home = dir.path().canonicalize().expect("its real path");
        for folder in ["tools", "source/bin"] {
            fs::create_dir_all(home.join(folder)).expect("a folder");
        }
        script(
            &home.join("tools/my-claude"),
            r#"#!/bin/sh
[ -z "${GLOBE_SESSION-}${GLOBE_MCP_ROUTE-}${ORBIT_SESSION-}" ] || exit 8
my-tool agent
"#,
        );
        script(&home.join("source/bin/my-claude"), "#!/bin/sh\nexit 9\n");
        script(
            &home.join("tools/my-tool"),
            "#!/bin/sh\necho \"$ANSWER\" > \"$HOME/$1\"\n",
        );
        return from_the_dock(
            "an_agent_and_a_git_hook_find_the_tools_of_the_users_shell",
            &home,
            "echo Welcome\nexport ANSWER=42 PATH=\"$HOME/source/bin:$HOME/tools:$PATH\"",
        );
    }
    let home = env::home_dir().expect("a home folder");
    let project = home.join("source");
    assert!(!login_shell::asking());
    assert_eq!(login_shell::find("my-claude"), None);
    login_shell::set_projects(vec![project.clone()]);
    login_shell::learn();
    login_shell::wait();

    let program = login_shell::find("my-claude").expect("the CLI");
    assert_eq!(program, home.join("tools/my-claude"));
    let cwd = Workspace::Project(project.clone())
        .check()
        .expect("a folder");
    let settings = Settings::default();
    let started = Box::new(|_| Ok(()));
    let session = Session::new();
    let (_runtime, updates) = start_claude(program, cwd, &session, None, settings, started);
    while let Ok(update) = updates.recv_blocking() {
        if matches!(update, Update::Event(Event::ProcessExited { .. })) {
            break;
        }
    }
    assert!(home.join("agent").exists(), "the agent found the tool");
    let variables = login_shell::variables().expect("the shell answered");
    assert!(variables.contains(&("ANSWER".into(), "42".into())));

    git(&project, &["init", "-q", "-b", "main"]);
    for (key, value) in [("user.name", "Globe"), ("user.email", "t@example.invalid")] {
        git(&project, &["config", key, value]);
    }
    git(&project, &["add", "."]);
    git(&project, &["commit", "-q", "-m", "start"]);
    let root = home.join("thread");
    let tree = create(&project, &root, "globe/task", None, &Stop::default()).expect("a worktree");
    script(
        &project.join(".git/hooks/pre-commit"),
        "#!/bin/sh\nmy-tool hook\n",
    );
    fs::write(root.join("new"), "").expect("a change");
    git(&root, &["add", "new"]);
    let target = Target {
        project,
        root,
        tree,
    };
    let reviewed = changes(&target).expect("review");
    commit(&target, "Use a hook", &reviewed, &Stop::default()).expect("the hook found the tool");
    assert!(home.join("hook").exists());
}

#[test]
fn a_shell_that_fails_leaves_the_usual_folders() {
    const NAME: &str = "a_shell_that_fails_leaves_the_usual_folders";
    if env::var_os(CHILD).is_none() {
        let dir = tempfile::tempdir().expect("a home folder");
        let home = dir.path().canonicalize().expect("its real path");
        fs::create_dir_all(home.join(".local/bin")).expect("a folder");
        script(&home.join(".local/bin/my-claude"), "#!/bin/sh\n");
        return from_the_dock(NAME, &home, "exit 1");
    }
    login_shell::learn();
    login_shell::wait();
    assert!(!login_shell::asking());
    assert!(login_shell::variables().is_none());
    assert!(login_shell::find("my-claude").is_some());
    let path = login_shell::path();
    let folders: Vec<_> = env::split_paths(&path).collect();
    assert_eq!(folders[0], Path::new("/opt/homebrew/bin"));
    assert_eq!(folders[1], Path::new("/usr/local/bin"));
}

/// Git would take a name in the project's own settings over the one that the
/// user gives it later.
#[test]
fn a_new_project_does_not_write_down_a_name_that_globe_made_up() {
    const NAME: &str = "a_new_project_does_not_write_down_a_name_that_globe_made_up";
    if env::var_os(CHILD).is_none() {
        let dir = tempfile::tempdir().expect("a home folder");
        let home = dir.path().canonicalize().expect("its real path");
        return from_the_dock(NAME, &home, "");
    }
    let home = env::home_dir().expect("a home folder");
    let settings = home.join(".gitconfig");
    // Whatever this computer is called, Git guesses no address from that.
    fs::write(&settings, "[user]\n\tuseConfigOnly = true\n").expect("settings");
    let project = home.join("bakery");
    fs::create_dir(&project).expect("a folder");
    init(&project).expect("a project without a known author");
    let root = home.join("copy");
    let tree = create(&project, &root, "globe/x", None, &Stop::default()).expect("a copy");
    let target = Target {
        project: project.clone(),
        root,
        tree,
    };
    let add = |file: &str| {
        fs::write(target.root.join(file), file).expect("a change");
        let work = changes(&target).expect("work");
        bring_home(&target, &work, file, &Stop::default()).expect("no name is needed");
        let last = ["log", "-1", "--format=%an <%ae>"];
        let mut git = Command::new("/usr/bin/git");
        let output = git.args(last).current_dir(&project).output();
        let name = output.expect("run Git").stdout;
        String::from_utf8(name).expect("a name").trim().to_owned()
    };
    assert!(add("one").ends_with("@localhost>"));
    let known = "[user]\n\tname = Mira\n\temail = mira@example.invalid\n";
    fs::write(&settings, known).expect("settings");
    assert_eq!(add("two"), "Mira <mira@example.invalid>");
}
