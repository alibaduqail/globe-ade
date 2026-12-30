//! Real local shells, always in a disposable project. The Rust client talks to
//! the same authenticated WebSocket the desktop opens.
use super::{Client, Fixture, WAIT, token};
use globe_core::process::birth;
use globe_engine::thread::Action;
use std::{
    fs,
    path::Path,
    thread,
    time::{Duration, Instant},
};
use t3_client::{
    Command, Event, Workspace,
    terminal::{Change, Command as Terminal, Target},
};
use t3_host::{Access, Listener};

fn serve(fixture: &Fixture) -> Listener {
    fixture.grant(Access {
        terminal: true,
        ..Access::default()
    })
}

fn open(listener: &Listener, id: &str) -> (Client, Target) {
    let client = Client::new(listener, &token());
    let Event::Config(config) = client.next() else {
        panic!("missing config")
    };
    assert!(config.can_use_terminal);
    assert!(!config.can_operate && !config.can_read_files);
    let Event::Shell(shell) = client.next() else {
        panic!("missing project")
    };
    let checkout = shell.checkout(id).unwrap();
    client.send(Command::Open(id.to_owned()));
    client.wait_for("selected thread", |event| {
        matches!(event, Event::Thread(view) if view.id == id).then_some(())
    });
    (client, Target::new(checkout))
}

fn attach(client: &Client, target: &Target, resume: bool) -> Change {
    client.send(Command::Terminal(Terminal::Attach {
        target: target.clone(),
        resume,
        cols: 88,
        rows: 26,
    }));
    client.wait_for("terminal snapshot", |event| {
        if let Event::Terminal(update) = event
            && &update.target == target
        {
            return Some(update.event);
        }
        None
    })
}

fn start(client: &Client, target: &Target) -> u32 {
    match attach(client, target, false) {
        Change::Snapshot {
            pid: Some(pid),
            status,
            ..
        } if status == "running" => pid,
        Change::Failed(err) => panic!("terminal start failed: {err}"),
        _ => panic!("missing running PTY"),
    }
}

fn write(client: &Client, target: &Target, pid: u32, text: &str) {
    client.send(Command::Terminal(Terminal::Write {
        target: target.clone(),
        pid,
        data: format!("{text}\n"),
    }));
}

fn output(client: &Client, target: &Target, marker: &str) -> String {
    let mut bytes = String::new();
    client.wait_for("terminal output", |event| {
        if let Event::Terminal(update) = event
            && &update.target == target
        {
            match update.event {
                Change::Output(part) => bytes.push_str(&part),
                Change::Failed(err) => panic!("terminal failed: {err}"),
                Change::Exited(_) | Change::Closed => panic!("terminal stopped before output"),
                _ => {}
            }
        }
        assert!(bytes.len() < 128 * 1024);
        bytes.contains(marker).then_some(())
    });
    bytes
}

fn gone(pid: u32) {
    let deadline = Instant::now() + WAIT;
    while birth(pid).is_some() {
        assert!(Instant::now() < deadline, "PTY child was not reaped");
        thread::sleep(Duration::from_millis(30));
    }
}

#[test]
fn shell_resize_input_exit_and_reattach_survive_a_client_disconnect() {
    let f = Fixture::new();
    let id = f.seed(&f.shown, "Terminal");
    let listener = serve(&f);
    let (first, target) = open(&listener, &id);
    let pid = start(&first, &target);
    first.send(Command::Terminal(Terminal::Resize {
        target: target.clone(),
        cols: 108,
        rows: 37,
    }));
    // The marker is never sent literally, so TTY echo cannot pass this check.
    write(
        &first,
        &target,
        pid,
        r#"stty size; printf 'seen:%s:%s\n' "$$" "$PWD""#,
    );
    let marker = format!("seen:{pid}:{}", f.shown.root.display());
    let text = output(&first, &target, &marker);
    assert!(text.contains("37 108"), "missing dimensions: {text:?}");
    drop(first);

    let (second, _) = open(&listener, &id);
    let Change::Snapshot {
        pid: current,
        history,
        ..
    } = attach(&second, &target, true)
    else {
        panic!("missing reattached PTY")
    };
    assert_eq!(current, Some(pid));
    assert!(history.contains(&marker));
    write(&second, &target, pid, "exit 13");
    second.wait_for("terminal exit code", |event| match event {
        Event::Terminal(update) if update.target == target => match update.event {
            Change::Exited(exit) => {
                assert_eq!(exit.exit_code, Some(13));
                assert_eq!(exit.exit_signal, None);
                Some(())
            }
            Change::Failed(err) => panic!("terminal failed: {err}"),
            _ => None,
        },
        _ => None,
    });
    gone(pid);
    let Change::Snapshot {
        pid, status, exit, ..
    } = attach(&second, &target, true)
    else {
        panic!("exited terminal was lost")
    };
    assert_eq!(pid, None);
    assert_eq!(status, "exited");
    assert_eq!(exit.exit_code, Some(13));
    second.send(Command::Terminal(Terminal::Close(target.clone())));
    second.wait_for("removed terminal", |event| match event {
        Event::Terminal(update) if matches!(update.event, Change::Closed) => Some(()),
        _ => None,
    });
    assert!(matches!(attach(&second, &target, true), Change::Failed(_)));
}

#[test]
fn a_detached_shell_stops_when_the_controller_leaves() {
    let f = Fixture::new();
    let id = f.seed(&f.shown, "Temporary terminal");
    let mut listener = serve(&f);
    let (client, target) = open(&listener, &id);
    let pid = start(&client, &target);
    client.send(Command::Terminal(Terminal::Detach(target)));
    drop(client);
    assert!(birth(pid).is_some());
    listener.close();
    gone(pid);
    assert!(listener.is_closed());
}

#[test]
fn a_shell_in_a_linked_checkout_stops_on_settle() {
    let f = Fixture::new();
    f.repository();
    let agents = f.grant(Access {
        operate: true,
        changes: true,
        ..Access::default()
    });
    let owner = Client::new(&agents, &token());
    owner.start(true);
    let id = f.launch(&owner, Workspace::Worktree, "record-change");
    owner.send(Command::Open(id.clone()));
    owner.wait_for("completed worktree turn", |event| match event {
        Event::Thread(t) if t.id == id && t.reviewable_turns().contains(&1) => Some(()),
        _ => None,
    });
    let listener = serve(&f);
    let (client, target) = open(&listener, &id);
    assert!(target.checkout.worktree);
    let pid = start(&client, &target);
    write(
        &client,
        &target,
        pid,
        r#"printf 'worktree' > terminal-proof; printf 'file-%s\n' ready"#,
    );
    output(&client, &target, "file-ready");
    assert_eq!(
        fs::read(Path::new(&target.checkout.cwd).join("terminal-proof")).unwrap(),
        b"worktree"
    );
    assert!(!f.shown.root.join("terminal-proof").exists());
    f.engine
        .thread(&id)
        .unwrap()
        .desk(Action::ToggleSettled)
        .unwrap();
    gone(pid);
    assert!(!listener.is_closed());
}
