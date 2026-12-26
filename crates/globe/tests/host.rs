//! The host as the app starts it: this program, run again as `globe host`.

#![allow(clippy::unwrap_used)]

use rustix::process::{Pid, getsid};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[track_caller]
fn until<T>(mut found: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(found) = found() {
            return found;
        }
        assert!(Instant::now() < deadline, "not found after 20 s");
        thread::sleep(Duration::from_millis(5));
    }
}

/// Closing the terminal that started Globe, or Ctrl-C there, signals its
/// session and groups. The host is in neither.
#[test]
fn the_started_host_has_a_session_of_its_own_and_ends_when_asked() {
    let data = tempfile::tempdir().unwrap();
    let program = Path::new(env!("CARGO_BIN_EXE_globe"));
    globe_host::spawn(program, data.path()).unwrap();
    let stream = until(|| globe_host::connect(data.path()).ok());
    let log = fs::read_to_string(data.path().join("host.log")).unwrap();
    let (_, pid) = log.lines().next().unwrap().split_once("process ").unwrap();
    let pid = Pid::from_raw(pid.parse().unwrap()).unwrap();
    let session = getsid(Some(pid));
    globe_engine::engine::end(stream, true).unwrap();
    assert_eq!(session.unwrap(), pid);
    until(|| {
        let log = fs::read_to_string(data.path().join("host.log")).unwrap();
        log.contains("stopped").then_some(())
    });
}

/// `main` hands `globe board` to the bridge before any of GPUI starts. The
/// bridge's own tests are in `globe-host`.
#[test]
fn the_app_is_also_the_board_bridge_of_an_agent() {
    let data = tempfile::tempdir().unwrap();
    let mut bridge = Command::new(env!("CARGO_BIN_EXE_globe"))
        .arg("board")
        .arg(data.path().join("none.sock"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = bridge.stdin.take().unwrap();
    writeln!(input, r#"{{"jsonrpc":"2.0","id":1,"method":"tools/list"}}"#).unwrap();
    let mut reply = String::new();
    let mut output = BufReader::new(bridge.stdout.take().unwrap());
    output.read_line(&mut reply).unwrap();
    let reply: serde_json::Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(reply["result"]["tools"], serde_json::json!([]));
    drop(input);
    assert!(until(|| bridge.try_wait().unwrap()).success());
}
