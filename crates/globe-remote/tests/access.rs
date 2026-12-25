//! Who gets in: pairing, signing in, removal, and what the listener refuses.

#![allow(clippy::disallowed_methods, clippy::unwrap_used)]

mod common;

use common::{Computer, Phone, TEXT, replay, sign_in};
use globe_core::process::birth;
use globe_protocol::AccountState;
use globe_protocol::limits::{CONNECTIONS, PENDING_CHANGES, WATCHES};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::TcpStream,
    time::Duration,
};

const MINUTE: Duration = Duration::from_secs(60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

fn computer() -> Computer {
    Computer::new(&replay(TEXT, &[]))
}

fn pair_with(phone: &mut Phone, code: &str) -> Value {
    let fields = json!({"protocol": 1, "code": code, "name": "Test phone"});
    phone.ask("pair", fields)
}

/// Well formed, and not the code.
fn wrong(code: &str) -> &'static str {
    match code {
        "222222222222" => "333333333333",
        _ => "222222222222",
    }
}

#[test]
fn a_paired_phone_can_check_codex_without_starting_login() {
    let computer = computer();
    let mut phone = computer.connect();
    let code = computer.listener().new_code().code;
    assert_eq!(pair_with(&mut phone, &code)["result"]["kind"], "paired");
    let result = phone.result("codex_account", json!({"action":"poll"}));
    assert_eq!(result, json!({"kind":"codex_account","state":"failed"}));
}

#[test]
fn the_computer_hears_which_phone_signed_codex_in() {
    let computer = computer();
    let codex = computer.codex();
    let (mut phone, _) = computer.pair();
    let changes = computer.listener().changes();
    let mut ask =
        |action: &str| phone.result("codex_account", json!({"action": action}))["state"].clone();

    // Looking changes nothing.
    ask("status");
    computer.codex_is(AccountState::SignedOut);
    assert_eq!(ask("poll"), "signed_out");
    assert_eq!(computer.listener().codex_sign_in(), None);

    ask("login");
    computer.codex_is(AccountState::Waiting);
    assert_eq!(computer.listener().codex_sign_in(), None);
    assert!(changes.is_empty());
    // The phone is gone before it hears that it worked.
    drop(phone);
    fs::write(codex.with_extension("approved"), "").unwrap();
    changes.recv_blocking().unwrap();
    let sign_in = computer.listener().codex_sign_in().unwrap();
    assert_eq!(sign_in.phone, "Test phone");
    assert!(sign_in.at.elapsed().unwrap() < MINUTE);
}

#[test]
fn stopping_leaves_no_codex_login_running() {
    let mut computer = computer();
    let codex = computer.codex();
    let (mut phone, _) = computer.pair();
    phone.result("codex_account", json!({"action": "login"}));
    computer.codex_is(AccountState::Waiting);
    let id = fs::read_to_string(codex.with_extension("pid")).unwrap();
    let id = id.trim().parse().unwrap();
    assert!(birth(id).is_some());
    computer.stop_listening();
    assert_eq!(birth(id), None);
}

#[test]
fn a_code_pairs_one_phone_once() {
    let computer = computer();
    let listener = computer.listener();
    let changes = listener.changes();
    assert!(listener.devices().is_empty() && listener.code().is_none());
    let offer = listener.new_code();
    assert_eq!(listener.code().unwrap().code, offer.code);
    changes.recv_blocking().unwrap();

    let mut phone = computer.connect();
    assert_eq!(phone.hello["type"], "hello");
    assert_eq!(phone.hello["host"]["name"], "Test computer");
    let refused = pair_with(&mut phone, wrong(&offer.code));
    assert_eq!(refused["error"]["code"], "bad_code");
    let paired = pair_with(&mut phone, &offer.code);
    assert_eq!(paired["result"]["kind"], "paired");
    changes.recv_blocking().unwrap();
    assert!(listener.code().is_none());
    let device = &listener.devices()[0];
    assert_eq!(device.id, paired["result"]["device"]);
    assert_eq!(device.name, "Test phone");
    // It is signed in already.
    assert_eq!(phone.result("ping", Value::Null)["kind"], "done");

    let mut other = computer.connect();
    let again = pair_with(&mut other, &offer.code);
    assert_eq!(again["error"]["code"], "bad_code");
    assert_eq!(listener.devices().len(), 1);

    // The key is in that reply and nowhere else.
    let saved = fs::read_to_string(computer.folder().join("devices.json")).unwrap();
    assert!(!saved.contains(paired["result"]["key"].as_str().unwrap()));
    assert!(!saved.contains(&offer.code));
}

#[test]
fn a_code_ends_after_five_minutes_five_wrong_tries_or_a_cancel() {
    let computer = computer();
    let listener = computer.listener();
    let code = |phone: &mut Phone, code: &str| pair_with(phone, code)["error"]["code"].clone();

    let offer = listener.new_code();
    listener.advance(5 * MINUTE);
    assert!(listener.code().is_none());
    assert_eq!(code(&mut computer.connect(), &offer.code), "bad_code");

    let offer = listener.new_code();
    for attempt in 1..=5 {
        // Each try on a connection of its own counts just the same.
        let expected = match attempt {
            5 => "too_many_attempts",
            _ => "bad_code",
        };
        assert_eq!(code(&mut computer.connect(), wrong(&offer.code)), expected);
    }
    assert!(listener.code().is_none());
    let late = code(&mut computer.connect(), &offer.code);
    assert_eq!(late, "too_many_attempts");

    let offer = listener.new_code();
    listener.cancel_code();
    assert!(listener.code().is_none());
    assert_eq!(code(&mut computer.connect(), &offer.code), "bad_code");

    // A new code ends the one before it.
    let first = listener.new_code();
    let second = listener.new_code();
    assert_eq!(code(&mut computer.connect(), &first.code), "bad_code");
    let paired = pair_with(&mut computer.connect(), &second.code);
    assert_eq!(paired["result"]["kind"], "paired");
}

#[test]
fn a_paired_phone_signs_in_again_after_a_restart() {
    let mut computer = computer();
    let (phone, keys) = computer.pair();
    let host = phone.hello["host"]["id"].clone();
    computer.restart();
    let mut phone = computer.connect();
    assert_eq!(phone.hello["host"]["id"], host);
    assert_eq!(phone.result("sign_in", sign_in(&keys))["kind"], "done");

    let mut wrong = keys.clone();
    wrong.key = "0".repeat(64);
    let code = computer.connect().refused("sign_in", sign_in(&wrong));
    assert_eq!(code, "device_removed");
}

#[test]
fn removing_a_phone_cuts_it_off_at_once_and_for_good() {
    let mut computer = computer();
    let (mut phone, keys) = computer.pair();
    let mut other = computer.sign_in(&keys);
    let (mut kept, _) = computer.pair();
    phone.result("watch_threads", Value::Null);
    let changes = computer.listener().changes();

    computer.listener().remove_device(&keys.device).unwrap();
    changes.recv_blocking().unwrap();
    assert_eq!(phone.farewell().as_deref(), Some("device_removed"));
    assert_eq!(other.farewell().as_deref(), Some("device_removed"));
    assert_eq!(computer.listener().devices().len(), 1);
    assert_eq!(kept.result("ping", Value::Null)["kind"], "done");
    let code = computer.connect().refused("sign_in", sign_in(&keys));
    assert_eq!(code, "device_removed");

    computer.restart_listener();
    let code = computer.connect().refused("sign_in", sign_in(&keys));
    assert_eq!(code, "device_removed");
}

#[test]
fn a_phone_can_unpair_itself() {
    let computer = computer();
    let (mut phone, keys) = computer.pair();
    let mut other = computer.sign_in(&keys);
    assert_eq!(phone.result("unpair", Value::Null)["kind"], "done");
    assert_eq!(phone.farewell(), None);
    assert_eq!(other.farewell().as_deref(), Some("device_removed"));
    assert!(computer.listener().devices().is_empty());
    let code = computer.connect().refused("sign_in", sign_in(&keys));
    assert_eq!(code, "device_removed");
}

#[test]
fn thirty_days_without_use_end_access() {
    let computer = computer();
    let (phone, keys) = computer.pair();
    drop(phone);
    for _ in 0..2 {
        computer.listener().advance(29 * DAY);
        computer.sign_in(&keys).result("ping", Value::Null);
    }
    computer.listener().advance(30 * DAY);
    assert!(computer.listener().devices().is_empty());
    let code = computer.connect().refused("sign_in", sign_in(&keys));
    assert_eq!(code, "device_removed");
}

#[test]
fn use_is_saved_at_most_once_an_hour() {
    let computer = computer();
    let (mut phone, _) = computer.pair();
    let devices = computer.folder().join("devices.json");
    let saved = || fs::read_to_string(&devices).unwrap();
    let paired = saved();
    phone.result("ping", Value::Null);
    assert_eq!(saved(), paired);
    computer.listener().advance(61 * MINUTE);
    // The clock jumped past the silence limit too, so this connection is over.
    phone.farewell();
    let (mut phone, _) = computer.pair();
    let second = saved();
    computer.listener().advance(14 * Duration::from_secs(1));
    phone.result("ping", Value::Null);
    assert_eq!(saved(), second);
}

#[test]
fn a_list_that_cannot_be_read_lets_nobody_in_and_is_kept() {
    let mut computer = computer();
    let (_, keys) = computer.pair();
    computer.stop_listening();
    fs::write(computer.folder().join("devices.json"), "{ not the list").unwrap();
    computer.restart_listener();
    let problem = computer.listener().problem().unwrap();
    assert!(problem.contains("couldn't read"), "{problem}");
    assert!(computer.listener().devices().is_empty());
    let code = computer.connect().refused("sign_in", sign_in(&keys));
    assert_eq!(code, "device_removed");
    computer.pair();
    let kept = fs::read_dir(computer.folder())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.to_string_lossy().contains("devices.unreadable-"))
        .unwrap();
    assert_eq!(fs::read_to_string(kept).unwrap(), "{ not the list");
    computer.restart_listener();
    assert!(computer.listener().problem().is_none());
    assert_eq!(computer.listener().devices().len(), 1);
}

/// Puts something where the list goes, so that it can't be saved.
fn block_saving(computer: &Computer) {
    let devices = computer.folder().join("devices.json");
    let _ = fs::remove_file(&devices);
    fs::create_dir_all(devices.join("in the way")).unwrap();
}

#[test]
fn a_pairing_or_removal_that_cannot_be_saved_says_so() {
    let computer = computer();
    let (_phone, keys) = computer.pair();
    let listener = computer.listener();
    block_saving(&computer);

    let code = listener.new_code().code;
    let reply = pair_with(&mut computer.connect(), &code);
    assert_eq!(reply["error"]["code"], "could_not_save");
    assert_eq!(listener.devices().len(), 1);

    assert!(listener.remove_device(&keys.device).is_err());
    // Without access all the same, and still there to be removed again.
    let code = computer.connect().refused("sign_in", sign_in(&keys));
    assert_eq!(code, "device_removed");
    assert_eq!(listener.devices().len(), 1);
    fs::remove_dir_all(computer.folder().join("devices.json")).unwrap();
    listener.remove_device(&keys.device).unwrap();
    assert!(listener.devices().is_empty());
}

#[test]
fn nothing_but_pairing_and_signing_in_works_before_it() {
    let computer = computer();
    let mut phone = computer.connect();
    for op in ["watch_threads", "list_models", "ping", "unpair"] {
        assert_eq!(phone.refused(op, Value::Null), "not_signed_in");
    }
    assert_eq!(
        phone.refused("codex_account", json!({"action":"login"})),
        "not_signed_in"
    );
    assert_eq!(phone.refused("shutdown", Value::Null), "unknown_operation");

    phone.send_text("not a message".into());
    assert_eq!(phone.farewell().as_deref(), Some("invalid_message"));

    let mut phone = computer.connect();
    phone.send_text("x".repeat(1024 * 1024 + 1));
    assert_eq!(phone.farewell().as_deref(), Some("too_large"));

    let mut phone = computer.connect();
    phone.send_binary(vec![0; 16]);
    assert_eq!(phone.farewell().as_deref(), Some("invalid_message"));
}

#[test]
fn a_phone_of_another_version_is_told_which_side_to_update() {
    let computer = computer();
    for (version, update) in [(0, "app"), (2, "computer")] {
        let fields = json!({"protocol": version, "device": "d", "key": "k"});
        let reply = computer.connect().ask("sign_in", fields);
        assert_eq!(reply["error"]["code"], "version_mismatch", "{reply}");
        assert_eq!(reply["error"]["update"], update, "{reply}");
    }
}

#[test]
fn a_connection_that_says_nothing_is_dropped() {
    let computer = computer();
    let listener = computer.listener();
    // Ten seconds to sign in, whatever else it says meanwhile.
    let mut idle = computer.connect();
    idle.refused("ping", Value::Null);
    let ended = listener.ended();
    listener.advance(Duration::from_secs(11));
    assert_eq!(idle.farewell(), None);
    ended.recv_blocking().unwrap();
    // A request that never ends.
    let mut slow = TcpStream::connect(("127.0.0.1", listener.port())).unwrap();
    slow.write_all(b"GET /ws HTTP/1.1\r\n").unwrap();
    slow.set_read_timeout(Some(MINUTE)).unwrap();
    while listener.connections() == 0 {
        std::thread::yield_now();
    }
    listener.advance(Duration::from_secs(11));
    assert_eq!(slow.read(&mut [0; 64]).unwrap(), 0);

    // Fifteen seconds of silence once signed in, and pings keep it alive.
    let (mut phone, _) = computer.pair();
    for _ in 0..3 {
        listener.advance(Duration::from_secs(10));
        phone.result("ping", Value::Null);
    }
    listener.advance(Duration::from_secs(16));
    assert_eq!(phone.farewell(), None);
}

#[test]
fn only_so_many_connections_stay_open() {
    let computer = computer();
    let mut open: Vec<_> = (0..CONNECTIONS).map(|_| computer.connect()).collect();
    let mut extra = computer.connect();
    assert_eq!(extra.hello["error"]["code"], "too_many_connections");
    assert_eq!(extra.farewell(), None);

    let ended = computer.listener().ended();
    open.pop();
    // Ours, and the one that was turned away if it has not ended yet.
    while computer.listener().connections() >= CONNECTIONS {
        ended.recv_blocking().unwrap();
    }
    assert_eq!(computer.connect().hello["type"], "hello");
}

#[test]
fn only_so_many_watches_and_changes_wait_at_once() {
    let computer = computer();
    let (mut phone, _) = computer.pair();
    for _ in 0..WATCHES {
        phone.result("watch_threads", Value::Null);
    }
    assert_eq!(phone.refused("watch_threads", Value::Null), "busy");

    // A prompt held on its way to disk waits without a result.
    let held = computer.engine.hold_steps();
    let threads: Vec<_> = (0..PENDING_CHANGES).map(|_| computer.thread()).collect();
    let waiting: Vec<_> = threads
        .iter()
        .map(|thread| phone.send("send_prompt", common::prompt(thread.id(), "Hello")))
        .collect();
    let code = phone.refused("mark_read", json!({"thread": threads[0].id()}));
    assert_eq!(code, "busy");
    // Pings are still answered while changes wait.
    phone.result("ping", Value::Null);
    drop(held);
    for id in waiting {
        phone.reply(&id);
    }
}

#[test]
fn a_panic_ends_its_own_connection_and_no_other() {
    let computer = computer();
    let (mut first, _) = computer.pair();
    let (mut second, _) = computer.pair();
    computer.listener().panic_on_next_message();
    first.send("ping", Value::Null);
    assert_eq!(first.farewell(), None);
    second.result("ping", Value::Null);
    computer.pair();
}

#[test]
fn stopping_closes_the_port_and_every_connection() {
    let mut computer = computer();
    let (mut phone, _) = computer.pair();
    let mut unsigned = computer.connect();
    let port = computer.listener().port();
    computer.stop_listening();
    assert_eq!(phone.farewell(), None);
    assert_eq!(unsigned.farewell(), None);
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
}

/// The status line and body of the answer to a plain request.
fn request(port: u16, head: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(MINUTE)).unwrap();
    stream.write_all(head.as_bytes()).unwrap();
    let mut answer = [0; 1024];
    let mut length = 0;
    // A socket stays open after its answer, and may greet in the same read, so
    // stop once an upgrade has its headers.
    while length < answer.len() {
        let read = stream.read(&mut answer[length..]).unwrap_or(0);
        length += read;
        let so_far = &answer[..length];
        let upgraded =
            so_far.starts_with(b"HTTP/1.1 101") && so_far.windows(4).any(|end| end == b"\r\n\r\n");
        if read == 0 || upgraded {
            break;
        }
    }
    String::from_utf8_lossy(&answer[..length]).into_owned()
}

fn upgrade(port: u16, host: &str, origin: Option<&str>) -> String {
    let origin = origin.map_or(String::new(), |origin| format!("Origin: {origin}\r\n"));
    let head = format!(
        "GET /ws HTTP/1.1\r\nHost: {host}\r\n{origin}Upgrade: websocket\r\n\
         Connection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
         Sec-WebSocket-Version: 13\r\n\r\n"
    );
    let answer = request(port, &head);
    answer.split(' ').nth(1).unwrap_or_default().into()
}

#[test]
fn a_web_page_elsewhere_cannot_reach_it() {
    let computer = computer();
    let listener = computer.listener();
    let port = listener.port();
    let local = format!("127.0.0.1:{port}");
    assert_eq!(upgrade(port, &local, None), "101");
    // React Native makes one from the address it opens.
    let own = format!("http://{local}");
    assert_eq!(upgrade(port, &local, Some(&own)), "101");
    assert_eq!(upgrade(port, &local, Some("https://evil.example")), "403");
    assert_eq!(upgrade(port, &local, Some("null")), "403");
    // A name of someone else's that points at this computer.
    let rebound = format!("evil.example:{port}");
    assert_eq!(upgrade(port, &rebound, None), "403");

    let public = "studio.example.ts.net";
    assert_eq!(upgrade(port, public, None), "403");
    listener.set_public_name(Some("Studio.Example.ts.net."));
    let origin = format!("https://{public}");
    assert_eq!(upgrade(port, public, Some(&origin)), "101");
    listener.set_public_name(None);
    assert_eq!(upgrade(port, public, None), "403");

    let page = request(
        port,
        &format!("GET /pair HTTP/1.1\r\nHost: {local}\r\n\r\n"),
    );
    assert!(page.starts_with("HTTP/1.1 200"), "{page}");
    assert!(page.contains("scan the code"), "{page}");
    let other = request(port, &format!("GET / HTTP/1.1\r\nHost: {local}\r\n\r\n"));
    assert!(other.starts_with("HTTP/1.1 404"), "{other}");
}

/// Everything a full run writes to its own output must hold nothing private.
/// The other test runs in a process of its own, so that all of it can be read.
#[test]
fn a_run_prints_no_prompt_reply_code_or_key() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = dir.path().join("secrets");
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command.args(["--exact", "a_full_run", "--ignored", "--nocapture"]);
    command.env(SECRETS, &secrets);
    let output = command.output().unwrap();
    let printed = [output.stdout, output.stderr].concat();
    let printed = String::from_utf8_lossy(&printed);
    assert!(output.status.success(), "{printed}");
    let secrets = fs::read_to_string(secrets).unwrap();
    assert_eq!(secrets.lines().count(), 4);
    for secret in secrets.lines() {
        assert!(!printed.contains(secret), "{secret} is in:\n{printed}");
    }
}

const SECRETS: &str = "GLOBE_REMOTE_TEST_SECRETS";

#[test]
#[ignore = "run by a_run_prints_no_prompt_reply_code_or_key"]
fn a_full_run() {
    let computer = computer();
    let code = computer.listener().new_code().code;
    let mut phone = computer.connect();
    let paired = pair_with(&mut phone, &code)["result"].clone();
    let thread = computer.thread();
    let mut watched = phone.watch_thread(thread.id(), None);
    let text = "A prompt nobody else should read";
    phone.result("send_prompt", common::prompt(thread.id(), text));
    watched.until(&mut phone, |w| w.finished(1));
    let key = paired["key"].as_str().unwrap();
    // Something wrong on the way, which is where an error message would say it.
    phone.send_text(format!("{{\"key\":\"{key}\"}}"));
    phone.farewell();
    let reply = watched.text().lines().next().unwrap().to_owned();
    if let Some(file) = std::env::var_os(SECRETS) {
        fs::write(file, [text, &reply, &code, key].join("\n")).unwrap();
    }
}
