use super::*;

const PREPARE: &str = "t3_attachment_prepare_upload";
const DISCARD: &str = "t3_attachment_discard";
const SEND: &str = "t3_thread_send_attachments";

fn notes(thread: &str) -> Value {
    json!({"threadId":thread, "upload":{"type":"file","name":"notes.txt","mimeType":"text/plain","sizeBytes":5}})
}

fn invoke(listener: &Listener, auth: &str, name: &str, args: &Value) -> Value {
    let response = tool_call(listener, auth, name, args).json();
    assert_ne!(response["result"]["isError"], true, "{response}");
    response["result"]["structuredContent"].clone()
}

fn post(listener: &Listener, prepared: &Value, body: &str) -> u16 {
    let path = prepared["relativeUrl"].as_str().unwrap();
    assert!(path.starts_with("/api/attachments/upload/"));
    assert_eq!(
        prepared["uploadUrl"],
        format!("{}{path}", listener.origin())
    );
    http(listener, path, "", Some(("application/octet-stream", body))).status
}

fn begin_notes_upload(listener: &Listener, file: &Value) -> TcpStream {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, listener.port())).unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    write!(
        stream,
        "POST {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Length: 5\r\nExpect: 100-continue\r\n\r\n",
        file["relativeUrl"].as_str().unwrap(),
        listener.port()
    ).unwrap();
    let expected = b"HTTP/1.1 100 Continue\r\n\r\n";
    let mut head = vec![0; expected.len()];
    stream.read_exact(&mut head).unwrap();
    assert_eq!(head.as_slice(), expected);
    stream
}

#[test]
fn outside_attachment_only_first_turn_delivers_exact_bytes_once() {
    let f = Fixture::new();
    let listener = managed(&f, true);
    let operator = login(&listener, true, None);
    let call = |name, args: &Value| invoke(&listener, &operator, name, args);
    let idle = call(
        "t3_thread_launch",
        &json!({
            "projectId":f.shown.id(),"title":"Read the notes","modelSelection":{"instanceId":"claudeAgent","model":"default"}
        }),
    );
    let id = idle["threadId"].as_str().unwrap();
    let metadata = notes(id);
    let prepared = call(PREPARE, &metadata);
    assert!(prepared["expiresAt"].is_number());
    let mut partial = begin_notes_upload(&listener, &prepared);
    partial.write_all(b"he").unwrap();
    partial.shutdown(std::net::Shutdown::Write).unwrap();
    let mut response = String::new();
    partial.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 400"), "{response}");
    assert_eq!(post(&listener, &prepared, "hello"), 204);
    assert_ne!(post(&listener, &prepared, "other"), 204);
    let mut reference = metadata["upload"].clone();
    reference["id"] = prepared["attachmentId"].clone();
    let mut request =
        json!({"threadId":id, "clientRequestId":"delivery", "attachments":[reference]});
    let first = call(SEND, &request);
    assert_eq!(first["threadId"], id);
    assert!(first["messageId"].is_string() && first["runId"].is_string());
    assert_eq!(first, call(SEND, &request));
    let state = call(
        "t3_thread_wait",
        &json!({"threadId":id,"runId":first["runId"]}),
    );
    assert_eq!(state["status"], "completed", "{state}");
    assert_eq!(first, call(SEND, &request));
    let thread = f.engine.thread(id).unwrap();
    let folder = thread.read(|thread| thread.pictures_folder().unwrap());
    let document = thread.record().session.turns()[0].pictures[0].clone();
    assert_eq!(document.document_bytes(&folder).unwrap(), b"hello");
    let read = call("t3_thread_read", &json!({"threadId":id}));
    let replies = json!([prepared, first, state, read]).to_string();
    assert!(!replies.contains(folder.to_str().unwrap()));
    assert!(!replies.contains(&document.file));
    let sent = fs::read_to_string(f.shown.root.join("received")).unwrap();
    assert_eq!(sent.matches(&document.file).count(), 1);
    let denied = |name, args: &Value| {
        assert_eq!(
            tool_call(&listener, &operator, name, args).json()["result"]["isError"],
            true
        );
    };
    denied(DISCARD, &json!({"attachmentId":prepared["attachmentId"]}));
    request["message"] = json!("Changed");
    denied(SEND, &request);
    request["clientRequestId"] = json!("new");
    denied(SEND, &request);
    assert_eq!(thread.record().turn_count(), 1);
}

#[test]
fn outside_attachment_permissions_cover_discovery_post_claim_discard_and_replay() {
    use globe_core::runtime::{InteractionMode, Permissions};

    let f = Fixture::new();
    let id = f.seed(&f.shown, "Notes");
    let other = f.seed(&f.shown, "Other");
    let hidden = f.seed(&f.hidden, "Hidden");
    let listener = managed(&f, true);
    let alice = login(&listener, true, None);
    let bob = login(&listener, true, None);
    let reader = login(&listener, false, None);
    let receiver = login(
        &listener,
        true,
        Some(super::Invitation::Supervised(uuid::Uuid::new_v4())),
    );
    let denied = |auth: &str, name, args: &Value| {
        let response = tool_call(&listener, auth, name, args);
        assert_eq!(
            response.json()["result"]["isError"],
            true,
            "{}",
            response.data
        );
        assert!(!response.data.contains(f.shown.root.to_str().unwrap()));
    };
    let list = |auth: &str| {
        http(
            &listener,
            "/mcp",
            auth,
            Some((JSON, r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#)),
        )
        .data
    };
    let tools = list(&alice);
    for auth in [&reader, &receiver] {
        let restricted = list(auth);
        for name in [PREPARE, DISCARD, SEND] {
            assert!(tools.contains(name) && !restricted.contains(name));
        }
        denied(auth, PREPARE, &notes(&id));
    }
    let prepare = || invoke(&listener, &alice, PREPARE, &notes(&id));
    denied(&alice, PREPARE, &notes(&hidden));
    let mut wrong = notes(&id);
    wrong["upload"]["name"] = json!("../private/file");
    denied(&alice, PREPARE, &wrong);
    let pending = prepare();
    assert_ne!(post(&listener, &pending, "four"), 204);
    let path = pending["relativeUrl"].as_str().unwrap();
    assert_eq!(
        http(&listener, path, &bob, Some(("text/plain", "hello"))).status,
        403
    );
    let discard = json!({"attachmentId":pending["attachmentId"]});
    denied(&bob, DISCARD, &discard);
    denied(&reader, DISCARD, &discard);
    assert_eq!(invoke(&listener, &alice, DISCARD, &discard), json!({}));
    assert_eq!(post(&listener, &pending, "hello"), 403);

    let file = prepare();
    assert_eq!(post(&listener, &file, "hello"), 204);
    let mut reference = notes(&id)["upload"].clone();
    reference["id"] = file["attachmentId"].clone();
    let mut request = json!({"threadId":id, "attachments":[reference], "message":"Read this file"});
    denied(&reader, SEND, &request);
    denied(&bob, SEND, &request);
    let mut altered = request.clone();
    altered["threadId"] = json!(other);
    denied(&alice, SEND, &altered);
    altered = request.clone();
    altered["attachments"][0]["mimeType"] = json!("application/octet-stream");
    denied(&alice, SEND, &altered);
    altered["attachments"] = json!([reference, reference]);
    denied(&alice, SEND, &altered);
    let owner = f.engine.thread(&id).unwrap();
    owner.desk_with(|t| t.record_mut().permissions = Permissions::Bypass);
    denied(&alice, SEND, &request);
    owner.desk_with(|t| t.record_mut().permissions = Permissions::Manual);
    request["clientRequestId"] = json!("notes");
    let delivered = invoke(&listener, &alice, SEND, &request);
    assert_eq!(delivered["threadId"], id);
    denied(&bob, SEND, &request);
    invoke(
        &listener,
        &alice,
        "t3_thread_wait",
        &json!({"threadId":id,"runId":delivered["runId"]}),
    );
    let unused = prepare();
    owner.desk_with(|t| t.record_mut().interaction = InteractionMode::Plan);
    denied(&alice, PREPARE, &notes(&id));
    denied(&alice, SEND, &request);
    assert_eq!(post(&listener, &unused, "hello"), 403);
    owner.desk_with(|t| t.record_mut().interaction = InteractionMode::Default);
    listener.revoke_agents().unwrap();
    assert_eq!(post(&listener, &unused, "hello"), 403);
    assert_eq!(tool_call(&listener, &alice, SEND, &request).status, 401);
}

#[test]
fn outside_attachment_uploads_reserve_capacity_and_stop_during_revocation() {
    let f = Fixture::new();
    let id = f.seed(&f.shown, "Notes");
    let listener = managed(&f, true);
    let auth = login(&listener, true, None);
    let mut full = notes(&id);
    full["upload"]["sizeBytes"] = json!(30 * 1024 * 1024);
    let large = invoke(&listener, &auth, PREPARE, &full);
    assert_eq!(
        tool_call(&listener, &auth, PREPARE, &notes(&id)).json()["result"]["isError"],
        true
    );
    invoke(
        &listener,
        &auth,
        DISCARD,
        &json!({"attachmentId":large["attachmentId"]}),
    );
    for revoke in [false, true] {
        let file = invoke(&listener, &auth, PREPARE, &notes(&id));
        let mut stream = begin_notes_upload(&listener, &file);
        if revoke {
            listener.revoke_agents().unwrap();
        } else {
            invoke(
                &listener,
                &auth,
                DISCARD,
                &json!({"attachmentId":file["attachmentId"]}),
            );
        }
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 403"), "{response}");
    }
    let next = login(&listener, true, None);
    invoke(&listener, &next, PREPARE, &full);
}

#[test]
fn outside_attachment_queue_receipts_stay_with_the_operator() {
    let f = Fixture::new();
    let listener = managed(&f, true);
    let operator = login(&listener, true, None);
    let peer = login(&listener, true, None);
    let call = |name, args: &Value| invoke(&listener, &operator, name, args);
    let launched = call(
        "t3_thread_launch",
        &json!({
            "projectId":f.shown.id(),"title":"Review","message":"question",
            "modelSelection":{"instanceId":"claudeAgent","model":"default"}
        }),
    );
    let id = &launched["threadId"];
    let waiting = call("t3_thread_wait", &json!({"threadId":id}));
    assert_eq!(waiting["status"], "waiting");
    let png =
        base64::Engine::decode(&base64::prelude::BASE64_STANDARD, crate::images::PNG).unwrap();
    let mut file =
        json!({"type":"image","name":"screen.png","mimeType":"image/png","sizeBytes":png.len()});
    let upload = call(PREPARE, &json!({"threadId":id,"upload":file}));
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, listener.port())).unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    write!(
        stream,
        "POST {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Length: {}\r\n\r\n",
        upload["relativeUrl"].as_str().unwrap(),
        listener.port(),
        png.len()
    )
    .unwrap();
    stream.write_all(&png).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 204"), "{response}");
    file["id"] = upload["attachmentId"].clone();
    let request = json!({"threadId":id,"message":"Review the screenshot","attachments":[file],"clientRequestId":"queued"});
    let queued = call(SEND, &request);
    assert_eq!(queued["status"], "queued");
    assert_eq!(call(SEND, &request), queued);
    let cancel = json!({"threadId":id,"action":"cancel","queuedRunId":queued["runId"]});
    let probe = json!({"threadId":id,"runId":queued["runId"],"timeoutMs":0});
    for (tool, args) in [("t3_queue", &cancel), ("t3_thread_wait", &probe)] {
        assert_eq!(
            tool_call(&listener, &peer, tool, args).json()["result"]["isError"],
            true
        );
    }
    assert_eq!(call("t3_thread_wait", &probe)["status"], "queued");
    call("t3_queue", &cancel);
    assert_eq!(call("t3_thread_wait", &probe)["status"], "cancelled");
}
