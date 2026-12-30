//! The relay of the tests, which also run `globe-server` against it.

#![allow(clippy::disallowed_methods, clippy::unwrap_used, dead_code)]

use globe_connect::relay::Relay;
use std::{
    env,
    io::{BufRead, BufReader, PipeReader, Write, pipe},
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU32, Ordering},
    },
};

/// The real relay, as its own process.
pub struct Cloud {
    child: Child,
    pipes: Mutex<(Option<ChildStdin>, BufReader<PipeReader>)>,
    pub origin: String,
}

impl Cloud {
    pub fn start() -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let node = env::var_os("NODE").unwrap_or_else(|| "node".into());
        // The fixture exchanges commands and replies until its stdin closes.
        let (from_relay, output) = pipe().unwrap();
        let mut child = Command::new(node)
            .current_dir(root.join("relay"))
            .args(["--import", "./test/resolve.ts"])
            .arg(root.join("crates/globe-host/tests/relay.ts"))
            .stdin(Stdio::piped())
            .stdout(output)
            .spawn()
            .expect("Node");
        let input = child.stdin.take();
        let mut output = BufReader::new(from_relay);
        let mut origin = String::new();
        output.read_line(&mut origin).unwrap();
        assert!(origin.starts_with("http"), "the relay did not start");
        Self {
            child,
            pipes: Mutex::new((input, output)),
            origin: origin.trim().into(),
        }
    }

    /// One relay for all tests that don't stop it. It ends with this process.
    pub fn shared() -> &'static Self {
        static CLOUD: OnceLock<Cloud> = OnceLock::new();
        CLOUD.get_or_init(Self::start)
    }

    /// The answer to a command, once it is carried out.
    pub fn tell(&self, command: &str) -> String {
        let mut pipes = self.pipes.lock().unwrap();
        writeln!(pipes.0.as_mut().unwrap(), "{command}").unwrap();
        let mut answer = String::new();
        pipes.1.read_line(&mut answer).unwrap();
        assert!(!answer.is_empty(), "{command}");
        answer.trim().into()
    }

    pub fn relay(&self) -> Arc<Relay> {
        Arc::new(Relay::at(&self.origin).unwrap())
    }
}

impl Drop for Cloud {
    fn drop(&mut self) {
        // It ends by itself once nobody can tell it anything.
        self.pipes.get_mut().unwrap().0 = None;
        let _ = self.child.wait();
    }
}

/// Somebody with an account of their own, so that tests don't meet.
pub fn person() -> u32 {
    static PEOPLE: AtomicU32 = AtomicU32::new(1);
    PEOPLE.fetch_add(1, Ordering::Relaxed)
}
