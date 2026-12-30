use super::*;

fn document() -> Value {
    json!({"type":"file","name":"notes.txt","mimeType":"text/plain","sizeBytes":5})
}

fn prepare(server: &Value, upload: &Value) -> Value {
    tool_text(&tool(
        server,
        "t3_attachment_prepare_upload",
        json!({"upload":upload}),
    ))
}

fn active(f: &Fixture, id: &str) {
    until(|| {
        let view = f.json(&["thread", "show", id]);
        view["thread"]["status"] == "running"
            && view["messages"]
                .as_array()
                .unwrap()
                .last()
                .is_some_and(|m| m.to_string().contains(common::HALF))
    });
}

fn server_for(path: PathBuf) -> Value {
    let config: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    config["mcpServers"]["globe"].clone()
}

fn post(ticket: &Value, body: &[u8]) -> std::io::Result<bool> {
    use std::{
        io::{Read, Write},
        net::{Ipv4Addr, TcpStream},
    };
    let url = url::Url::parse(ticket["uploadUrl"].as_str().unwrap()).unwrap();
    assert_eq!(url.scheme(), "http");
    assert_eq!(url.host_str(), Some("127.0.0.1"));
    assert_eq!(url.path(), ticket["relativeUrl"].as_str().unwrap());
    let address = (Ipv4Addr::LOCALHOST, url.port().unwrap()).into();
    let timeout = Duration::from_secs(3);
    let mut stream = TcpStream::connect_timeout(&address, timeout)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    write!(
        stream,
        "POST {} HTTP/1.1\r\nHost: {address}\r\nContent-Length: {}\r\n\r\n",
        url.path(),
        body.len()
    )?;
    stream.write_all(body)?;
    let mut status = [0; 12];
    stream.read_exact(&mut status)?;
    Ok(&status == b"HTTP/1.1 204")
}

#[test]
fn a_mixed_batch_is_claimed_together_and_queued_only_on_its_owned_target() {
    use image::{DynamicImage, ImageFormat};
    use std::io::Cursor;
    let f = Fixture::new();
    let unrelated = f.seed(Permissions::Manual);
    let (_host, _window, server) = batch_session(&f, &["--local", "--share-history"]);
    let launched = tool_text(&tool(
        &server,
        "t3_thread_launch",
        json!({"title":"Check files","message":"Start"}),
    ));
    let target = launched["threadId"].as_str().unwrap();
    active(&f, target);
    let mut pixel = Cursor::new(Vec::new());
    DynamicImage::new_rgb8(1, 1)
        .write_to(&mut pixel, ImageFormat::Png)
        .unwrap();
    let pixel = pixel.into_inner();
    let mut image = json!({"name":"pixel.png","mimeType":"image/png","sizeBytes":pixel.len()});
    let bad = prepare(&server, &image);
    assert!(!post(&bad, &vec![0; pixel.len()]).unwrap());
    let good = prepare(&server, &image);
    image["type"] = json!("image");
    image["id"] = good["attachmentId"].clone();
    let mut file = document();
    let notes = prepare(&server, &file);
    assert!(post(&notes, b"hello").unwrap());
    file["id"] = notes["attachmentId"].clone();

    let send = |thread: &str, second: &Value| {
        tool(
            &server,
            "t3_thread_send_attachments",
            json!({"threadId":thread, "message":"Compare", "attachments":[file,second], "clientRequestId":"pair"}),
        )
    };
    assert_eq!(send(target, &file)["isError"], true);
    assert_eq!(send(target, &image)["isError"], true);
    assert!(post(&good, &pixel).unwrap());
    assert_eq!(send(&unrelated, &image)["isError"], true);
    let queued = tool_text(&send(target, &image));
    assert_eq!(queued["delivery"], "queued");
    assert_eq!(tool_text(&send(target, &image)), queued);
    assert_eq!(f.json(&["thread", "show", target])["thread"]["queued"], 1);
    fs::write(f.project.join("go"), "").unwrap();
    let done = tool_text(&tool(
        &server,
        "t3_thread_wait",
        json!({
            "threadId":target, "runId":queued["runId"], "timeoutMs":10000
        }),
    ));
    assert_eq!(done["status"], "completed");
    assert_eq!(tool_text(&send(target, &image)), queued);
}

#[test]
fn only_the_live_caller_can_discard_or_send_its_uploads() {
    let f = Fixture::new();
    let (_host, _window, server) = batch_session(&f, &["--local", "--share-history"]);
    let parent = f.json(&["thread", "list"])[0]["threadId"]
        .as_str()
        .unwrap()
        .to_owned();
    let created = tool_text(&tool(
        &server,
        "create_threads",
        json!({"threads":[{"prompt":"Second agent"}]}),
    ));
    let other_id = created["threads"][0]["threadId"].as_str().unwrap();
    active(&f, other_id);
    let other = &server_for(f.project.join("first/config"));
    let upload = prepare(&server, &document());
    let discard = |who| {
        tool(
            who,
            "t3_attachment_discard",
            json!({"attachmentId":upload["attachmentId"]}),
        )
    };
    assert_eq!(discard(other)["isError"], true);
    assert_eq!(tool_text(&discard(&server)), json!({}));
    assert!(!matches!(post(&upload, b"hello"), Ok(true)));
    let foreign = prepare(other, &document());
    assert!(post(&foreign, b"hello").unwrap());
    let send = |ticket: &Value| {
        let mut file = document();
        file["id"] = ticket["attachmentId"].clone();
        tool(
            &server,
            "t3_thread_send_attachments",
            json!({"threadId":other_id,"attachments":[file]}),
        )
    };
    assert_eq!(send(&foreign)["isError"], true);
    assert_eq!(
        tool_text(&tool(
            other,
            "t3_attachment_discard",
            json!({"attachmentId":foreign["attachmentId"]})
        )),
        json!({})
    );

    for (name, size) in [
        ("../outside", 5),
        ("notes.txt", 0),
        ("huge", (30 << 20) + 1),
    ] {
        let mut invalid = document();
        invalid["name"] = json!(name);
        invalid["sizeBytes"] = json!(size);
        assert_eq!(
            tool(
                &server,
                "t3_attachment_prepare_upload",
                json!({"upload":invalid})
            )["isError"],
            true
        );
    }
    let staged = prepare(&server, &document());
    assert!(post(&staged, b"hello").unwrap());
    let pending = prepare(&server, &document());
    fs::write(f.home.join("caller/go0"), "").unwrap();
    until(|| f.json(&["thread", "show", &parent])["thread"]["status"] == "completed");
    assert!(!matches!(post(&pending, b"hello"), Ok(true)));
    assert_eq!(send(&staged)["isError"], true);
    f.json(&["thread", "send", &parent, "Continue"]);
    // The replay reuses the first assistant message ID. Check that the
    // new turn can stage its own file before trying the old ticket.
    until(|| f.json(&["thread", "show", &parent])["thread"]["status"] == "running");
    assert!(
        tool_text(&tool(&server, "orchestrator_capabilities", json!({})))["canLaunch"]
            .as_bool()
            .unwrap()
    );
    let fresh = prepare(&server, &document());
    assert!(post(&fresh, b"hello").unwrap());
    assert_eq!(send(&staged)["isError"], true);
    assert_eq!(tool_text(&send(&fresh))["delivery"], "queued");
}

#[test]
fn attachment_only_send_retries_deliver_one_private_copy_to_an_idle_thread() {
    let f = Fixture::new();
    let script = format!(
        r#"#!/bin/sh
set -eu
while [ "$#" -gt 1 ] && [ "$1" != --mcp-config ]; do shift; done
if mkdir parent 2>/dev/null; then
    cat "$2" > parent/config
    {caller}
else
    {recipient}
fi"#,
        caller = common::talker(&f.project.join("parent")),
        recipient = common::replay(
            include_str!("../../../../fixtures/claude-code/text.jsonl"),
            &[]
        ),
    );
    let host = f.host(&script);
    let window = f.window();
    let start = f.json(&[
        "thread",
        "start",
        ".",
        "Caller",
        "--provider",
        "claude",
        "--local",
        "--share-history",
    ]);
    let caller = start["threadId"].as_str().unwrap();
    active(&f, caller);
    let server = &server_for(f.project.join("parent/config"));
    let created = tool_text(&tool(server, "create_threads", json!({"threads":[{}]})));
    let id = created["threads"][0]["threadId"].as_str().unwrap();
    let mut file = document();
    let upload = prepare(server, &file);
    file["id"] = upload["attachmentId"].clone();
    let request = json!({"threadId":id,"clientRequestId":"read-notes","attachments":[file]});
    let send = |args| tool(server, "t3_thread_send_attachments", args);
    assert_eq!(send(request.clone())["isError"], true);
    assert!(post(&upload, b"hello").unwrap());
    let mut wrong = request.clone();
    wrong["attachments"][0]["name"] = json!("renamed.txt");
    assert_eq!(send(wrong)["isError"], true);
    let retry = || tool_text(&send(request.clone()));
    let sent = thread::scope(|scope| {
        let concurrent = scope.spawn(retry);
        let first = retry();
        assert_eq!(concurrent.join().unwrap(), first);
        first
    });
    assert_eq!(sent["threadId"], id);
    assert!(sent["messageId"].is_string());
    assert_eq!(sent["runId"], format!("orbit:{id}:run:0"));
    let waited = tool_text(&tool(
        server,
        "t3_thread_wait",
        json!({"threadId":id,"runId":sent["runId"],"timeoutMs":10000}),
    ));
    assert_eq!(waited["status"], "completed");
    assert_eq!(retry(), sent);
    let mut changed = request.clone();
    changed["message"] = json!("Different message");
    assert_eq!(send(changed)["isError"], true);
    let replacement = prepare(server, &document());
    assert!(post(&replacement, b"other").unwrap());
    let mut conflict = request.clone();
    conflict["attachments"][0]["id"] = replacement["attachmentId"].clone();
    assert_eq!(send(conflict)["isError"], true);
    assert_eq!(
        tool_text(&tool(
            server,
            "t3_attachment_discard",
            json!({"attachmentId":replacement["attachmentId"]})
        )),
        json!({})
    );
    let mut reuse = request.clone();
    reuse["clientRequestId"] = json!("new-send");
    assert_eq!(send(reuse)["isError"], true);

    let wire = fs::read_to_string(f.project.join("received")).unwrap();
    let prompts: Vec<Value> = wire
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|v| v["type"] == "user")
        .collect();
    assert_eq!(prompts.len(), 1);
    let prompt = prompts[0]["message"]["content"].as_str().unwrap();
    let path: PathBuf = serde_json::from_str(
        prompt
            .strip_prefix("Attached file \"notes.txt\": ")
            .unwrap(),
    )
    .unwrap();
    assert!(path.starts_with(&f.data));
    assert_eq!(fs::read(path).unwrap(), b"hello");
    assert!(!wire.contains(upload["relativeUrl"].as_str().unwrap()));

    fs::write(f.project.join("parent/go"), "").unwrap();
    until(|| f.json(&["thread", "show", caller])["thread"]["status"] == "completed");
    drop(window);
    drop(host);
    fs::rename(f.project.join("parent"), f.project.join("previous")).unwrap();
    let _host = f.host(&script);
    let archive = globe_engine::archive::Worker::read_only(f.data.clone());
    let window = globe_engine::engine::Engine::linked(Some(archive));
    window.set_spaces(f.live_spaces());
    window.link(f.window()).unwrap();
    window.load(&f.project, Default::default()).unwrap();
    window.sync();
    f.json(&["thread", "send", caller, "Continue"]);
    active(&f, caller);
    let resumed = server_for(f.project.join("parent/config"));
    assert_eq!(
        tool_text(&tool(&resumed, "t3_thread_send_attachments", request)),
        sent
    );
    let read = tool_text(&tool(&resumed, "t3_thread_read", json!({"threadId":id})));
    assert_eq!(read["thread"]["runCount"], 1);
    assert_eq!(
        fs::read_to_string(f.project.join("received")).unwrap(),
        wire
    );
    window.shutdown();
}
