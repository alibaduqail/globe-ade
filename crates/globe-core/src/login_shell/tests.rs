use super::{LIMIT, Places, Variables, ask, parse};
use globe_testing::script;
use std::{
    env,
    ffi::OsString,
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::tempdir;

fn value(variables: &Variables, name: &str) -> String {
    let found = variables.iter().rfind(|(n, _)| n == name);
    found.expect(name).1.to_str().expect("UTF-8").to_owned()
}

fn places(path: &str, home: &Path) -> Places {
    let answer = vec![("PATH".into(), path.into())];
    Places::new(Some(answer), Some("/inherited".into()), home)
}

fn listed(path: &OsString) -> Vec<PathBuf> {
    env::split_paths(path).collect()
}

fn install(folder: &Path, name: &str) -> PathBuf {
    fs::create_dir_all(folder).expect("a folder for programs");
    let program = folder.join(name);
    script(&program, "#!/bin/sh\n");
    program
}

#[test]
fn private_agent_installations_are_a_fallback_and_do_not_change_terminal_paths() {
    let home = tempdir().unwrap();
    let home = home.path().canonicalize().unwrap();
    let shell = home.join("my-shell");
    let root = home.join(".local/share/globe-ade/providers/claude");
    let release = root.join("2.1.4");
    let binary = install(&release.join("bin"), "claude");
    globe_testing::make_private(&root);
    symlink("2.1.4", root.join("active")).unwrap();
    let mut lookup = places(shell.to_str().unwrap(), &home);
    lookup
        .folders
        .retain(|folder| folder.path.starts_with(&home));
    let managed = lookup.find("claude", &[]).expect("installed private CLI");
    assert_eq!(
        managed.canonicalize().unwrap(),
        binary.canonicalize().unwrap()
    );
    assert!(lookup.find("claude", std::slice::from_ref(&root)).is_none());
    assert_eq!(lookup.find("claude", &[release]), None);
    assert!(!listed(&lookup.agent_path(&[])).contains(&root.join("active/bin")));
    let own = install(&shell, "claude");
    assert_eq!(lookup.find("claude", &[]), Some(own));
}

#[test]
fn a_shell_answers_with_what_its_start_files_set_up() {
    for (shell, file) in [
        ("/bin/zsh", ".zshrc"),
        ("/bin/bash", ".bashrc"),
        ("/bin/bash", ".bash_profile"),
        ("/bin/tcsh", ".tcshrc"),
        ("/usr/bin/fish", ".config/fish/config.fish"),
        ("/opt/homebrew/bin/fish", ".config/fish/config.fish"),
    ] {
        if !Path::new(shell).exists() {
            continue;
        }
        let home = tempdir().expect("a home folder");
        let file = home.path().join(file);
        fs::create_dir_all(file.parent().expect("its folder")).expect("a settings folder");
        let source = if shell.ends_with("tcsh") {
            "echo Welcome\nsetenv PATH \"/from/start:$PATH\"\nsetenv NOTE 'two\\\nlines'\n"
        } else {
            "echo Welcome\nexport PATH=\"/from/start:$PATH\"\nexport NOTE='two\nlines'\n"
        };
        fs::write(&file, source).expect("a start file");
        let answer = ask(Path::new(shell), home.path(), LIMIT)
            .unwrap_or_else(|| panic!("{shell} reads {}", file.display()));
        let path = value(&answer, "PATH");
        assert!(path.starts_with("/from/start:"), "{shell}: {path}");
        assert!(path.contains("/usr/bin"), "{shell}: {path}");
        assert_eq!(value(&answer, "NOTE"), "two\nlines", "{shell}");
    }
}

#[test]
fn a_shell_without_start_files_answers_and_a_broken_one_does_not() {
    let home = tempdir().expect("a home folder");
    assert!(ask(Path::new("/bin/sh"), home.path(), LIMIT).is_some());
    for source in [
        "#!/bin/sh\nexit 1\n",
        // A shell that repeats its command must not pass for an answer.
        "#!/bin/sh\necho \"$@\"\n",
        "#!/bin/sh\nprintf '> '; read answer; echo \"$answer\"\n",
    ] {
        let shell = home.path().join("shell");
        script(&shell, source);
        assert!(ask(&shell, home.path(), LIMIT).is_none(), "{source}");
    }
    let shell = home.path().join("shell");
    script(&shell, "#!/bin/sh\nexec /bin/sleep 600\n");
    assert!(ask(&shell, home.path(), Duration::from_millis(200)).is_none());
    assert!(ask(&home.path().join("missing"), home.path(), LIMIT).is_none());
}

#[test]
fn an_answer_is_read_from_between_the_marks() {
    let printed = b"PATH=/noise\0globe-environment-start\0PATH=/a:/b\0EMPTY=\0broken\0globe-environment-endBye";
    let answer = parse(printed).expect("an answer");
    assert_eq!(value(&answer, "PATH"), "/a:/b");
    assert_eq!(value(&answer, "EMPTY"), "");
    assert_eq!(answer.len(), 2);
    for printed in [
        &b""[..],
        b"globe-environment-start\0PATH=/a\0",
        b"globe-environment-start\0HOME=/a\0globe-environment-end",
        b"globe-environment-start\0PATH=\0globe-environment-end",
        b"globe-environment-end globe-environment-start\0PATH=/a\0",
    ] {
        assert!(parse(printed).is_none());
    }
}

#[test]
fn the_users_order_is_kept_and_relative_folders_are_dropped() {
    let home = Path::new("/home/someone");
    let path =
        "/home/someone/.nvm/bin:./node_modules/.bin::/usr/bin:/opt/homebrew/bin:bin:/usr/bin";
    let found = listed(&places(path, home).agent_path(&[]));
    assert_eq!(
        found,
        [
            "/home/someone/.nvm/bin",
            "/usr/bin",
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "/bin",
            "/usr/sbin",
            "/sbin",
            "/home/someone/.local/bin",
        ]
        .map(PathBuf::from)
    );
    // Without an answer, Homebrew's folders come before what Globe was given.
    let unknown = Places::new(None, Some("/given:.:/usr/bin".into()), home);
    assert_eq!(
        listed(&unknown.agent_path(&[]))[..4],
        ["/opt/homebrew/bin", "/usr/local/bin", "/given", "/usr/bin"].map(PathBuf::from)
    );
    assert!(unknown.variables.is_none());

    let controller = Places::controller(Some("/given:.:/usr/bin".into()), home);
    assert_eq!(
        listed(&controller.agent_path(&[]))[..4],
        ["/given", "/usr/bin", "/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from)
    );
    assert!(controller.variables.is_none());
}

#[test]
fn a_project_never_supplies_a_program() {
    let dir = tempdir().expect("scratch folder");
    let home = dir.path().canonicalize().expect("a home folder");
    let project = home.join("project");
    let theirs = project.join("bin");
    install(&theirs, "my-claude");
    let link = home.join("link");
    symlink(&theirs, &link).expect("a link into the project");
    let mine = home.join(".nvm/bin");
    let path = env::join_paths([&theirs, &link, &mine]).expect("a PATH");
    let places = places(path.to_str().expect("UTF-8"), &home);

    let projects = [project];
    assert_eq!(places.find("my-claude", &projects), None);
    fs::create_dir_all(&mine).unwrap();
    let alias = mine.join("my-claude");
    symlink(theirs.join("my-claude"), &alias).unwrap();
    assert_eq!(places.find("my-claude", &projects), None);
    fs::remove_file(alias).unwrap();
    let program = install(&mine, "my-claude");
    assert_eq!(places.find("my-claude", &projects), Some(program));
    // The agent still finds the tools there, after everything else.
    let found = listed(&places.agent_path(&projects));
    assert_eq!(found[0], mine);
    assert_eq!(found[found.len() - 2..], [theirs, link]);
}

#[test]
fn only_a_file_that_can_run_is_a_program() {
    let dir = tempdir().expect("scratch folder");
    let folders = ["folder", "text", "real"].map(|name| dir.path().join(name));
    fs::create_dir_all(folders[0].join("my-codex")).expect("a folder by that name");
    fs::create_dir_all(&folders[1]).expect("a folder");
    fs::write(folders[1].join("my-codex"), "").expect("a text file");
    let program = install(&folders[2], "my-codex");
    let path = env::join_paths(&folders).expect("a PATH");
    let places = places(path.to_str().expect("UTF-8"), dir.path());
    assert_eq!(places.find("my-codex", &[]), Some(program));
}
