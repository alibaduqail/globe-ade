//! Exercise the lease without a listener. All shells use disposable folders.
use super::{Action, Reply, Request, execute};
use crate::{Access, Fault, Shared};
use async_channel::Receiver;
use async_io::{Timer, block_on};
use futures_lite::FutureExt;
use globe_engine::{
    engine::{Engine, Space, ThreadHandle},
    history::{Record, Visibility},
    thread::Action as Desk,
};
use serde_json::Value;
use std::{fs, future::Future, sync::Arc, time::Duration};

struct Fixture {
    owner: Arc<Shared>,
    handle: ThreadHandle,
    cwd: String,
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new(terminal: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap().join("project");
        fs::create_dir(&root).unwrap();
        let cwd = root.to_str().unwrap().to_owned();
        let space = Space {
            name: "Selected".into(),
            root,
            model: Default::default(),
            symbol: String::new(),
            colors: (0, 0),
            instructions: None,
        };
        let engine = Engine::new(None);
        engine.set_spaces(vec![space.clone()]);
        let mut record = Record::new(space.root.clone());
        record
            .session
            .import_exchange("Question".into(), "Answer".into());
        let handle = engine.adopt(record, space.model.clone());
        let owner = Arc::new(Shared::new(
            engine,
            space.id(),
            Access {
                terminal,
                operate: !terminal,
                ..Default::default()
            },
            0,
        ));
        Self {
            owner,
            handle,
            cwd,
            dir,
        }
    }

    fn attach(&self, resume: bool) -> Action {
        Action::Attach {
            cwd: (!resume).then(|| self.cwd.clone()),
            worktree: None,
            resume,
            cols: 80,
            rows: 24,
            history: 524_288,
        }
    }

    fn call(&self, id: &str, action: Action) -> Result<Reply, Fault> {
        wait(execute(
            &self.owner,
            Request {
                thread: self.handle.id().into(),
                id: id.into(),
                action,
            },
        ))
    }

    fn open(&self, id: &str, resume: bool) -> (Value, Receiver<Value>) {
        let Reply::Attached { snapshot, events } = self.call(id, self.attach(resume)).unwrap()
        else {
            panic!("missing attachment");
        };
        assert_eq!(snapshot["type"], "snapshot");
        assert_eq!(snapshot["snapshot"]["threadId"], self.handle.id());
        assert_eq!(snapshot["snapshot"]["terminalId"], id);
        assert_eq!(snapshot["snapshot"]["cwd"], self.cwd);
        assert!(snapshot["snapshot"]["worktreePath"].is_null());
        (snapshot["snapshot"].clone(), events)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.owner.terminals.finish();
        self.owner.engine.shutdown();
    }
}

fn wait<T>(future: impl Future<Output = T>) -> T {
    block_on(future.or(async {
        Timer::after(Duration::from_secs(10)).await;
        panic!("terminal timeout")
    }))
}

#[test]
fn requires_its_own_grant_a_visible_thread_and_exact_paths() {
    let denied = Fixture::new(false);
    assert!(matches!(
        denied.call("a", denied.attach(false)),
        Err(Fault::Denied)
    ));
    let f = Fixture::new(true);
    assert!(matches!(f.call("a", f.attach(true)), Err(Fault::Missing)));
    for (resume, cwd, worktree, error) in [
        (false, None, None, Fault::Stale),
        (false, Some(format!("{}/.", f.cwd)), None, Fault::Stale),
        (
            false,
            Some(f.cwd.clone()),
            Some(f.cwd.clone()),
            Fault::Stale,
        ),
        (true, Some(f.cwd.clone()), None, Fault::Missing),
        (true, Some(format!("{}/.", f.cwd)), None, Fault::Stale),
        (true, None, Some(f.cwd.clone()), Fault::Invalid),
    ] {
        let action = Action::Attach {
            cwd,
            worktree,
            resume,
            cols: 80,
            rows: 24,
            history: 0,
        };
        assert_eq!(f.call("a", action).err(), Some(error));
    }
    f.handle
        .desk_with(|t| t.record_mut().visibility = Visibility::Archived);
    assert!(matches!(f.call("a", f.attach(false)), Err(Fault::Missing)));
}

#[test]
fn one_viewer_resumes_the_same_shell_and_keeps_the_final_sequence_and_exit() {
    let f = Fixture::new(true);
    let (snapshot, first) = f.open("a", false);
    assert_eq!(snapshot["status"], "running");
    assert_eq!(snapshot["supportsConditionalWrites"], true);
    let pid = u32::try_from(snapshot["pid"].as_u64().unwrap()).unwrap();
    assert!(pid > 0);
    assert!(matches!(f.call("a", f.attach(false)), Err(Fault::Busy)));
    assert!(matches!(f.call("a", f.attach(true)), Err(Fault::Busy)));
    let write = |expected_pid| Action::Write {
        expected_pid,
        data: "printf 'terminal-%s\\n' result; exit 17\n".into(),
    };
    assert!(matches!(f.call("a", write(pid + 1)), Err(Fault::Stale)));
    drop(first);
    let (resumed, events) = f.open("a", true);
    assert_eq!(resumed["pid"], pid);
    f.call("a", Action::Resize { cols: 95, rows: 33 }).unwrap();
    f.call("a", write(pid)).unwrap();
    let mut seq = resumed["sequence"].as_u64().unwrap();
    let mut output = String::new();
    wait(async {
        loop {
            let event = events.recv().await.unwrap();
            assert_eq!(event["threadId"], f.handle.id());
            assert_eq!(event["terminalId"], "a");
            if event["type"] == "exited" {
                assert_eq!(event["sequence"], seq);
                assert_eq!(event["exitCode"], 17);
                break;
            }
            assert_eq!(event["type"], "output");
            seq += 1;
            assert_eq!(event["sequence"], seq);
            output.push_str(event["data"].as_str().unwrap());
        }
    });
    assert!(output.contains("terminal-result"), "{output:?}");
    drop(events);
    let (stopped, events) = f.open("a", true);
    assert_eq!(stopped["status"], "exited");
    assert!(stopped["pid"].is_null());
    assert_eq!(stopped["exitCode"], 17);
    assert_eq!(stopped["sequence"], seq);
    assert_eq!(stopped["cols"], 95);
    assert_eq!(stopped["rows"], 33);
    assert!(
        stopped["history"]
            .as_str()
            .unwrap()
            .contains("terminal-result")
    );
    assert!(matches!(f.call("a", write(pid)), Err(Fault::Stale)));
    f.call("a", Action::Close).unwrap();
    assert_eq!(wait(events.recv()).unwrap()["type"], "closed");
    assert!(wait(events.recv()).is_err());
    assert!(matches!(f.call("a", f.attach(true)), Err(Fault::Missing)));
}

#[test]
fn a_settle_revokes_detached_sessions_even_if_the_thread_immediately_reopens() {
    let f = Fixture::new(true);
    drop(f.open("a", false));
    f.handle.desk(Desk::ToggleSettled).unwrap();
    f.handle.desk(Desk::ToggleSettled).unwrap();
    assert!(!f.handle.settled());
    assert!(matches!(
        f.call("a", f.attach(true)),
        Err(Fault::Missing | Fault::Stale)
    ));
}

#[test]
fn replacing_the_directory_at_the_same_name_revokes_the_shell() {
    let f = Fixture::new(true);
    let (_, stream) = f.open("a", false);
    fs::rename(&f.cwd, f.dir.path().join("moved")).unwrap();
    fs::create_dir(&f.cwd).unwrap();
    let resize = Action::Resize { cols: 90, rows: 30 };
    assert!(matches!(
        f.call("a", resize),
        Err(Fault::Missing | Fault::Stale)
    ));
    wait(async { while stream.recv().await.is_ok() {} });
}

#[test]
fn the_lease_bounds_detached_sessions_and_finishes_unread_ones() {
    let f = Fixture::new(true);
    for id in ["a", "b", "c", "d"] {
        drop(f.open(id, false));
    }
    assert!(matches!(f.call("e", f.attach(false)), Err(Fault::Busy)));
    f.call("a", Action::Close).unwrap();
    let (_, unread) = f.open("e", false);
    f.owner.terminals.finish();
    assert!(unread.is_closed());
    assert!(matches!(
        f.call("a", f.attach(false)),
        Err(Fault::Unavailable)
    ));
}
