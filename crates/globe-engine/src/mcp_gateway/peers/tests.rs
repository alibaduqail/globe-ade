use super::*;
use crate::mcp_gateway::{
    Config, relay,
    tests::{mock, signed_peer},
};
use Step::*;
use std::sync::OnceLock;

const PEER: &str = "orbit-a9f76ae6-f841-461b-853a-bc8ab5573048";
const PROJECT: &str = "ecbb31cf-e29e-5cc6-8fe6-d2644a9b0e1a";
const SOURCE: &str = "fb09cbce-02d0-46f1-8db7-e4fe4370b310";
const FORK: &str = "6e807979-a74f-53f7-94ed-24adb0a10d03";
const RUN: &str = "orbit:fb09cbce-02d0-46f1-8db7-e4fe4370b310:run:0";

fn fork() -> Value {
    json!({"action":"fork","threadId":SOURCE,"clientRequestId":"once",
        "sourcePoint":{"type":"run","runId":RUN}})
}

fn status(thread: &str) -> Value {
    json!({"action":"status","threadId":thread})
}

fn environment() -> Value {
    json!({"environmentId":PEER,"label":"Office","contextTransfers":{"projectId":PROJECT}})
}

enum Step {
    Identify,
    Scope(Value),
    RotateGrant,
    Transfer(Value, Value),
}

fn with_peer(steps: Vec<Step>, run: impl FnOnce(&Peer)) {
    let count = steps.len() + 1;
    let script = Mutex::new(std::iter::once(Identify).chain(steps));
    let target = Arc::new(OnceLock::<Target>::new());
    let signed = target.clone();
    let (origin, worker) = mock(count, move |_, path, headers, body| {
        let headers = headers.to_ascii_lowercase();
        let (name, mut args, data) = match script.lock().unwrap().next().unwrap() {
            Identify => {
                assert_eq!(path, "/.well-known/t3/environment");
                assert!(!headers.contains("authorization:"));
                let descriptor = json!({"environmentId":PEER,"orchestrationProtocolVersion":2});
                return (200, String::new(), descriptor.to_string());
            }
            Scope(data) => ("t3_environment_read", json!({}), data),
            RotateGrant => {
                let target = signed.get().unwrap();
                let mut grant = target.load().unwrap();
                grant.access_token = "new-credential".into();
                target.store(&grant).unwrap();
                ("t3_environment_read", json!({}), environment())
            }
            Transfer(args, reply) => ("t3_thread_transfer", args, reply),
        };
        assert_eq!(path, "/mcp");
        assert!(headers.contains("authorization: bearer private-test-bearer"));
        args["environmentId"] = json!(PEER);
        let call: Value = serde_json::from_str(body).unwrap();
        assert_eq!(call["method"], "tools/call");
        assert_eq!(call["params"], json!({"name":name,"arguments":args}));
        let reply = json!({"jsonrpc":"2.0","id":call["id"],"result":{"structuredContent":data}});
        (200, String::new(), reply.to_string())
    });
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    signed_peer(root, "mine", "office", &origin);
    let table = Config::read(root).unwrap().effective(Some("mine"));
    let (gateway, _) = relay::open(root, "mine", false, &table).unwrap();
    let server = gateway.peers.as_ref().unwrap().server("office").unwrap();
    assert!(target.set(server.target.clone()).is_ok());
    let peer = server.prepare(1, None).unwrap();
    run(&peer);
    worker.join().unwrap();
}

#[test]
fn transfer_rejects_extra_fields_and_unrelated_runs_before_contacting_the_peer() {
    with_peer(
        vec![
            Identify,
            Scope(environment()),
            Transfer(fork(), json!({"sequence":3,"targetThreadId":FORK})),
        ],
        |peer| {
            let invalid = |args, project| {
                assert!(
                    peer.transfer(args, project, || panic!("invalid request reached connect"))
                        .is_err()
                );
            };
            invalid(status(SOURCE), "local");
            invalid(status("local"), PROJECT);
            for (field, value) in [
                ("environmentId", json!(PEER)),
                ("projectId", json!(PROJECT)),
                ("title", json!("private")),
                ("action", json!("merge_back")),
                ("clientRequestId", json!(" once")),
                ("clientRequestId", json!("a\nb")),
                ("clientRequestId", json!("x".repeat(257))),
                ("sourcePoint", json!({"type":"latest_stable"})),
                (
                    "sourcePoint",
                    json!({"type":"run","runId":RUN,"text":"private"}),
                ),
                (
                    "sourcePoint",
                    json!({"type":"run","runId":format!("orbit:{FORK}:run:0")}),
                ),
                (
                    "sourcePoint",
                    json!({"type":"run","runId":format!("{RUN}.01")}),
                ),
            ] {
                let mut args = fork();
                args[field] = value;
                invalid(args, PROJECT);
            }
            invalid(
                json!({"action":"status","threadId":SOURCE,"clientRequestId":"once"}),
                PROJECT,
            );
            assert_eq!(
                peer.transfer(fork(), PROJECT, || Ok(())).unwrap(),
                json!({"sequence":3,"targetThreadId":FORK})
            );
        },
    );
}

fn row(target: &str) -> Value {
    json!({"id":format!("orbit.transfer.outside.v1:{target}"),
        "sourceThreadId":SOURCE,"targetThreadId":target,"status":"resolved_portable",
        "sourcePoint":{"type":"run","runId":RUN}})
}

#[test]
fn transfers_require_the_same_live_grant_and_exact_project_scope_before_sending() {
    let mut other = environment();
    other["environmentId"] = json!("orbit-064474bc-b8d3-419f-a373-a797902b3464");
    let mut changed = environment();
    changed["contextTransfers"]["projectId"] = json!(SOURCE);
    let mut extra = environment();
    extra["contextTransfers"]["other"] = json!(true);
    let missing = json!({"environmentId":PEER,"label":"Office"});
    with_peer(
        vec![
            Identify,
            Scope(other),
            Identify,
            Scope(missing),
            Identify,
            Scope(changed),
            Identify,
            Scope(extra),
            Identify,
            RotateGrant,
        ],
        |peer| {
            assert!(
                peer.transfer(fork(), PROJECT, || Err("unlinked".into()))
                    .is_err()
            );
            for args in [fork(), status(SOURCE), fork(), status(SOURCE)] {
                assert!(peer.transfer(args, PROJECT, || Ok(())).is_err());
            }
            assert_eq!(
                peer.transfer(fork(), PROJECT, || Ok(())).unwrap_err(),
                EXPIRED
            );
        },
    );
}

#[test]
fn uncertain_forks_report_how_to_check_status_without_replaying_or_echoing_data() {
    let invalid = [
        json!({"targetThreadId":FORK}),
        json!({"sequence":-1,"targetThreadId":FORK}),
        json!({"sequence":3,"targetThreadId":"private"}),
        json!({"sequence":3,"targetThreadId":SOURCE}),
        json!({"sequence":3,"targetThreadId":FORK,"title":"private"}),
        json!({"sequence":3,"targetThreadId":FORK,"owner":"private-test-bearer"}),
    ];
    let mut calls = Vec::new();
    for reply in &invalid {
        calls.extend([
            Identify,
            Scope(environment()),
            Transfer(fork(), reply.clone()),
        ]);
    }
    let resolved = json!({"transfers":[row(FORK)]});
    calls.extend([
        Identify,
        Scope(environment()),
        Transfer(status(SOURCE), resolved.clone()),
    ]);
    with_peer(calls, |peer| {
        for _ in invalid {
            let error = peer.transfer(fork(), PROJECT, || Ok(())).unwrap_err();
            assert!(error.contains("t3_thread_transfer") && error.contains("status"));
            assert!(error.contains(PEER) && error.contains(SOURCE));
            assert!(!error.contains("private") && !error.contains("once"));
        }
        assert_eq!(
            peer.transfer(status(SOURCE), PROJECT, || Ok(())).unwrap(),
            resolved
        );
    });
}

#[test]
fn transfer_status_keeps_one_source_and_must_include_the_selected_thread() {
    let sibling = "70bc966d-3807-5ec8-acbe-9c811698306b";
    let mut second = row(sibling);
    second["sourcePoint"]["runId"] = json!(format!("orbit:{SOURCE}:run:1.23"));
    let family = json!({"transfers":[row(FORK),second]});
    let empty = json!({"transfers":[]});
    let valid = [
        (status(SOURCE), empty),
        (status(SOURCE), family.clone()),
        (status(FORK), family.clone()),
        (status(sibling), family.clone()),
    ];
    let mut mixed = family.clone();
    mixed["transfers"][1]["sourceThreadId"] = json!(FORK);
    mixed["transfers"][1]["sourcePoint"]["runId"] = json!(format!("orbit:{FORK}:run:0"));
    let mut bad = vec![
        mixed,
        json!({"transfers":[row(sibling)]}),
        json!({"transfers":[row(FORK),row(FORK)]}),
        json!({"transfers":[row(FORK),row(SOURCE)]}),
        json!({"transfers":[row(FORK)],"private":"extra"}),
    ];
    for (path, value) in [
        ("/transfers/0/id", json!("mcp:private")),
        ("/transfers/0/id", second["id"].clone()),
        ("/transfers/0/status", json!("pending")),
        (
            "/transfers/1/sourcePoint/runId",
            json!(format!("orbit:{FORK}:run:1")),
        ),
        ("/transfers/1/sourcePoint/type", json!("latest_stable")),
        (
            "/transfers/0/sourcePoint",
            json!({"type":"run","runId":RUN,"other":"private"}),
        ),
    ] {
        let mut changed = family.clone();
        *changed.pointer_mut(path).unwrap() = value;
        bad.push(changed);
    }
    let mut extra = family;
    extra["transfers"][0]["owner"] = json!("mcp:private");
    bad.push(extra);
    let mut calls = Vec::new();
    for (args, reply) in valid
        .iter()
        .cloned()
        .chain(bad.iter().map(|data| (status(FORK), data.clone())))
    {
        calls.extend([Identify, Scope(environment()), Transfer(args, reply)]);
    }
    with_peer(calls, |peer| {
        for (args, reply) in valid {
            assert_eq!(peer.transfer(args, PROJECT, || Ok(())).unwrap(), reply);
        }
        for _ in bad {
            let error = peer.transfer(status(FORK), PROJECT, || Ok(())).unwrap_err();
            assert!(!error.contains("private"));
        }
    });
}

#[test]
fn linked_merge_needs_separate_consent_the_original_parent_and_a_matching_receipt() {
    let point = json!({"type":"run","runId":format!("orbit:{FORK}:run:1")});
    let args = json!({"action":"merge_back","threadId":FORK,"targetThreadId":SOURCE,
        "clientRequestId":"merge-1","sourcePoint":point});
    let receipt = json!({"sequence":4,"targetThreadId":SOURCE});
    let op = Operation::transfer(&args).expect("one pinned merge");
    assert!(op.accepts(&args, &receipt));
    assert!(!op.accepts(&args, &json!({"sequence":4,"targetThreadId":PROJECT})));
    let mut bad = args.clone();
    bad["targetThreadId"] = json!(FORK);
    assert!(Operation::transfer(&bad).is_err());
    bad = args.clone();
    bad["sourcePoint"]["runId"] = json!(RUN);
    assert!(Operation::transfer(&bad).is_err());
    let mut allowed = environment();
    allowed["contextMerge"] = json!({"projectId":PROJECT});
    let mut wrong = allowed.clone();
    wrong["contextMerge"]["projectId"] = json!(SOURCE);
    with_peer(
        vec![
            Identify,
            Scope(environment()),
            Identify,
            Scope(wrong),
            Identify,
            Scope(allowed),
            Transfer(args.clone(), receipt.clone()),
        ],
        |peer| {
            for _ in 0..2 {
                assert!(peer.transfer(args.clone(), PROJECT, || Ok(())).is_err());
            }
            assert_eq!(peer.transfer(args, PROJECT, || Ok(())).unwrap(), receipt);
        },
    );
    let merge = json!({"id":format!("orbit.transfer.outside.merge.v1:{PROJECT}"),
       "status":"pending","sourceThreadId":FORK,"targetThreadId":SOURCE,"sourcePoint":point});
    let mut rows = json!({"transfers":[merge,row(FORK)]});
    assert!(transfer_status(&json!(SOURCE), &rows));
    assert!(transfer_status(&json!(FORK), &rows));
    assert!(!transfer_status(&json!(PROJECT), &rows));
    rows["transfers"][0]["targetThreadId"] = json!(PROJECT);
    assert!(!transfer_status(&json!(FORK), &rows));
}
