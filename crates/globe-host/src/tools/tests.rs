//! `globe board` as a real process: this test program, started again. A
//! stand-in for the board answers it.

// Fixtures write plain files. See `clippy.toml`.
#![allow(
    clippy::disallowed_methods,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use std::{
    env,
    io::{BufRead, Read, Write},
    process::{Child, ChildStdin, Command, ExitCode, Stdio},
    sync::{Mutex, mpsc},
    time::Instant,
};

const SOCKET: &str = "GLOBE_TEST_BOARD_SOCKET";
const LONG: Duration = Duration::from_secs(20);

/// The bridge process. Does nothing when run as a test.
#[test]
fn bridge_process() -> ExitCode {
    env::var_os(SOCKET).map_or(ExitCode::SUCCESS, |path| crate::pipe::main(path.as_ref()))
}

/// An agent's end of the bridge.
struct Agent {
    bridge: Child,
    input: Option<ChildStdin>,
    output: mpsc::Receiver<Value>,
}

impl Agent {
    fn new(socket: &Path, key: &str) -> Self {
        // On macOS a process that starts at the same time can get a copy of the
        // pipes, and then closing them ends nothing.
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
        let alone = ONE_AT_A_TIME.lock().unwrap();
        let mut bridge = Command::new(env::current_exe().unwrap())
            .args(["--exact", "tools::tests::bridge_process", "--nocapture"])
            .env(SOCKET, socket)
            .env("GLOBE_BOARD_KEY", key)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        drop(alone);
        let (lines, output) = mpsc::channel();
        let stdout = BufReader::new(bridge.stdout.take().unwrap());
        thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                // The test program says a few words of its own first.
                if let Some(start) = line.find('{') {
                    let _ = lines.send(serde_json::from_str(&line[start..]).unwrap());
                }
            }
        });
        Self {
            input: bridge.stdin.take(),
            bridge,
            output,
        }
    }

    fn write(&mut self, line: &[u8]) {
        let input = self.input.as_mut().unwrap();
        input.write_all(line).unwrap();
        input.write_all(b"\n").unwrap();
    }

    #[track_caller]
    fn read(&self) -> Value {
        self.output.recv_timeout(LONG).expect("a reply")
    }

    fn request(&mut self, method: &str, params: Value) {
        let message = json!({"jsonrpc":"2.0","id":7,"method":method,"params":params});
        self.write(message.to_string().as_bytes());
    }

    #[track_caller]
    fn ask(&mut self, method: &str, params: Value) -> Value {
        self.request(method, params);
        let reply = self.read();
        assert_eq!(
            (&reply["jsonrpc"], &reply["id"]),
            (&json!("2.0"), &json!(7))
        );
        reply
    }

    /// The names of the tools it is offered.
    #[track_caller]
    fn tools(&mut self) -> Vec<String> {
        let reply = self.ask("tools/list", json!({}));
        let tools = reply["result"]["tools"].as_array().expect("tools");
        let name = |tool: &Value| tool["name"].as_str().unwrap().to_owned();
        tools.iter().map(name).collect()
    }

    /// The text of a tool's answer, and whether it is an error.
    #[track_caller]
    fn call(&mut self, tool: &str, arguments: Value) -> (String, bool) {
        let reply = self.ask("tools/call", json!({"name":tool,"arguments":arguments}));
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        (text.into(), reply["result"]["isError"].as_bool().unwrap())
    }

    #[track_caller]
    fn ends(&mut self) {
        let deadline = Instant::now() + LONG;
        while self.bridge.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "the bridge still runs");
            thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = self.bridge.kill();
        let _ = self.bridge.wait();
    }
}

struct StandIn {
    called: Mutex<mpsc::Sender<()>>,
    answer: Mutex<mpsc::Receiver<()>>,
}

impl Desk for StandIn {
    fn tools(&self, key: &str) -> Option<Value> {
        (key == "known").then(|| json!([{"name":"read","inputSchema":{"type":"object"}}]))
    }

    fn call(&self, _key: &str, tool: &str, arguments: &Value) -> Result<String, String> {
        match tool {
            "read" => Ok(arguments.to_string()),
            "everything" => Ok("x".repeat(300 * 1024)),
            "wait" => {
                self.called.lock().unwrap().send(()).unwrap();
                let _ = self.answer.lock().unwrap().recv();
                Ok("late".into())
            }
            _ => Err("There is no such tool.".into()),
        }
    }
}

/// A board that says when "wait" is called, and answers it when told to.
fn board(data: &Path) -> (Server, mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (called, calls) = mpsc::channel();
    let (answers, answer) = mpsc::channel();
    let desk = StandIn {
        called: called.into(),
        answer: answer.into(),
    };
    (start(data, Arc::new(desk)).unwrap(), calls, answers)
}

const GONE: &str = "The Globe board is unavailable.";

#[test]
fn an_agent_lists_and_calls_the_tools_of_its_key() {
    let data = tempfile::tempdir().unwrap();
    let (server, ..) = board(data.path());
    let mode = fs::metadata(&server.path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    let mut agent = Agent::new(&server.path, "known");
    let hello = agent.ask("initialize", json!({"protocolVersion":"2025-06-18"}));
    assert_eq!(hello["result"]["protocolVersion"], "2025-06-18");
    agent.write(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
    assert_eq!(agent.tools(), ["read"]);
    let read = agent.call("read", json!({"n":1}));
    assert_eq!(read, (r#"{"n":1}"#.into(), false));
    let refused = agent.call("none", json!({}));
    assert_eq!(refused, ("There is no such tool.".into(), true));
    let long = agent.call("everything", json!({}));
    assert!(long.1 && long.0.contains("too long"), "{}", long.0);
    assert!(!agent.call("read", json!({})).1);

    let mut stranger = Agent::new(&server.path, "unknown");
    assert!(stranger.tools().is_empty());
    assert!(stranger.call("read", json!({})).1);
}

#[test]
fn a_damaged_line_gets_an_error_and_the_next_one_works() {
    let data = tempfile::tempdir().unwrap();
    let (server, ..) = board(data.path());
    let mut agent = Agent::new(&server.path, "known");
    let long = vec![b'x'; 3 * 1024 * 1024];
    // One byte over the limit with its newline, which must not cost the next line.
    let just = vec![b'x'; 256 * 1024];
    for line in [&b"{\"id\":1"[..], b"[]", b"\xff\xfe", &long, &just] {
        agent.write(line);
        let reply = agent.read();
        assert_eq!(reply["error"]["code"], -32700);
        assert_eq!(reply["id"], Value::Null);
        assert_eq!(agent.tools(), ["read"]);
    }
    let unnamed = agent.ask("tools/call", json!({}));
    assert_eq!(unnamed["error"]["code"], -32602);
    let unknown = agent.ask("resources/list", json!({}));
    assert_eq!(unknown["error"]["code"], -32601);
    assert!(!agent.call("read", json!({})).1);
}

#[test]
fn an_agent_without_a_host_gets_an_error_at_once() {
    let data = tempfile::tempdir().unwrap();
    let path = data.path().join("host.sock");
    let mut agent = Agent::new(&path, "known");
    assert!(agent.tools().is_empty());
    assert_eq!(agent.call("read", json!({})), (GONE.into(), true));

    let listener = UnixListener::bind(&path).unwrap();
    let meet = |agent: &mut Agent| {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        assert_eq!(
            line(&mut reader).unwrap().unwrap(),
            b"{\"key\":\"known\"}\n"
        );
        write_line(&mut stream, &json!({"tools":[{"name":"read"}]})).unwrap();
        assert_eq!(agent.tools(), ["read"]);
        (stream, reader)
    };
    // It goes between two calls.
    let mut agent = Agent::new(&path, "known");
    // Shut, not dropped: a bridge that starts now can hold a copy.
    let (stream, _) = meet(&mut agent);
    stream.shutdown(Shutdown::Both).unwrap();
    assert!(agent.tools().is_empty());

    // It goes in the middle of one.
    let mut agent = Agent::new(&path, "known");
    let (stream, mut reader) = meet(&mut agent);
    agent.request("tools/call", json!({"name":"read"}));
    line(&mut reader).unwrap().unwrap();
    stream.shutdown(Shutdown::Both).unwrap();
    let reply = agent.read();
    assert_eq!(reply["result"]["isError"], true);
    assert_eq!(reply["result"]["content"][0]["text"], GONE);
    assert!(agent.tools().is_empty());
}

#[test]
fn the_bridge_ends_when_its_stdin_closes_also_in_the_middle_of_a_call() {
    let data = tempfile::tempdir().unwrap();
    let (server, calls, _answers) = board(data.path());
    let mut idle = Agent::new(&server.path, "known");
    assert_eq!(idle.tools(), ["read"]);
    idle.input = None;
    idle.ends();

    let mut agent = Agent::new(&server.path, "known");
    agent.request("tools/call", json!({"name":"wait"}));
    calls.recv_timeout(LONG).expect("the call");
    agent.input = None;
    agent.ends();
}

#[test]
fn a_client_without_a_key_holds_up_nobody_and_loses_its_place() {
    let data = tempfile::tempdir().unwrap();
    let (server, ..) = board(data.path());
    let connect = || {
        let stream = UnixStream::connect(&server.path).unwrap();
        // macOS refuses this once the other end is closed. Then nothing waits.
        let _ = stream.set_read_timeout(Some(LONG));
        stream
    };
    // They take every place but one.
    let silent: Vec<_> = (0..63).map(|_| connect()).collect();
    let mut agent = Agent::new(&server.path, "known");
    assert_eq!(agent.tools(), ["read"]);
    let closed = |mut stream: UnixStream| stream.read(&mut [0]).is_ok_and(|n| n == 0);
    assert!(closed(connect()), "there is a place too many");

    assert!(silent.into_iter().all(closed));
    let mut next = Agent::new(&server.path, "known");
    assert_eq!(next.tools(), ["read"]);
    assert!(!agent.call("read", json!({})).1);
}

#[test]
fn only_the_files_of_a_launch_are_cleared() {
    let data = tempfile::tempdir().unwrap();
    clear(&data.path().join("none")).unwrap();
    let other = [
        "globe-1",
        "globe-1-",
        "globe--1",
        "globe-1-2-3",
        "globe-a-1",
        "x-1-2",
        "board.sock",
    ];
    for name in other.iter().chain(&["globe-1-0", "globe-4321-17"]) {
        fs::write(data.path().join(name), "").unwrap();
    }
    fs::create_dir(data.path().join("globe-5-5")).unwrap();
    clear(data.path()).unwrap();
    let entries = fs::read_dir(data.path()).unwrap();
    let mut left: Vec<_> = entries
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    let mut kept: Vec<_> = other
        .iter()
        .chain(&["globe-5-5"])
        .map(|name| name.to_string())
        .collect();
    left.sort();
    kept.sort();
    assert_eq!(left, kept);
}
