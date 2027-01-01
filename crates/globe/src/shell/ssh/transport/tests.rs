use super::*;
use std::{fs, os::unix::fs::PermissionsExt, process::Command};

#[test]
fn ssh_accepts_one_destination_and_an_optional_nonzero_port() {
    for (host, port) in [
        ("-oProxyCommand=bad", ""),
        ("user@-v", ""),
        ("user@", ""),
        ("a@b@server", ""),
        ("server:2222", ""),
        ("ssh://user:password@host", ""),
        ("host\nother", ""),
        ("host;id", ""),
        ("bad$(id)@host", ""),
        ("host", "0"),
        ("host", "65536"),
        ("host", "22 -L9000"),
    ] {
        assert!(
            Destination::parse(host, port).is_err(),
            "accepted {host} {port}"
        );
    }
    assert!(Destination::parse("work-alias", "").unwrap().port.is_none());
    assert_eq!(
        Destination::parse("dev_user@lab.example", "2222")
            .unwrap()
            .port,
        Some(2222)
    );
    assert!(Destination::parse("dev@2001:db8::1", "22").is_ok());
}

fn stub(body: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("fake-ssh");
    globe_testing::script(
        &program,
        &format!("#!/bin/sh\nset -eu\ncd \"${{0%/*}}\"\n{body}\n"),
    );
    (dir, program)
}

fn request() -> Request {
    Request {
        project: "/srv/Team's files/$(exit 99)".into(),
        permissions: Default::default(),
    }
}

#[test]
fn project_lookup_is_read_only_and_never_opens_a_tunnel() {
    let (dir, program) = stub(
        r#"
printf '%s\n' "$@" >lookup
if read -r input; then exit 72; fi
printf '%s' '["/srv/docs","/srv/Team notes","/srv/docs"]'
"#,
    );
    let target = Destination::parse("dev@lab", "2222").unwrap();
    let paths = projects(&program, &target, &AtomicBool::new(false)).unwrap();
    assert_eq!(paths, ["/srv/Team notes", "/srv/docs"]);
    let flags = fs::read_to_string(dir.path().join("lookup")).unwrap();
    for flag in [
        "StrictHostKeyChecking=yes",
        "ControlMaster=no",
        "ClearAllForwardings=yes",
        "BatchMode=yes",
        "ForwardAgent=no",
        "PermitLocalCommand=no",
        "-S\nnone\n",
        "-p\n2222\n--\ndev@lab\nexec globe --ssh-projects\n",
    ] {
        assert!(flags.contains(flag), "missing {flag}");
    }
    assert!(!flags.contains("-L\n") && !flags.contains("--ssh-serve"));
}

#[test]
fn project_lookup_rejects_non_paths_and_never_displays_process_output() {
    let target = Destination::parse("lab", "").unwrap();
    for body in [
        r#"echo '["/srv/ok","private-relative"]'"#,
        r#"printf '%s' '["/private\u202efoo"]'"#,
        r#"echo 'private-connection-info' >&2; exit 1"#,
        r#"echo '{"token":"private-value"}'"#,
    ] {
        let (_dir, program) = stub(body);
        let problem = projects(&program, &target, &AtomicBool::new(false)).unwrap_err();
        assert!(!problem.contains("private"));
    }
    let (dir, program) = stub("touch contacted");
    assert!(projects(&program, &target, &AtomicBool::new(true)).is_err());
    assert!(!dir.path().join("contacted").exists());
}

#[test]
fn a_private_master_carries_the_project_as_data_and_releases_it_on_disconnect() {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let remote = listener.local_addr().unwrap().port();
    let (dir, program) = stub(
        &r#"
case " $* " in
    *" -O forward "*) printf '%s\n' "$@" >forward; exit 0 ;;
esac
printf '%s\n' "$@" >master
IFS= read -r request
printf '%s\n' "$request" >request
printf 'REMOTE %064d\n' 1
while IFS= read -r line; do :; done
printf 'released' >closed
"#
        .replace("REMOTE", &remote.to_string()),
    );
    let destination = Destination::parse("dev@lab", "2222").unwrap();
    let (_tunnel, events) = Tunnel::start(program, destination, request()).unwrap();
    let Event::Forwarded {
        forward: route,
        code,
        lease,
    } = events.recv_blocking().unwrap()
    else {
        panic!("missing local route");
    };
    assert!(code == format!("{:064}", 1));
    let local = route.local_port;
    assert_eq!(route.remote_port, remote);
    assert!(!route.revoked.load(Ordering::Acquire));
    assert_ne!(local, remote);
    assert_ne!(local, 0);
    let read = |name| fs::read_to_string(dir.path().join(name)).unwrap();
    let master = read("master");
    let forward = read("forward");
    for flag in [
        "BatchMode=yes",
        "StrictHostKeyChecking=yes",
        "ClearAllForwardings=yes",
        "ControlPersist=no",
        "ForwardAgent=no",
        "PermitLocalCommand=no",
    ] {
        assert!(master.contains(flag), "missing {flag}");
    }
    assert!(master.contains("-p\n2222\n--\ndev@lab\nexec globe --ssh-serve\n"));
    let control = |args: &str| {
        args.lines()
            .skip_while(|s| *s != "-S")
            .nth(1)
            .map(PathBuf::from)
            .unwrap()
    };
    let path = control(&master);
    assert_eq!(path, control(&forward));
    assert_eq!(
        fs::metadata(path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o077,
        0
    );
    assert!(forward.contains(&format!("-L\n127.0.0.1:{local}:127.0.0.1:{remote}\n")));
    for args in [&master, &forward] {
        assert!(!args.contains(&code) && !args.contains("/srv/"));
    }
    let sent: Request = serde_json::from_str(&read("request")).unwrap();
    assert!(sent == request());
    drop(lease);
    assert!(route.revoked.load(Ordering::Acquire));
    assert!(matches!(events.recv_blocking(), Ok(Event::Ended(None))));
    assert_eq!(read("closed"), "released");
    assert!(!path.parent().unwrap().exists());
}

#[test]
fn failed_forwarding_never_delivers_the_code_and_releases_the_remote_share() {
    let (dir, program) = stub(
        r#"
case " $* " in
    *" -O forward "*) printf 'private host details\n' >&2; exit 1 ;;
esac
IFS= read -r request
printf '45872 %064d\n' 1
while IFS= read -r line; do :; done
printf 'released' >closed
"#,
    );
    let destination = Destination::parse("lab", "").unwrap();
    let (_tunnel, events) = Tunnel::start(program, destination, request()).unwrap();
    let Event::Ended(Some(error)) = events.recv_blocking().unwrap() else {
        panic!("the forward was rejected");
    };
    assert!(!error.contains("private host details"));
    assert!(!error.contains(&format!("{:064}", 1)));
    assert!(dir.path().join("closed").exists());
}

#[test]
fn a_master_which_stops_serving_before_forwarding_cannot_publish_a_route() {
    let (dir, program) = stub(
        r#"
case " $* " in
    *" -O forward "*)
        printf 'forward\n' >ready
        IFS= read -r ack <done
        exit 0
        ;;
esac
IFS= read -r request
printf '45872 %064d\n' 1
IFS= read -r ready <ready
printf 'unexpected output\n'
printf 'done\n' >done
while IFS= read -r line; do :; done
"#,
    );
    assert!(
        Command::new("/usr/bin/mkfifo")
            .args([dir.path().join("ready"), dir.path().join("done")])
            .status()
            .unwrap()
            .success()
    );
    let destination = Destination::parse("lab", "").unwrap();
    let (_tunnel, events) = Tunnel::start(program, destination, request()).unwrap();
    assert!(matches!(
        events.recv_blocking(),
        Ok(Event::Ended(Some(CLOSED)))
    ));
}

#[test]
fn cancelling_during_the_handshake_interrupts_the_wait_for_a_code() {
    use rustix::fs::{Mode, OFlags, open};
    let (dir, program) = stub(
        r#"
IFS= read -r request
while [ "$1" != "-S" ]; do shift; done
printf '%s' "$2" >socket
exec 3>ready
printf 'waiting' >&3
while IFS= read -r line; do :; done
"#,
    );
    let path = dir.path().join("ready");
    assert!(
        Command::new("/usr/bin/mkfifo")
            .arg(&path)
            .status()
            .unwrap()
            .success()
    );
    let flags = OFlags::CLOEXEC | OFlags::NONBLOCK;
    let ready = open(&path, flags | OFlags::RDONLY, Mode::empty()).unwrap();
    let guard = open(&path, flags | OFlags::WRONLY, Mode::empty()).unwrap();
    let destination = Destination::parse("lab", "").unwrap();
    let (tunnel, events) = Tunnel::start(program, destination, request()).unwrap();
    assert!(readable(&ready, Duration::from_secs(5)).unwrap());
    let mut signal = [0; 7];
    assert_eq!(rustix::io::read(&ready, &mut signal).unwrap(), signal.len());
    assert_eq!(&signal, b"waiting");
    let socket = PathBuf::from(fs::read_to_string(dir.path().join("socket")).unwrap());
    let private = socket.parent().unwrap();
    assert!(private.is_dir());
    drop(guard);
    assert_eq!(
        rustix::io::read(&ready, &mut signal),
        Err(rustix::io::Errno::AGAIN)
    );
    tunnel.revoke();
    drop(tunnel);
    assert!(matches!(events.recv_blocking(), Ok(Event::Ended(None))));
    // EOF on the child's lifetime pipe covers normal exit and the bounded
    // kill fallback, even if the shell never got to run its exit handler.
    assert_eq!(rustix::io::read(&ready, &mut signal), Ok(0));
    assert!(!private.exists());
}
