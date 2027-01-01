//! Only disposable Globe profiles. No desktop, provider, login shell or import.
#![allow(clippy::disallowed_methods, clippy::unwrap_used)]

use globe_core::process::{Leftovers, Limit, capture};
use globe_engine::{
    engine::{Engine, Left, Space, end, space_id},
    history::{History, Record},
};
use globe_host::service::{Access, WindowShare};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpStream},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const BIN: &str = env!("CARGO_BIN_EXE_globe");
const WAIT: Duration = Duration::from_secs(15);

fn token() -> String {
    "b8".repeat(32)
}

fn build() -> String {
    let meta = fs::metadata(BIN).unwrap();
    format!(
        "{} {} {} {}",
        env!("CARGO_PKG_VERSION"),
        meta.len(),
        meta.mtime(),
        meta.mtime_nsec()
    )
}

fn pipe(line: &str) -> Stdio {
    let (read, mut write) = io::pipe().unwrap();
    write.write_all(line.as_bytes()).unwrap();
    read.into()
}

#[track_caller]
fn until(mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !done() {
        assert!(
            Instant::now() < deadline,
            "host or controller did not settle"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    home: PathBuf,
    data: PathBuf,
    project: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let project = home.join("saved project");
        let config = if cfg!(target_os = "macos") {
            "Library/Application Support"
        } else {
            ".config"
        };
        let data = home.join(config).join("Globe ADE");
        fs::create_dir_all(&data).unwrap();
        fs::create_dir(&project).unwrap();
        let settings = json!({"projects": [{
            "root": project, "profile": {"name": "Saved"},
            "theme": {"top":"Rose", "bottom":"Iris", "grain":50}
        }]});
        fs::write(data.join("spaces.json"), settings.to_string()).unwrap();
        Self {
            _dir: dir,
            home,
            data,
            project,
        }
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(BIN);
        cmd.env_clear()
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", self.home.join(".config"))
            .env("GLOBE_FROM_TERMINAL", "1")
            .env("PATH", "/usr/bin:/bin")
            .current_dir(&self.project)
            .stdin(Stdio::null());
        cmd
    }

    fn host(&self, mode: &Path) -> Running {
        let mut host = Running(self.command().arg("host").arg(mode).spawn().unwrap());
        until(|| {
            assert!(host.0.try_wait().unwrap().is_none());
            globe_host::connect(&self.data).is_ok()
        });
        host
    }

    fn window(&self, root: &Path) -> Engine {
        let window = Engine::linked(None);
        window.set_spaces(vec![Space {
            root: root.to_owned(),
            name: "Live".into(),
            symbol: "L".into(),
            colors: (0, 0),
            model: Default::default(),
            instructions: None,
        }]);
        window
            .connect(globe_host::connect(&self.data).unwrap(), &build())
            .unwrap();
        window.sync();
        window
    }

    fn start(&self, target: &str) -> (Running, u16) {
        self.start_with(target, &[])
    }

    fn share(&self, access: Access) -> (WindowShare, mpsc::Receiver<()>) {
        let (ended, closed) = mpsc::channel();
        let share = WindowShare::start(
            &self.data,
            &build(),
            &space_id(&self.project),
            access,
            move || {
                let _ = ended.send(());
            },
        )
        .unwrap();
        (share, closed)
    }

    fn start_with(&self, target: &str, flags: &[&str]) -> (Running, u16) {
        let (child, origin) = self.launch(
            target,
            &[&["--token-stdin"][..], flags].concat(),
            pipe(&format!("{}\r\n", token())),
        );
        let port = origin
            .strip_prefix("http://127.0.0.1:")
            .unwrap()
            .parse()
            .unwrap();
        (child, port)
    }

    fn launch(&self, target: &str, flags: &[&str], stdin: Stdio) -> (Running, String) {
        let (read, write) = io::pipe().unwrap();
        let child = Running(
            self.command()
                .args(["serve", "--project", target])
                .args(flags)
                .stdin(stdin)
                .stdout(write)
                .spawn()
                .unwrap(),
        );
        let (sent, line) = mpsc::channel();
        let mcp = flags.contains(&"--mcp");
        thread::spawn(move || {
            let mut line = String::new();
            let mut reader = BufReader::new(read);
            reader.read_line(&mut line).unwrap();
            if mcp {
                let mut code = String::new();
                reader.read_line(&mut code).unwrap();
                assert!(t3_host::token_digest(code.trim()).is_some());
            }
            let _ = sent.send(line);
        });
        let origin = line.recv_timeout(WAIT).unwrap();
        assert!(!origin.contains(&token()));
        (child, origin.strip_suffix('\n').unwrap().to_owned())
    }

    fn reject(&self, args: &[&str], input: Stdio) {
        let mut cmd = self.command();
        cmd.arg("serve")
            .args(args)
            .stdin(input)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let output = capture(
            &mut cmd,
            WAIT,
            Limit::Complete(4096),
            Leftovers::Stop,
            |_| false,
        )
        .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(!output.stderr.is_empty());
        assert!(!String::from_utf8_lossy(&output.stderr).contains(&token()));
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Ok(socket) = globe_host::connect(&self.data) {
            let _ = end(socket, true);
        }
    }
}

#[test]
fn web_dist_is_relative_to_the_controller_and_grants_no_file_access() {
    let fixture = Fixture::new();
    let dist = fixture.project.join("web build");
    fs::create_dir_all(dist.join("assets")).unwrap();
    fs::write(dist.join("index.html"), "<main>fixture</main>").unwrap();
    fixture.reject(
        &[
            "--project",
            ".",
            "--pair",
            "--web-dist",
            "web build",
            "--edit-issues",
        ],
        Stdio::null(),
    );
    let (_controller, port) = fixture.start_with(".", &["--web-dist", "web build"]);
    let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    socket.set_read_timeout(Some(WAIT)).unwrap();
    write!(
        socket,
        "GET /settings/general HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
    )
    .unwrap();
    let mut reply = String::new();
    socket.read_to_string(&mut reply).unwrap();
    assert!(reply.starts_with("HTTP/1.1 200"));
    assert!(reply.ends_with("\r\n\r\n<main>fixture</main>"));
    assert!(!reply.contains(&token()));
    assert!(!session(port).contains("filesystem:"));
}

#[test]
fn file_previews_are_an_independent_explicit_grant() {
    let fixture = Fixture::new();
    for flag in [
        "--files",
        "--edit-files",
        "--changes",
        "--operate",
        "--terminal",
    ] {
        fixture.reject(
            &["--project", ".", "--token-stdin", flag, flag],
            pipe(&token()),
        );
    }
    let (_controller, port) = fixture.start_with(".", &["--changes", "--files"]);
    let reply = session(port);
    assert!(reply.contains("filesystem:read"));
    assert!(!reply.contains("orchestration:operate"));
    assert!(!reply.contains("filesystem:write"));
    assert!(!reply.contains("terminal:"));
}

#[test]
fn issue_editing_only_grants_issue_access_to_native_clients() {
    let fixture = Fixture::new();
    for mode in ["--guest", "--mcp", "--web-pair"] {
        fixture.reject(&["--project", ".", mode, "--edit-issues"], Stdio::null());
    }
    fixture.reject(
        &["--project", ".", "--pair", "--edit-issues", "--edit-issues"],
        Stdio::null(),
    );
    let (_controller, _) = fixture.start_with(".", &["--edit-issues"]);
    let pair = |args: &[&str]| {
        fixture
            .command()
            .args(["pair", "--json"])
            .args(args)
            .output()
            .unwrap()
    };
    let native = pair(&[]);
    assert!(native.status.success());
    let details: Value = serde_json::from_slice(&native.stdout).unwrap();
    assert_eq!(
        details["scopes"],
        json!(["orchestration:read", "issues:read", "issues:write"])
    );
    assert!(!pair(&["--web"]).status.success());
    let read = pair(&["--scope", "orchestration:read", "--scope", "issues:read"]);
    assert!(read.status.success());
    let details: Value = serde_json::from_slice(&read.stdout).unwrap();
    assert_eq!(
        details["scopes"],
        json!(["orchestration:read", "issues:read"])
    );
}

#[test]
fn editing_includes_only_file_access() {
    let fixture = Fixture::new();
    let (_controller, port) = fixture.start_with(".", &["--edit-files"]);
    let reply = session(port);
    assert!(reply.contains("filesystem:read"));
    assert!(reply.contains("filesystem:write"));
    assert!(!reply.contains("orchestration:operate"));
    assert!(!reply.contains("terminal:"));
}

#[test]
fn shell_access_is_an_explicit_independent_grant() {
    let fixture = Fixture::new();
    let (_controller, port) = fixture.start_with(".", &["--terminal"]);
    let reply = session(port);
    assert!(reply.contains("terminal:read"));
    assert!(reply.contains("terminal:operate"));
    assert!(!reply.contains("orchestration:operate"));
    assert!(!reply.contains("filesystem:"));
}

fn session(port: u16) -> String {
    let reply = session_reply(port, &token());
    assert!(reply.starts_with("HTTP/1.1 200"));
    reply
}

fn session_reply(port: u16, bearer: &str) -> String {
    let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    socket.set_read_timeout(Some(WAIT)).unwrap();
    write!(socket, "GET /api/auth/session HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {bearer}\r\nConnection: close\r\n\r\n").unwrap();
    let mut reply = String::new();
    socket.read_to_string(&mut reply).unwrap();
    reply
}

fn scopes(share: &WindowShare) -> Value {
    let reply = session_reply(share.port(), share.token().unwrap());
    assert!(reply.starts_with("HTTP/1.1 200"));
    let (_, body) = reply.split_once("\r\n\r\n").unwrap();
    let session: Value = serde_json::from_str(body).unwrap();
    assert_eq!(session["scopes"], json!(["orchestration:read"]));
    session["permissions"].clone()
}

#[test]
fn a_window_share_rotates_its_token_and_resets_grants_after_stop() {
    let fixture = Fixture::new();
    let mut host = fixture.host(&fixture.data);
    let window = fixture.window(&fixture.project);
    let (share, closed) = fixture.share(Access {
        files: true,
        ..Access::default()
    });
    let previous = share.token().unwrap().to_owned();
    assert_eq!(previous.len(), 64);
    assert!(
        previous
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    );
    let duplicate = WindowShare::start(
        &fixture.data,
        &build(),
        &space_id(&fixture.project),
        Access::default(),
        || {},
    );
    assert!(duplicate.is_err());
    assert_eq!(
        scopes(&share),
        json!(["orchestration:read", "filesystem:read"])
    );
    drop(share);
    closed.recv_timeout(WAIT).unwrap();

    let (next, closed) = fixture.share(Access::default());
    assert!(session_reply(next.port(), &previous).starts_with("HTTP/1.1 401"));
    assert_eq!(scopes(&next), json!(["orchestration:read"]));
    let log = fs::read_to_string(fixture.data.join("host.log")).unwrap();
    assert!(!log.contains(&previous) && !log.contains(next.token().unwrap()));
    drop(next);
    closed.recv_timeout(WAIT).unwrap();
    window.leave(Left::Bye);
    until(|| host.0.try_wait().unwrap().is_some());
}

#[test]
fn a_window_share_requires_a_warm_host_and_ends_when_the_project_closes() {
    let fixture = Fixture::new();
    let id = space_id(&fixture.project);
    let start =
        |build: &str| WindowShare::start(&fixture.data, build, &id, Access::default(), || {});
    assert!(start(&build()).is_err());
    assert!(!fixture.data.join("host.log").exists());
    let mut host = fixture.host(&fixture.data);
    assert!(start(&build()).is_err());
    let window = fixture.window(&fixture.project);
    assert!(start("older").is_err());
    let (share, closed) = fixture.share(Access::default());
    let projects = window.spaces();
    window.set_spaces(Vec::new());
    closed.recv_timeout(WAIT).unwrap();
    assert!(share.token().is_none());
    assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, share.port())).is_err());

    window.set_spaces(projects);
    window.sync();
    let (next, stopped) = fixture.share(Access::default());
    drop(share);
    assert_eq!(scopes(&next), json!(["orchestration:read"]));
    window.leave(Left::End { now: true });
    stopped.recv_timeout(WAIT).unwrap();
    assert!(next.token().is_none());
    until(|| host.0.try_wait().unwrap().is_some());
}

#[test]
fn an_immediate_window_share_drop_releases_the_lease_for_the_cli() {
    let fixture = Fixture::new();
    let mut host = fixture.host(&fixture.data);
    let window = fixture.window(&fixture.project);
    let (share, closed) = fixture.share(Access::default());
    drop(share);
    closed.recv_timeout(WAIT).unwrap();
    let (mut controller, port) = fixture.start(".");
    assert!(session(port).contains("orchestration:read"));
    window.leave(Left::End { now: false });
    until(|| controller.0.try_wait().unwrap().is_some());
    until(|| host.0.try_wait().unwrap().is_some());
}

#[test]
fn a_cold_controller_leaves_the_window_free_and_its_death_closes_clients() {
    let fixture = Fixture::new();
    let (controller, port) = fixture.start(".");
    let marker = fixture.data.join("window.lock");
    let claim = fs::File::open(marker).unwrap();
    claim.try_lock().unwrap();
    assert_eq!(claim.metadata().unwrap().len(), 0);
    drop(claim);

    let window = fixture.window(&fixture.project);
    fixture.reject(
        &["--project", ".", "--token-stdin", "--operate"],
        pipe(&token()),
    );
    window.leave(Left::Bye);
    let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    client.set_read_timeout(Some(WAIT)).unwrap();
    client.write_all(b"GET /").unwrap();
    drop(controller);
    match client.read(&mut [0]) {
        Err(e) => assert_eq!(e.kind(), io::ErrorKind::ConnectionReset),
        Ok(bytes) => assert_eq!(bytes, 0),
    }
    until(|| !globe_host::taken(&fixture.data));
    assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err());
    let log = fs::read_to_string(fixture.data.join("host.log")).unwrap();
    assert!(!log.contains(&token()));
    assert_eq!(log.matches("start, process").count(), 1);
}

#[test]
fn a_contender_without_the_startup_claim_cannot_retire_a_new_host() {
    let fixture = Fixture::new();
    let mut host = fixture.host(Path::new("--for-service"));
    let no_claim = globe_host::service::acquire(
        globe_host::connect(&fixture.data).unwrap(),
        &build(),
        &space_id(&fixture.project),
        Default::default(),
        [0; 32],
        || Ok(None),
    )
    .unwrap();
    assert!(no_claim.is_none());
    let (mut controller, _) = fixture.start(".");
    assert!(host.0.try_wait().unwrap().is_none());
    end(globe_host::connect(&fixture.data).unwrap(), false).unwrap();
    until(|| host.0.try_wait().unwrap().is_some());
    until(|| controller.0.try_wait().unwrap().is_some());
}

#[test]
fn ssh_project_discovery_follows_the_window_once_it_owns_the_project_list() {
    let fixture = Fixture::new();
    let roots = || {
        let output = capture(
            fixture
                .command()
                .arg("--ssh-projects")
                .stdout(Stdio::piped())
                .stderr(Stdio::piped()),
            WAIT,
            Limit::Complete(4096),
            Leftovers::Stop,
            |_| false,
        )
        .unwrap();
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        serde_json::from_slice::<Vec<PathBuf>>(&output.stdout).unwrap()
    };
    assert_eq!(roots(), std::slice::from_ref(&fixture.project));
    assert!(!globe_host::taken(&fixture.data));
    let _host = fixture.host(Path::new("--for-service"));
    assert_eq!(roots(), std::slice::from_ref(&fixture.project));
    let live = fixture.home.join("Live folder");
    fs::create_dir(&live).unwrap();
    let window = fixture.window(&live);
    assert_eq!(roots(), [live]);
    window.set_spaces(vec![]);
    window.sync();
    assert!(roots().is_empty());
    window.leave(Left::Bye);
}

#[test]
fn a_warm_window_controls_project_membership_even_when_its_list_is_empty() {
    let fixture = Fixture::new();
    let mut host = fixture.host(&fixture.data);
    let live = fixture.home.join("only in window");
    fs::create_dir(&live).unwrap();
    let window = fixture.window(&live);
    let wrong = globe_host::service::acquire(
        globe_host::connect(&fixture.data).unwrap(),
        "older",
        &space_id(&live),
        Default::default(),
        [0; 32],
        || Ok(None),
    );
    assert!(wrong.is_err());
    fixture.reject(&["--project", ".", "--token-stdin"], pipe(&token()));
    let (mut controller, port) = fixture.start(&space_id(&live));
    window.set_spaces(vec![]);
    until(|| controller.0.try_wait().unwrap().is_some());
    assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err());
    fixture.reject(&["--project", ".", "--token-stdin"], pipe(&token()));
    assert!(host.0.try_wait().unwrap().is_none());
    window.leave(Left::Bye);
    until(|| host.0.try_wait().unwrap().is_some());
}

#[test]
fn invalid_input_and_unclean_recovery_never_start_a_host() {
    let fixture = Fixture::new();
    let args = ["--project", ".", "--token-stdin"];
    let file = fixture.home.join("input");
    fs::write(&file, token()).unwrap();
    fixture.reject(&args, fs::File::open(&file).unwrap().into());
    fixture.reject(&args, pipe(&format!("{} \n", token())));
    fixture.reject(&args, pipe(&format!("{}\r", token())));
    fixture.reject(&["--project", ".", "--token", &token()], Stdio::null());
    fixture.reject(&["--project", "..", "--token-stdin"], pipe(&token()));
    let marker = fixture.data.join("window.lock");
    fs::write(&marker, "open").unwrap();
    fixture.reject(&args, pipe(&token()));
    assert_eq!(fs::read_to_string(marker).unwrap(), "open");
    assert!(!fixture.data.join("host.log").exists());
}

#[test]
fn a_cold_read_neither_runs_nor_clears_a_saved_deadline() {
    let fixture = Fixture::new();
    let history = History::new(fixture.data.clone());
    let mut record = Record::new(fixture.project.clone());
    record
        .session
        .import_exchange("A question".into(), "An answer".into());
    history.save(&record).unwrap();
    let folder = history.list(&fixture.project).unwrap().folder;
    let file = folder.join(&record.id).join("meta.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    meta["goes_on_ms"] = json!(1);
    let before = serde_json::to_vec(&meta).unwrap();
    fs::write(&file, &before).unwrap();
    fixture.reject(&["--project", ".", "--token-stdin"], pipe(&token()));
    until(|| !globe_host::taken(&fixture.data));
    assert_eq!(fs::read(file).unwrap(), before);
}

#[test]
fn a_served_web_client_pairs_on_its_own_origin_and_cannot_elevate_guests() {
    for kind in ["--web-pair", "--guest"] {
        let f = Fixture::new();
        let web = f.project.join("client");
        fs::create_dir_all(web.join("assets")).unwrap();
        fs::write(web.join("index.html"), "<main>Globe</main>").unwrap();
        let flags = [kind, "--web-dist", "client"];
        if kind == "--guest" {
            f.reject(
                &["--project", ".", kind, "--web-dist", "client", "--operate"],
                Stdio::null(),
            );
        }
        let (_controller, link) = f.launch(".", &flags, Stdio::null());
        let (url, code) = link.split_once("#token=").unwrap();
        let origin = url.strip_suffix("/pair").unwrap();
        let port = origin.strip_prefix("http://127.0.0.1:").unwrap();
        assert_ne!(port.parse::<u16>().unwrap(), 0);
        assert!(!code.is_empty() && !url.contains(code));
    }
}

#[test]
fn cli_pairing_uses_only_one_link_type_and_rejects_elevated_guest_access() {
    let f = Fixture::new();
    for flags in [
        ["--pair", "--token-stdin"],
        ["--web-pair", "--guest"],
        ["--guest", "--operate"],
        ["--guest", "--terminal"],
    ] {
        f.reject(&["--project", ".", flags[0], flags[1]], Stdio::null());
    }
    for flag in ["--pair", "--web-pair", "--guest"] {
        let f = Fixture::new();
        let (_running, link) = f.launch(".", &[flag], Stdio::null());
        let (host, token) = link.split_once("#token=").unwrap();
        if flag == "--pair" {
            assert!(host.starts_with("http://127.0.0.1:"));
            assert!(host.ends_with("/pair"));
        } else {
            assert!(host.starts_with("https://app.t3.codes/"));
            assert!(host.contains("127.0.0.1"));
        }
        assert!(!token.is_empty() && !host.contains(token));
    }
}

#[test]
fn single_use_links_never_share_the_controller_and_guest_access_is_always_read_only() {
    use globe_host::service::Pairing;
    use t3_client::{Connection, Event};
    let fixture = Fixture::new();
    let mut host = fixture.host(&fixture.data);
    let window = fixture.window(&fixture.project);
    let (share, closed) = fixture.share(Access {
        files: true,
        operate: true,
        ..Default::default()
    });
    let origin = format!("http://127.0.0.1:{}", share.port());
    let pair = |link: &str| {
        let session = Connection::pair(&origin, link).unwrap();
        let mut outcome = None;
        until(|| {
            while let Ok(event) = session.events().try_recv() {
                match event {
                    Event::Config(config) => {
                        outcome = Some(Some((config.can_operate, config.can_read_files)))
                    }
                    Event::Disconnected(_) => outcome = Some(None),
                    _ => {}
                }
            }
            outcome.is_some()
        });
        outcome.unwrap()
    };
    assert!(share.pairing(Pairing::WorkflowAuthor)().is_err());
    assert!(share.pairing(Pairing::ContextTransfers)().is_err());
    assert!(share.pairing(Pairing::ContextMerge)().is_err());
    let first = share.pairing(Pairing::Native)().unwrap();
    assert!(first.starts_with(&format!("{origin}/pair#token=")));
    assert!(!first.contains(share.token().unwrap()));
    assert_eq!(pair(&first), Some((true, true)));
    assert_eq!(pair(&first), None);
    let stale = share.pairing(Pairing::Web)().unwrap();
    assert!(stale.starts_with("https://app.t3.codes/pair?host=http%3A%2F%2F127.0.0.1%3A"));
    let guest = share.pairing(Pairing::Guest)().unwrap();
    assert_eq!(pair(stale.split_once("#token=").unwrap().1), None);
    assert_eq!(
        pair(guest.split_once("#token=").unwrap().1),
        Some((false, false))
    );
    let late = share.pairing(Pairing::Guest);
    drop(share);
    closed.recv_timeout(WAIT).unwrap();
    assert!(late().is_err());
    window.leave(Left::Bye);
    until(|| host.0.try_wait().unwrap().is_some());
}

#[test]
fn a_reverse_proxy_preserves_the_requested_origin_and_git_access_is_separate() {
    let f = Fixture::new();
    let port = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let origin = "https://example.invalid:8443";
    let (_run, address) = f.launch(
        ".",
        &[
            "--token-stdin",
            "--git-write",
            "--https-origin",
            origin,
            "--proxy-port",
            &port.to_string(),
        ],
        pipe(&token()),
    );
    assert_eq!(address, origin);
    let fetch = |authority: &str, supplied_origin: &str| {
        let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        socket.set_read_timeout(Some(WAIT)).unwrap();
        write!(socket, "GET /api/auth/session HTTP/1.1\r\nHost: {authority}\r\nOrigin: {supplied_origin}\r\nX-Forwarded-Host: example.invalid:8443\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n", token()).unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        response
    };
    let reply = fetch("example.invalid:8443", origin);
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    let session: Value = serde_json::from_str(reply.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(
        session["permissions"],
        json!(["orchestration:read", "source-control:write"])
    );
    for (host, from) in [
        ("unrelated.invalid", origin),
        ("example.invalid:8443", "https://unrelated.invalid"),
        ("example.invalid", origin),
    ] {
        assert!(fetch(host, from).starts_with("HTTP/1.1 403"));
    }
    assert!(session_reply(port, &token()).starts_with("HTTP/1.1 403"));
}

#[test]
fn share_links_and_startup_errors_never_fall_back_to_another_route() {
    let f = Fixture::new();
    let base = &["--project", ".", "--pair"][..];
    for flags in [
        &["--https-origin", "https://example.invalid"][..],
        &["--proxy-port", "8765"],
        &[
            "--proxy-port",
            "0",
            "--https-origin",
            "https://example.invalid",
        ],
        &[
            "--https-origin",
            "https://example.invalid",
            "--proxy-port",
            "8443",
            "--bind",
            "127.0.0.1",
        ],
        &["--tailscale", "--proxy-port", "8443"],
        &[
            "--https-origin",
            "http://example.invalid",
            "--proxy-port",
            "8765",
        ],
        &[
            "--https-origin",
            "https://example.invalid",
            "--bind",
            "0.0.0.0",
            "--cert",
            "file",
            "--key",
            "key",
        ],
        &[
            "--https-origin",
            "https://example.invalid",
            "--bind",
            "127.0.0.1",
            "--cert",
            "file",
            "--key",
            "key",
        ],
    ] {
        f.reject(&[base, flags].concat(), Stdio::null());
    }
    f.reject(&["--project", ".", "--guest", "--git-write"], Stdio::null());
    for mode in ["--guest", "--mcp"] {
        f.reject(&["--project", ".", mode, "--issues"], Stdio::null());
    }
    let port = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let (_running, link) = f.launch(
        ".",
        &[
            "--web-pair",
            "--https-origin",
            "https://example.invalid:8443",
            "--proxy-port",
            &port.to_string(),
        ],
        Stdio::null(),
    );
    let url = url::Url::parse(&link).unwrap();
    assert_eq!(
        url.query_pairs().find(|(key, _)| key == "host").unwrap().1,
        "https://example.invalid:8443/"
    );
    assert!(url.fragment().unwrap().starts_with("token="));
}

#[test]
fn receiving_requires_a_canonical_sender_and_an_operating_mcp_listener() {
    let f = Fixture::new();
    let sender = "orbit-12345678-1234-4abc-89ab-123456789abc";
    for flags in [
        &["--pair", "--operate", "--receive-from", sender][..],
        &["--mcp", "--receive-from", sender],
        &["--mcp", "--operate", "--files", "--receive-from", sender],
        &["--mcp", "--operate", "--receive-patches"],
        &["--mcp", "--receive-from", sender, "--receive-patches"],
        &[
            "--pair",
            "--operate",
            "--receive-from",
            sender,
            "--receive-patches",
        ],
        &[
            "--mcp",
            "--operate",
            "--receive-from",
            sender,
            "--receive-patches",
            "--receive-patches",
        ],
        &[
            "--mcp",
            "--operate",
            "--receive-from",
            sender,
            "--receive-from",
            sender,
        ],
    ] {
        f.reject(&[&["--project", "."][..], flags].concat(), Stdio::null());
    }
    for invalid in [
        "12345678-1234-4abc-89ab-123456789abc",
        "orbit-12345678-1234-4ABC-89ab-123456789abc",
        "orbit-12345678-1234-5abc-89ab-123456789abc",
        "orbit-12345678-1234-4abc-09ab-123456789abc",
    ] {
        f.reject(
            &[
                "--project",
                ".",
                "--mcp",
                "--operate",
                "--receive-from",
                invalid,
            ],
            Stdio::null(),
        );
    }
    assert!(!f.data.join("host.log").exists());

    let identity = |project: &str| {
        f.command()
            .args(["environment", "id", "--project", project, "--json"])
            .output()
            .unwrap()
    };
    assert!(!identity("..").status.success());
    let local = identity(".");
    assert!(
        local.status.success(),
        "{}",
        String::from_utf8_lossy(&local.stderr)
    );
    let local: Value = serde_json::from_slice(&local.stdout).unwrap();
    assert_eq!(
        local["environmentId"],
        format!(
            "orbit-{}",
            globe_engine::identity::project(&f.data, &globe_engine::engine::space_id(&f.project))
                .unwrap()
        )
    );
    assert!(!f.data.join("host.log").exists());

    let (stdout, output) = io::pipe().unwrap();
    let (stderr, errors) = io::pipe().unwrap();
    let _running = Running(
        f.command()
            .args([
                "serve",
                "--project",
                ".",
                "--mcp",
                "--operate",
                "--receive-from",
                sender,
            ])
            .stdout(output)
            .stderr(errors)
            .spawn()
            .unwrap(),
    );
    let (sent, received) = mpsc::channel();
    thread::spawn(move || {
        let mut stdout = BufReader::new(stdout).lines();
        let url = stdout.next().unwrap().unwrap();
        let code = stdout.next().unwrap().unwrap();
        let own = BufReader::new(stderr)
            .lines()
            .map_while(Result::ok)
            .find_map(|s| s.strip_prefix("Globe environment ID: ").map(str::to_owned));
        let _ = sent.send((url, code, own));
    });
    let (url, code, own) = received.recv_timeout(WAIT).unwrap();
    assert!(t3_host::token_digest(&code).is_some());
    let port: u16 = url
        .strip_prefix("http://127.0.0.1:")
        .unwrap()
        .strip_suffix("/mcp")
        .unwrap()
        .parse()
        .unwrap();
    let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    socket.set_read_timeout(Some(WAIT)).unwrap();
    write!(socket, "GET /.well-known/t3/environment HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").unwrap();
    let mut response = String::new();
    socket.read_to_string(&mut response).unwrap();
    let descriptor: Value =
        serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(descriptor["environmentId"], own.unwrap());
    assert_eq!(descriptor["environmentId"], local["environmentId"]);
    assert_ne!(descriptor["environmentId"], sender);
    let kind = globe_host::service::Pairing::Receive(uuid::Uuid::new_v4());
    assert!(globe_host::service::pair(&f.data, kind, None, false).is_err());
}

#[test]
fn receiving_patches_requires_a_controller_invitation_with_a_separate_choice() {
    let f = Fixture::new();
    let source = uuid::Uuid::new_v4();
    let sender = format!("orbit-{source}");
    let (_running, url) = f.launch(
        ".",
        &[
            "--mcp",
            "--operate",
            "--receive-patches",
            "--receive-from",
            &sender,
        ],
        Stdio::null(),
    );
    let kind = globe_host::service::Pairing::ReceivePatches(source);
    assert!(globe_host::service::pair(&f.data, kind, None, false).is_err());
    let page = mcp_approval_page(&url);
    assert!(page.contains(&sender));
    assert!(page.contains("value=\"receive-patches\""));
    assert!(!page.contains("value=\"receive\""));
    assert!(!page.contains("value=\"operate\""));
    assert!(!page.contains("Supervised access"));
}

#[test]
fn interactive_widgets_reject_missing_or_conflicting_grants_before_startup() {
    reject_conflicting_mcp_grants("--interactive-widgets");
}

fn reject_conflicting_mcp_grants(permission: &str) {
    let f = Fixture::new();
    let sender = "orbit-12345678-1234-4abc-89ab-123456789abc";
    let base = &["--project", ".", permission][..];
    for flags in [
        &["--mcp"][..],
        &["--pair", "--operate"],
        &["--guest"],
        &["--mcp", "--operate", "--interactive-widgets"],
        &["--mcp", "--operate", "--workflow-author"],
        &["--mcp", "--operate", "--context-transfers"],
        &["--mcp", "--operate", "--context-merge"],
        &["--mcp", "--operate", "--files"],
        &["--mcp", "--operate", "--receive-from", sender],
        &["--mcp", "--operate", "--receive-patches"],
        &[
            "--mcp",
            "--operate",
            "--receive-from",
            sender,
            "--receive-patches",
        ],
    ] {
        f.reject(&[base, flags].concat(), Stdio::null());
    }
    assert!(!f.data.join("host.log").exists());
}

#[test]
fn workflow_author_rejects_missing_conflicting_or_remote_grants_before_startup() {
    reject_nonlocal_mcp_grants("--workflow-author");
}

#[test]
fn context_transfers_reject_missing_conflicting_or_remote_grants_before_startup() {
    reject_nonlocal_mcp_grants("--context-transfers");
}

#[test]
fn context_merge_rejects_missing_conflicting_or_remote_grants_before_startup() {
    reject_nonlocal_mcp_grants("--context-merge");
}

fn reject_nonlocal_mcp_grants(permission: &str) {
    reject_conflicting_mcp_grants(permission);
    let f = Fixture::new();
    f.reject(
        &[
            "--project",
            ".",
            "--mcp",
            "--operate",
            permission,
            "--https-origin",
            "https://globe.invalid",
            "--proxy-port",
            "8443",
        ],
        Stdio::null(),
    );
    assert!(!f.data.join("host.log").exists());
}

#[test]
fn interactive_widgets_require_a_separate_mcp_operator_invitation() {
    let f = Fixture::new();
    let kind = globe_host::service::Pairing::InteractiveWidgets;
    let (_running, url) = f.launch(
        ".",
        &["--mcp", "--operate", "--interactive-widgets"],
        Stdio::null(),
    );
    assert!(globe_host::service::pair(&f.data, kind, None, false).is_err());
    let page = mcp_approval_page(&url);
    assert!(page.contains("value=\"interactive-widgets\""));
    assert!(!page.contains("value=\"workflow-author\""));
    assert!(!page.contains("value=\"context-transfers\""));
    assert!(!page.contains("value=\"context-merge\""));

    let ordinary = Fixture::new();
    let (_controller, url) = ordinary.launch(".", &["--mcp", "--operate"], Stdio::null());
    let page = mcp_approval_page(&url);
    assert!(page.contains("value=\"operate\""));
    assert!(!page.contains("value=\"interactive-widgets\""));
    assert!(!page.contains("value=\"workflow-author\""));
    assert!(!page.contains("value=\"context-transfers\""));
    assert!(!page.contains("value=\"context-merge\""));
}

#[test]
fn workflow_author_requires_a_separate_local_mcp_operator_invitation() {
    let f = Fixture::new();
    let (_running, url) = f.launch(
        ".",
        &["--workflow-author", "--mcp", "--operate"],
        Stdio::null(),
    );
    let kind = globe_host::service::Pairing::WorkflowAuthor;
    assert!(globe_host::service::pair(&f.data, kind, None, false).is_err());
    let page = mcp_approval_page(&url);
    assert!(page.contains("value=\"workflow-author\""));
    assert!(!page.contains("value=\"context-transfers\""));
    assert!(!page.contains("value=\"context-merge\""));
    assert!(page.contains("value=\"read\""));
    assert!(page.contains("value=\"cancel\""));
    assert!(!page.contains("value=\"operate\""));
    assert!(!page.contains("value=\"interactive-widgets\""));
    assert!(!page.contains("value=\"receive\""));
    assert!(!page.contains("value=\"receive-patches\""));
    assert!(page.contains("--workflow-author"));
    assert!(!page.contains("Local server settings"));
    assert!(page.contains("immediate local calculations"));
    assert!(page.contains("with this grant"));
    assert!(page.contains("Saving a workflow does not start it"));
    assert!(page.contains("cannot launch agents"));
}

#[test]
fn context_transfers_require_a_separate_local_mcp_operator_invitation() {
    let page = context_approval_page(
        "--context-transfers",
        globe_host::service::Pairing::ContextTransfers,
    );
    assert!(page.contains(r#"value="context-transfers""#));
    assert!(page.contains("does not start an agent or copy files"));
    assert!(page.contains("cannot merge"));
}

#[test]
fn context_merge_requires_a_separate_local_mcp_operator_invitation() {
    let page = context_approval_page(
        "--context-merge",
        globe_host::service::Pairing::ContextMerge,
    );
    assert!(page.contains(r#"value="context-merge""#));
    assert!(page.contains("shareable text"));
    assert!(page.contains("parent’s next prompt"));
    assert!(page.contains("does not send the prompt, start an agent or merge Git changes"));
}

fn context_approval_page(flag: &str, kind: globe_host::service::Pairing) -> String {
    let f = Fixture::new();
    let (_running, url) = f.launch(".", &["--mcp", "--operate", flag], Stdio::null());
    assert!(globe_host::service::pair(&f.data, kind, None, false).is_err());
    let page = mcp_approval_page(&url);
    assert!(page.contains(r#"value="read""#));
    assert!(page.contains(r#"value="cancel""#));
    assert_eq!(page.matches(r#"name="choice""#).count(), 3);
    assert!(page.contains(flag));
    assert!(!page.contains("Local server settings"));
    assert!(page.contains("transfer status"));
    assert!(page.contains("idle text-only forks"));
    assert!(page.contains("with this grant"));
    page
}

fn mcp_approval_page(url: &str) -> String {
    let port = url::Url::parse(url).unwrap().port().unwrap();
    let request = |method: &str, path: &str, body: &str| {
        let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        socket.set_read_timeout(Some(WAIT)).unwrap();
        write!(socket, "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        response.split_once("\r\n\r\n").unwrap().1.to_owned()
    };
    let callback = "http://127.0.0.1:58942/return";
    let registration = request(
        "POST",
        "/oauth/mcp/register",
        &json!({"redirect_uris":[callback]}).to_string(),
    );
    let client: Value = serde_json::from_str(&registration).unwrap();
    let query = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs([
            ("client_id", client["client_id"].as_str().unwrap()),
            ("redirect_uri", callback),
            ("response_type", "code"),
            ("resource", url),
            ("state", "review"),
            ("code_challenge_method", "S256"),
            (
                "code_challenge",
                "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            ),
            ("scope", "orchestration:read orchestration:operate"),
        ])
        .finish();
    request("GET", &format!("/oauth/mcp/authorize?{query}"), "")
}

#[test]
fn discovering_the_mcp_address_does_not_rotate_credentials_or_hold_the_listener_open() {
    let f = Fixture::new();
    let get = || f.command().args(["mcp", "url", "--json"]).output().unwrap();
    assert!(!get().status.success());
    f.reject(&["--project", ".", "--mcp", "--terminal"], Stdio::null());
    let (controller, port) = f.start(".");
    let response = get();
    assert!(
        response.status.success(),
        "MCP address lookup failed ({}): {}",
        response.status,
        String::from_utf8_lossy(&response.stderr)
    );
    let address: Value = serde_json::from_slice(&response.stdout).unwrap();
    assert_eq!(
        address,
        json!({"url":format!("http://127.0.0.1:{port}/mcp"),"connect":false})
    );
    session(port);
    drop(controller);
    until(|| TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err());
    assert!(!get().status.success());
}

#[test]
fn workflow_webhooks_are_scoped_to_the_operating_share_and_acknowledge_only_saved_runs() {
    let fixture = Fixture::new();
    let (_controller, port) = fixture.start_with(".", &["--operate"]);
    let workflow = |args: &[&str]| -> Value {
        let output = fixture
            .command()
            .arg("workflow")
            .args(args)
            .arg("--json")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "workflow {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    };
    let send = |path: &str, extra: &str, length: usize, body: &str| {
        let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        socket.set_read_timeout(Some(WAIT)).unwrap();
        write!(socket,"POST {path}?ref=main HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {length}\r\nX-GitHub-Delivery: retry-1\r\nX-GitHub-Event: push\r\nX-Unrelated-Secret: private\r\n{extra}Connection: close\r\n\r\n{body}").unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        let (head, body) = response.split_once("\r\n\r\n").unwrap();
        let status = head
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse::<u16>()
            .unwrap();
        (status, body.to_owned())
    };
    fs::write(fixture.project.join("hook.json"),r#"{"name":"ci","version":1,"steps":[{"kind":"step","name":"event","value":"{{input.headers.x-github-event}} {{input.query}}"}]}"#).unwrap();
    workflow(&["define", "hook.json"]);
    let hooks = workflow(&["hook", "create", "ci", "events"]);
    let id = hooks[0]["id"].as_str().unwrap();
    assert!(hooks[0].get("path").is_none());
    let private = workflow(&["hooks"]);
    let path = private[0]["path"].as_str().unwrap();
    assert!(path.starts_with("/api/hooks/wf-"));
    let body = format!(r#"{{"message":"{}"}}"#, "x".repeat(4096));
    for header in [
        "Origin: https://app.t3.codes\r\n",
        "Cookie: user=secret\r\n",
    ] {
        assert_eq!(send(path, header, body.len(), &body).0, 403);
    }
    assert_eq!(
        send(path, "X-GitHub-Delivery: conflict\r\n", 2, "{}").0,
        400
    );
    assert_eq!(send(path, "", (1 << 20) + 1, "").0, 413);
    assert!(workflow(&["list"]).as_array().unwrap().is_empty());
    let first = send(path, "", 2, "{}");
    assert_eq!(first.0, 202);
    let run = serde_json::from_str::<Value>(&first.1).unwrap();
    let detail = workflow(&["show", run["runId"].as_str().unwrap()]);
    assert_eq!(detail["input"]["body"], "{}");
    assert_eq!(detail["steps"][0]["result"], "push ref=main");
    assert!(!detail.to_string().contains("private"));
    assert_eq!(send(path, "", 2, "[]"), first);
    workflow(&["hook", "rotate", id]);
    assert_eq!(send(path, "", 2, "{}").0, 404);
    let rotated = workflow(&["hooks"]);
    let current = rotated[0]["path"].as_str().unwrap();
    assert_eq!(send(current, "", 2, "{}"), first);
    assert_eq!(workflow(&["list"]).as_array().unwrap().len(), 1);
    workflow(&["hook", "remove", id]);
    assert_eq!(send(current, "", 2, "{}").0, 404);

    // A declared delivery key wins over the sender's standard GitHub header.
    // The listener forwards it exactly once and drops unrelated headers.
    fs::write(
        fixture.project.join("deploy.ts"),
        r#"const { workflow, webhook, WebhookRequest } = T3;
        export default [
          workflow("deploy", {
            version: 1, payload: WebhookRequest,
            triggers: [webhook("events", { key: (r) => r.headers["x-delivery-id"] })],
          }, Effect.fn(function* (event) { return event.body; })),
        ];"#,
    )
    .unwrap();
    workflow(&["define", "deploy.ts"]);
    workflow(&["hook", "create", "deploy", "events"]);
    let hooks = workflow(&["hooks"]);
    let path = hooks[0]["path"].as_str().unwrap();
    let key = "X-Delivery-Id: deploy-1\r\nX-Request-Id: private\r\n";
    assert_eq!(
        send(path, &format!("{key}X-Delivery-Id: duplicate\r\n"), 2, "{}").0,
        400
    );
    let first = send(path, key, 2, "{}");
    assert_eq!(first.0, 202);
    assert_eq!(send(path, key, 2, "[]"), first);
    let other = send(path, "X-Delivery-Id: deploy-2\r\n", 2, "{}");
    assert_eq!(other.0, 202);
    assert_ne!(first, other);
    let run = serde_json::from_str::<Value>(&first.1).unwrap();
    let detail = workflow(&["show", run["runId"].as_str().unwrap()]);
    assert_eq!(detail["input"]["headers"]["x-delivery-id"], "deploy-1");
    assert_eq!(detail["input"]["body"], "{}");
    assert!(!detail.to_string().contains("private"));
    assert_eq!(workflow(&["list"]).as_array().unwrap().len(), 3);
}
