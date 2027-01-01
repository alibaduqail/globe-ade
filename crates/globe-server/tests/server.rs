//! `globe-server` as a person uses it, on a machine with a stand-in for systemd
//! and stand-ins for both CLIs. `online.rs` has the tests with a relay.

#![allow(clippy::disallowed_methods, clippy::unwrap_used)]

mod machine;

use machine::{Machine, PROGRAM, Terminal, installer, pack, release, until};
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Stdio, time::Duration};

const NOBODY: &str = "http://127.0.0.1:9";
const QUIET: &str = "#!/bin/sh\n";

#[test]
fn board_tools_require_a_live_agent_session_in_the_server_host() {
    let mut machine = Machine::new("", QUIET);
    machine.run_by_hand();
    let data = machine.data();
    let thread = uuid::Uuid::new_v4().to_string();
    let args = ["mcp", "--thread", &thread, "--data", data.to_str().unwrap()];
    assert!(!machine.globe(&args).worked);

    // A syntactically valid session and a role hint can select the worker
    // schema. The server still needs a live thread to authorize each call.
    let key = uuid::Uuid::new_v4().to_string();
    let mut command = machine.command(PROGRAM);
    let mut bridge = Terminal::start(
        command
            .args(args)
            .env("GLOBE_SESSION", &key)
            .env("GLOBE_BOARD", "worker"),
    );
    bridge.types(r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#);
    bridge.types(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#);
    bridge
        .types(r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"board_read"}}"#);
    bridge.input = None;
    let output = bridge.ended();
    assert!(output.worked);
    assert!(!output.text.contains(&key));
    let replies = output
        .text
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(replies.len(), 3);
    assert_eq!(replies[0]["result"]["serverInfo"]["name"], "globe");
    let tools = replies[1]["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|tool| tool["name"] == "board_read"));
    assert!(!tools.iter().any(|tool| tool["name"] == "task_assign"));
    assert_eq!(replies[2]["result"]["isError"], true);
}

#[test]
fn up_sets_everything_up_once_and_down_ends_it() {
    let machine = Machine::new("", QUIET);
    let said = machine.globe(&["status"]);
    assert!(said.text.contains("Globe doesn't run"), "{}", said.text);

    let said = machine.globe(&["up"]);
    assert!(said.worked, "{}", said.text);
    assert!(said.text.contains("no Globe Connect yet"), "{}", said.text);
    assert!(
        said.text.contains("starts by itself when the machine does"),
        "{}",
        said.text
    );
    assert!(said.text.contains("Claude Code: signed in."));
    assert!(!said.text.contains("example.com"), "{}", said.text);
    assert!(said.text.contains("codex/install.sh"), "{}", said.text);
    let unit = "home/.config/systemd/user/globe-server.service";
    let written = machine.read(unit);
    for line in [
        "Restart=always",
        "KillMode=mixed",
        "OOMPolicy=continue",
        "Environment=\"GLOBE_RELAY=\"",
    ] {
        assert!(written.lines().any(|has| has == line), "{written}");
    }
    let (pid, before) = (machine.pid(), machine.read("systemctl.log"));
    assert_eq!(before.matches("daemon-reload").count(), 1);

    // Again: nothing is written or started, and what a person added stays.
    let more = format!("{written}# mine\n");
    fs::write(machine.folder.join(unit), &more).unwrap();
    assert!(machine.globe(&["up"]).worked);
    assert_eq!(machine.read(unit), more);
    assert_eq!(machine.pid(), pid);
    let log = machine.read("systemctl.log");
    assert_eq!(log.matches("daemon-reload").count(), 1);

    // What is missing comes back.
    fs::remove_file(machine.folder.join(unit)).unwrap();
    assert!(machine.globe(&["up"]).worked);
    assert_eq!(machine.read(unit), written);
    assert_eq!(machine.pid(), pid);

    let said = machine.globe(&["down"]);
    assert!(said.worked, "{}", said.text);
    assert!(globe_host::connect(&machine.data()).is_err());
    assert!(!machine.folder.join("enabled").exists());
    let log = fs::read_to_string(machine.data().join("host.log")).unwrap();
    assert!(
        log.contains("stop: a signal") && log.ends_with("stopped\n"),
        "{log}"
    );
    assert!(machine.globe(&["down"]).worked);
}

#[test]
fn up_with_another_relay_reaches_the_globe_that_runs() {
    let machine = Machine::new(NOBODY, QUIET);
    let mut up = machine.command(PROGRAM);
    up.env("GLOBE_RELAY", "").arg("up").stdin(Stdio::null());
    let said = up.output().unwrap();
    assert!(said.status.success(), "{said:?}");
    let old = machine.pid();

    let mut up = machine.start(PROGRAM, &["up"]);
    let said = up.shows("to sign in:\n  http://127.0.0.1:9/sign-in?c=");
    assert!(!said.contains("no Globe Connect yet"), "{said}");
    assert_ne!(machine.pid(), old);
}

#[cfg(any(target_os = "linux", target_vendor = "apple"))]
#[test]
fn up_recognizes_a_replacement_even_if_the_socket_never_looks_down() {
    use globe_engine::engine::{Engine, Left};
    use std::os::unix::net::UnixListener;

    let mut machine = Machine::new(NOBODY, QUIET);
    let unit = machine
        .project(".config/systemd/user")
        .join("globe-server.service");
    fs::write(unit, "old settings").unwrap();
    machine.mark("enabled");
    let data = machine.data();
    fs::create_dir_all(&data).unwrap();
    let old = UnixListener::bind(globe_host::socket_path(&data).unwrap()).unwrap();
    old.set_nonblocking(true).unwrap();
    let engine = Engine::new(None);
    let mut up = machine.start(PROGRAM, &["up"]);

    // Let the replacement start before the command sees the old host hang up.
    // It will never observe a refused connection, even on its first poll.
    let mut ending = None;
    until("the restart request", || {
        let Ok((stream, _)) = old.accept() else {
            return false;
        };
        stream.set_nonblocking(false).unwrap();
        let held = stream.try_clone().unwrap();
        if !matches!(engine.serve(stream, "old"), Ok(Left::End { now: true })) {
            return false;
        }
        ending = Some(held);
        true
    });
    drop(old);
    machine.run_by_hand();
    drop(ending);
    up.shows("to sign in:\n  http://127.0.0.1:9/sign-in?c=");
    engine.shutdown();
}

#[test]
fn spaces_are_added_and_removed_with_and_without_a_host() {
    let machine = Machine::new("", QUIET);
    let (first, second) = (machine.project("first"), machine.project("second"));
    fs::write(first.join("kept"), "").unwrap();
    // Without a host, and as a person writes a folder.
    assert!(machine.globe(&["add", "first"]).worked);
    let said = machine.globe(&["add", "../home/first/"]);
    assert!(
        said.worked && said.text.contains("already"),
        "{}",
        said.text
    );
    let said = machine.globe(&["add", "nowhere"]);
    assert!(!said.worked);
    assert!(
        said.text.contains("There is no folder nowhere"),
        "{}",
        said.text
    );
    assert!(!machine.globe(&["add", "first/kept"]).worked);

    assert!(machine.globe(&["up"]).worked);
    assert!(machine.globe(&["add", second.to_str().unwrap()]).worked);
    let said = machine.globe(&["status"]).text;
    for part in [
        "runs. No agent works.",
        first.to_str().unwrap(),
        second.to_str().unwrap(),
    ] {
        assert!(said.contains(part), "{said}");
    }

    let said = machine.globe(&["remove", "first"]);
    assert!(said.worked, "{}", said.text);
    assert!(first.join("kept").exists());
    assert!(!machine.globe(&["remove", "first"]).worked);
    // Also one whose folder is gone, which has to be written out.
    fs::remove_dir(&second).unwrap();
    let said = machine.globe(&["status"]).text;
    assert!(said.contains("(the folder is not there)"), "{said}");
    assert!(machine.globe(&["remove", second.to_str().unwrap()]).worked);
    let said = machine.globe(&["status"]).text;
    assert!(said.contains("No spaces yet"), "{said}");

    // A damaged list is said, and never written over.
    let list = machine.data().join("spaces.json");
    fs::write(&list, "half").unwrap();
    let said = machine.globe(&["add", "first"]);
    assert!(
        !said.worked && said.text.contains("can't be read"),
        "{}",
        said.text
    );
    assert_eq!(fs::read_to_string(&list).unwrap(), "half");
}

#[test]
fn a_machine_that_ends_programs_at_logout_gets_the_line_to_run() {
    let machine = Machine::new("", QUIET);
    machine.mark("no-linger");
    for command in ["up", "status"] {
        let said = machine.globe(&[command]);
        assert!(said.worked, "{}", said.text);
        let line = "sudo loginctl enable-linger \"$USER\"";
        assert!(said.text.contains(line), "{}", said.text);
    }
}

#[test]
fn without_systemd_it_runs_in_the_foreground() {
    let mut machine = Machine::new("", QUIET);
    machine.mark("no-systemd");
    machine.mark("signed-out");
    let said = machine.globe(&["up"]);
    assert!(!said.worked);
    // A test on Linux may run where there is a systemd.
    if Path::new("/run/systemd/system").is_dir() {
        assert!(said.text.contains("Log in as this user"), "{}", said.text);
        return;
    }
    assert!(said.text.contains("globe-server run"), "{}", said.text);
    machine.run_by_hand();
    let said = machine.globe(&["up"]);
    assert!(said.worked, "{}", said.text);
    assert!(said.text.contains("claude auth login"), "{}", said.text);
    let said = machine.globe(&["down"]);
    assert!(said.worked, "{}", said.text);
    assert!(globe_host::connect(&machine.data()).is_err());
}

#[test]
fn without_a_network_it_says_so_and_a_sign_in_that_nobody_does_ends() {
    let machine = Machine::new(NOBODY, QUIET);
    let mut up = machine.start(PROGRAM, &["up"]);
    let after = up.shows("to sign in:\n  http://127.0.0.1:9/sign-in?c=");
    assert!(after.contains("&name="), "{after}");
    up.shows("can’t reach Globe Connect");
    let said = up.ended();
    assert!(!said.worked);
    assert!(said.text.contains("ran out"), "{}", said.text);
    // Globe itself goes on.
    let said = machine.globe(&["status"]).text;
    assert!(said.contains("not on Globe Connect"), "{said}");
    let said = machine.globe(&["leave"]);
    assert!(said.worked, "{}", said.text);
}

#[test]
fn a_wrong_command_shows_the_right_ones() {
    let machine = Machine::new("", QUIET);
    for args in [&["start"][..], &["add"], &["up", "now"]] {
        let said = machine.globe(args);
        assert!(!said.worked && said.text.contains("globe-server up"));
    }
    let version = format!("{}\n", env!("CARGO_PKG_VERSION"));
    assert_eq!(machine.globe(&["--version"]).text, version);
}

/// A release for this kind of processor. `uname` is a stand-in too.
fn linux(machine: &Machine, processor: &str) {
    let uname = format!("#!/bin/sh\n[ \"$1\" = -s ] && echo Linux || echo {processor}\n");
    globe_testing::script(&machine.folder.join("bin/uname"), &uname);
}

const NEW: &str = "#!/bin/sh\necho 9.9.9\n";

#[test]
fn the_installer_installs_only_what_the_release_says() {
    let machine = Machine::new("", QUIET);
    let script = installer();
    let script = script.to_str().unwrap();
    let program = machine.folder.join("home/.local/bin/globe-server");
    let install = || machine.start("sh", &[script]).ended();

    linux(&machine, "riscv64");
    assert!(install().text.contains("riscv64"));
    linux(&machine, "aarch64");
    let said = install();
    assert!(!said.worked && said.text.contains("Couldn't download"));
    release(&machine, "globe-server-aarch64-linux.tar.gz", NEW);
    release(&machine, "globe-server-x86_64-linux.tar.gz", QUIET);
    let said = install();
    assert!(said.worked, "{}", said.text);
    let next = format!("Next: {} up", program.display());
    assert!(said.text.contains(&next), "{}", said.text);
    assert_eq!(fs::read_to_string(&program).unwrap(), NEW);
    assert_eq!(
        fs::metadata(&program).unwrap().permissions().mode() & 0o777,
        0o755
    );

    // A wrong sum, one that is no sum, and an archive that was cut off.
    let archive = machine
        .folder
        .join("releases/globe-server-aarch64-linux.tar.gz");
    let sum = archive.with_added_extension("sha256");
    let (whole, right) = (fs::read(&archive).unwrap(), fs::read(&sum).unwrap());
    let wrong = String::from_utf8(right.clone()).unwrap();
    let wrong = wrong.replace(char::is_numeric, "a");
    let half = &whole[..whole.len() / 2];
    for (archive_has, sum_has) in [
        (&whole[..], wrong.as_bytes()),
        (&whole, b""),
        (half, &right),
    ] {
        fs::write(&archive, archive_has).unwrap();
        fs::write(&sum, sum_has).unwrap();
        let said = install();
        assert!(!said.worked);
        assert!(said.text.contains("Nothing was installed"), "{}", said.text);
        assert_eq!(fs::read_to_string(&program).unwrap(), NEW);
    }
    // Nothing is left beside the program.
    let left = fs::read_dir(program.parent().unwrap()).unwrap().count();
    assert_eq!(left, 1);
}

#[test]
fn an_installer_that_was_cut_off_runs_nothing() {
    let machine = Machine::new("", QUIET);
    linux(&machine, "x86_64");
    release(&machine, "globe-server-x86_64-linux.tar.gz", NEW);
    let text = fs::read_to_string(installer()).unwrap();
    let last = text.trim_end().rfind('\n').unwrap();
    for end in (0..=last).step_by(97).chain([last]) {
        let mut sh = machine.command("sh");
        sh.args(["-c", &text[..end]]);
        let _ = sh.output();
    }
    assert!(!machine.folder.join("home/.local/bin").exists());
}

/// Globe on this machine, installed where an update can replace it.
fn installed(machine: &Machine) -> String {
    let folder = machine.project(".local/bin");
    let program = folder.join("globe-server");
    fs::copy(PROGRAM, &program).unwrap();
    program.to_str().unwrap().into()
}

#[test]
fn an_update_replaces_the_program_and_starts_it() {
    let machine = Machine::new("", QUIET);
    linux(&machine, "x86_64");
    let program = installed(&machine);
    let globe = |args: &[&str]| machine.start(&program, args).ended();
    assert!(globe(&["up"]).worked);
    let (pid, old) = (machine.pid(), fs::read(&program).unwrap());

    let archive = "globe-server-x86_64-linux.tar.gz";
    pack(&machine, archive, Path::new(&program).parent().unwrap());
    let said = globe(&["update"]);
    assert!(said.worked && said.text.contains("newest"), "{}", said.text);
    fs::remove_file(machine.folder.join("releases").join(archive)).unwrap();

    // No release, one with a wrong sum, and one that doesn't start.
    let sum = machine.folder.join(format!("releases/{archive}.sha256"));
    for step in 0..3 {
        match step {
            0 => {}
            1 => {
                release(&machine, archive, NEW);
                fs::write(&sum, "0".repeat(64)).unwrap();
            }
            _ => release(&machine, archive, "#!/bin/sh\nexit 1\n"),
        }
        let said = globe(&["update"]);
        assert!(!said.worked);
        assert!(said.text.contains("Nothing was changed"), "{}", said.text);
        assert_eq!(fs::read(&program).unwrap(), old);
        assert_eq!(machine.pid(), pid);
    }

    let newer = format!(
        "#!/bin/sh\n[ \"$1\" = --version ] && echo 9.9.9 && exit\nexec '{PROGRAM}' \"$@\"\n"
    );
    release(&machine, archive, &newer);
    let said = globe(&["update"]);
    assert!(said.worked, "{}", said.text);
    assert!(said.text.contains("Globe 9.9.9 is installed.\nIt runs."));
    assert_eq!(fs::read_to_string(&program).unwrap(), newer);
    assert_ne!(machine.pid(), pid);
    until("the models to be read", || {
        machine.read("claude.log").lines().count() >= 2
    });

    let left = fs::read_dir(machine.folder.join("home/.local/bin")).unwrap();
    assert_eq!(left.count(), 1, "something was left beside the program");
}

#[test]
fn up_resumes_an_install_whose_old_host_was_never_stopped() {
    resumes_an_interrupted_update("up");
}

#[test]
fn update_resumes_an_install_whose_old_host_was_never_stopped() {
    resumes_an_interrupted_update("update");
}

fn resumes_an_interrupted_update(verb: &str) {
    let machine = Machine::new("", QUIET);
    linux(&machine, "x86_64");
    let program = installed(&machine);
    let globe = |args: &[&str]| machine.start(&program, args).ended();
    assert!(globe(&["up"]).worked);
    let old = machine.pid();

    // Installing finished, but the process ended before telling the host.
    let replacement = machine.folder.join("replacement");
    fs::copy(PROGRAM, &replacement).unwrap();
    fs::File::open(&replacement)
        .unwrap()
        .set_modified(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(42))
        .unwrap();
    fs::rename(replacement, &program).unwrap();
    let archive = "globe-server-x86_64-linux.tar.gz";
    pack(&machine, archive, Path::new(&program).parent().unwrap());

    let said = globe(&[verb]);
    assert!(said.worked, "{verb}: {}", said.text);
    assert_ne!(machine.pid(), old, "{verb} left the old host running");
    assert!(globe(&["up"]).worked);
}
