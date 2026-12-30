use super::*;
use serde_json::Value;

const DESCRIPTOR: &str = "/.well-known/t3/environment";
const SOURCE: &str = "orbit-064474bc-b8d3-419f-a373-a797902b3464";
const TARGET: &str = "orbit-a9f76ae6-f841-461b-853a-bc8ab5573048";
const PROJECT: &str = "ecbb31cf-e29e-4cc6-8fe6-d2644a9b0e1a";
const READ: &str = "t3_environment_read";
const IMPORT: &str = "t3_thread_import";

fn transfer() -> Value {
    json!({
        "source":{"environmentId":SOURCE,"threadId":"fb09cbce-02d0-46f1-8db7-e4fe4370b310",
            "handoffId":"f7ae0dab-3505-4bd9-834b-86c162bd3144"},
        "projectId":PROJECT,"title":"Private title",
        "messages":[
            {"role":"user","text":"Private question","createdAt":"2026-12-29T10:00:00Z"},
            {"role":"assistant","text":"Private answer","createdAt":"2026-12-29T10:01:00.123+00:00"}
        ]
    })
}

fn linked() -> Value {
    json!({"environmentId":TARGET,"label":"Office",
        "handoff":{"sourceEnvironmentId":SOURCE,"projectId":PROJECT}})
}

fn receipt() -> Value {
    json!({"threadId":"6e807979-a74f-43f7-94ed-24adb0a10d03","projectId":PROJECT,
        "runId":null,"created":true})
}

fn with_peer(replies: Vec<(&'static str, Value)>, run: impl FnOnce(&mut Peer)) {
    let count = replies.len() + 1;
    let steps = Mutex::new(std::iter::once((DESCRIPTOR, json!(TARGET))).chain(replies));
    let (origin, worker) = mock(count, move |_, path, headers, body| {
        let (expected, data) = steps.lock().unwrap().next().unwrap();
        let headers = headers.to_ascii_lowercase();
        let reply = if expected == DESCRIPTOR {
            assert_eq!(path, DESCRIPTOR);
            assert!(!headers.contains("authorization:"));
            assert!(body.is_empty());
            json!({"environmentId":data,"orchestrationProtocolVersion":2})
        } else {
            assert_eq!(path, "/mcp");
            assert!(headers.contains("authorization: bearer private-test-bearer"));
            assert!(headers.contains("mcp-protocol-version: 2025-11-25"));
            let request: Value = serde_json::from_str(body).unwrap();
            let mut args = if expected == IMPORT {
                transfer()
            } else {
                json!({})
            };
            args["environmentId"] = json!(TARGET);
            assert_eq!(
                request,
                json!({"jsonrpc":"2.0","id":request["id"],"method":"tools/call",
                "params":{"name":expected,"arguments":args}})
            );
            json!({"jsonrpc":"2.0","id":request["id"],"result":{"structuredContent":data}})
        };
        (200, String::new(), reply.to_string())
    });
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let target = signed_target(root, "mine", "office", &origin);
    let server = Peers::new(std::iter::once(target), false)
        .server("office")
        .unwrap();
    let mut peer = server.prepare(1, None).unwrap();
    run(&mut peer);
    worker.join().unwrap();
}

#[test]
fn rotating_the_grant_during_the_scope_check_stops_the_handoff() {
    use std::sync::{Arc, OnceLock};

    let target = Arc::new(OnceLock::<Target>::new());
    let signed = target.clone();
    let (origin, worker) = mock(5, move |_, path, headers, body| {
        let reply = if path == DESCRIPTOR {
            json!({"environmentId":TARGET,"orchestrationProtocolVersion":2})
        } else {
            let request: Value = serde_json::from_str(body).unwrap();
            assert_eq!(request["params"]["name"], READ);
            let target = signed.get().unwrap();
            let mut grant = target.load().unwrap();
            assert!(
                headers
                    .to_ascii_lowercase()
                    .contains(&format!("authorization: bearer {}", grant.access_token))
            );
            grant.access_token = "replacement-bearer".into();
            target.store(&grant).unwrap();
            json!({"jsonrpc":"2.0","id":request["id"],"result":{"structuredContent":linked()}})
        };
        (200, String::new(), reply.to_string())
    });
    let temp = tempfile::tempdir().unwrap();
    let original = signed_target(temp.path(), "mine", "office", &origin);
    assert!(target.set(original.clone()).is_ok());
    let peers = Peers::new(std::iter::once(original), false);
    let peer = peers.server("office").unwrap().prepare(1, None).unwrap();
    assert!(peer.handoff(transfer(), || Ok(())).is_err());
    assert_eq!(
        peer.read(ReadTool::Environment, json!({}), || Ok(()))
            .unwrap(),
        linked()
    );
    worker.join().unwrap();
}

#[test]
fn checks_the_link_before_sending_the_reviewed_text_with_the_same_grant() {
    with_peer(
        vec![
            (DESCRIPTOR, json!(TARGET)),
            (READ, linked()),
            (IMPORT, receipt()),
        ],
        |peer| assert_eq!(peer.handoff(transfer(), || Ok(())).unwrap(), receipt()),
    );
}

#[test]
fn a_continuation_requires_explicit_draft_support_when_the_link_is_rechecked() {
    let mut other = linked();
    other["handoffContinuation"] = json!("start");
    with_peer(
        vec![
            (DESCRIPTOR, json!(TARGET)),
            (READ, linked()),
            (DESCRIPTOR, json!(TARGET)),
            (READ, other),
        ],
        |peer| {
            let mut draft = transfer();
            draft["continuationPrompt"] = json!("Review the release notes");
            for _ in 0..2 {
                assert!(peer.handoff(draft.clone(), || Ok(())).is_err());
            }
        },
    );
}

#[test]
fn invalid_arguments_and_expired_links_never_reach_the_peer() {
    with_peer(
        vec![(DESCRIPTOR, json!(TARGET)), (READ, linked())],
        |peer| {
            let mut extra = transfer();
            extra["environmentId"] = json!(TARGET);
            let mut attachment = transfer();
            attachment["messages"][0]["file"] = json!("private.txt");
            let mut nested = transfer();
            nested["source"]["provider"] = json!("codex");
            let mut invalid_draft = transfer();
            invalid_draft["continuationPrompt"] = Value::Null;
            let mut unsafe_draft = transfer();
            unsafe_draft["continuationPrompt"] = json!("Bearer private");
            for invalid in [extra, attachment, nested, invalid_draft, unsafe_draft] {
                assert!(peer.handoff(invalid, || Ok(())).is_err());
            }
            for (path, value) in [
                (
                    "/source/environmentId",
                    json!("orbit-064474bc-b8d3-519f-a373-a797902b3464"),
                ),
                ("/source/threadId", json!("local")),
                ("/source/handoffId", Value::Null),
                ("/projectId", json!("other")),
                ("/title", json!({})),
                ("/messages/0/role", json!("system")),
                ("/messages/1/text", json!({"file":"private.txt"})),
                ("/messages/1/createdAt", json!("2026-12-29T10:01:00")),
            ] {
                let mut invalid = transfer();
                *invalid.pointer_mut(path).unwrap() = value;
                assert!(peer.handoff(invalid, || Ok(())).is_err(), "{path}");
            }
            assert!(peer.handoff(transfer(), || Err("unlinked".into())).is_err());
            let expires = peer.expires;
            peer.expires = jiff::Timestamp::now();
            assert!(peer.handoff(transfer(), || Ok(())).is_err());
            peer.expires = expires;
            peer.read(ReadTool::Environment, json!({}), || Ok(()))
                .unwrap();
        },
    );
}

#[test]
fn changed_identity_or_unmatched_scope_withholds_all_private_data() {
    let mut replies = vec![(DESCRIPTOR, json!(SOURCE))];
    let mut wrong_target = linked();
    wrong_target["environmentId"] = json!(SOURCE);
    let mut extra = linked();
    extra["handoff"]["other"] = json!(true);
    let mut wrong_source = linked();
    wrong_source["handoff"]["sourceEnvironmentId"] = json!(TARGET);
    let mut wrong_project = linked();
    wrong_project["handoff"]["projectId"] = receipt()["threadId"].clone();
    let missing = json!({"environmentId":TARGET,"label":"Office"});
    let invalid = [wrong_target, missing, extra, wrong_source, wrong_project];
    let attempts = invalid.len() + 1;
    for env in invalid {
        replies.extend([(DESCRIPTOR, json!(TARGET)), (READ, env)]);
    }
    replies.extend([(DESCRIPTOR, json!(TARGET)), (READ, linked())]);
    with_peer(replies, |peer| {
        for _ in 0..attempts {
            assert!(peer.handoff(transfer(), || Ok(())).is_err());
        }
        assert_eq!(
            peer.read(ReadTool::Environment, json!({}), || Ok(()))
                .unwrap(),
            linked()
        );
    });
}

#[test]
fn malformed_import_receipts_are_never_accepted_or_replayed() {
    let mut invalid = Vec::new();
    for (field, value) in [
        ("threadId", json!("local")),
        ("projectId", receipt()["threadId"].clone()),
        ("runId", json!("started")),
        ("created", json!(1)),
        ("extra", Value::Null),
    ] {
        let mut reply = receipt();
        reply[field] = value;
        invalid.push(reply);
    }
    let mut missing = receipt();
    missing.as_object_mut().unwrap().remove("runId");
    invalid.push(missing);
    let attempts = invalid.len();
    let mut replies = Vec::new();
    for data in invalid {
        replies.extend([
            (DESCRIPTOR, json!(TARGET)),
            (READ, linked()),
            (IMPORT, data),
        ]);
    }
    let mut recovered = receipt();
    recovered["created"] = json!(false);
    replies.extend([
        (DESCRIPTOR, json!(TARGET)),
        (READ, linked()),
        (IMPORT, recovered.clone()),
    ]);
    with_peer(replies, |peer| {
        for _ in 0..attempts {
            let error = peer.handoff(transfer(), || Ok(())).unwrap_err();
            assert!(error.contains(TARGET) && error.contains(PROJECT));
            assert!(!error.contains("Private") && !error.contains("private-test-bearer"));
        }
        assert_eq!(peer.handoff(transfer(), || Ok(())).unwrap(), recovered);
    });
}
