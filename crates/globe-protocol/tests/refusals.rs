//! What the host refuses, what an older app survives, and what never prints.

use globe_protocol::{Body, Change, ClientMessage, ErrorCode, HostMessage, Response, Side, limits};
use serde_json::{Value, json};

const ID: &str = "00000000-0000-4000-8000-000000000001";
const CODE: &str = "ABCD2345EFGH";
const KEY: &str = "example-device-key-not-real";

fn refused(message: &Value) -> ErrorCode {
    let rejected = ClientMessage::parse(&message.to_string()).expect_err("refused");
    rejected.code
}

fn message(op: &str, fields: Value) -> Value {
    let mut message = json!({"id": ID, "op": op});
    let (Value::Object(all), Value::Object(fields)) = (&mut message, fields) else {
        panic!("objects");
    };
    all.extend(fields);
    message
}

fn settings(model: &str) -> Value {
    json!({"model": {"provider": "claude", "id": model}, "permissions": "manual"})
}

fn prompt(text: &str, model: &str) -> Value {
    message(
        "send_prompt",
        json!({"thread": "t", "text": text, "settings": settings(model), "seen": settings(model)}),
    )
}

#[test]
fn a_broken_message_is_refused_with_the_right_code() {
    let pair = |code: &str, name: &str| {
        message("pair", json!({"protocol": 1, "code": code, "name": name}))
    };
    let answer = |answer: Value| {
        message(
            "answer",
            json!({"thread": "t", "request": "r", "answer": answer}),
        )
    };
    let title = |title: &str| message("rename", json!({"thread": "t", "title": title}));
    let watch = message(
        "watch_thread",
        json!({"thread": "t", "after": {"run": "r", "seq": limits::MAX_SEQ + 1}}),
    );
    for broken in [
        json!([1, 2]),
        json!({"id": ID}),
        json!({"op": "ping"}),
        json!({"id": "1", "op": "ping"}),
        message("stop", json!({"thread": "t"})),
        message("mark_read", json!({"thread": ""})),
        message(
            "mark_read",
            json!({"thread": "t".repeat(limits::ID_BYTES + 1)}),
        ),
        pair("ABCD", "phone"),
        pair("ABCD2345EFG0", "phone"),
        pair(CODE, "  "),
        pair(CODE, &"x".repeat(limits::DEVICE_NAME_CHARS + 1)),
        title("  "),
        title("two\nlines"),
        title(&"x".repeat(limits::TITLE_CHARS + 1)),
        message("set_pinned", json!({"thread": "t"})),
        message("remove_queued", json!({"thread": "t", "entry": ""})),
        message("read_change", json!({"thread": "t", "change": ""})),
        message("watch_posts", json!({"space": ""})),
        message("post", json!({"space": "s", "text": "  "})),
        message("set_username", json!({"username": "two\nlines"})),
        message(
            "set_username",
            json!({"username": "x".repeat(limits::USERNAME_CHARS + 1)}),
        ),
        prompt("  \n", "opus"),
        prompt("go", "--dangerously"),
        prompt("go", "opus 4"),
        answer(json!({"kind": "choices", "choices": []})),
        answer(json!({"kind": "choices", "choices": [[]]})),
        watch,
    ] {
        assert_eq!(refused(&broken), ErrorCode::InvalidMessage, "{broken}");
    }
    let not_json = ClientMessage::parse("{").expect_err("refused");
    assert_eq!(
        (not_json.id, not_json.code),
        (None, ErrorCode::InvalidMessage)
    );
}

#[test]
fn size_limits_say_too_large() {
    let post = |size| message("post", json!({"space": "s", "text": "x".repeat(size)}));
    assert!(ClientMessage::parse(&post(limits::POST_BYTES).to_string()).is_ok());
    assert_eq!(refused(&post(limits::POST_BYTES + 1)), ErrorCode::TooLarge);
    let long = "x".repeat(limits::PROMPT_BYTES + 1);
    assert_eq!(refused(&prompt(&long, "opus")), ErrorCode::TooLarge);
    let denial =
        json!({"thread": "t", "request": "r", "answer": {"kind": "deny", "message": long}});
    assert_eq!(refused(&message("answer", denial)), ErrorCode::TooLarge);
    let huge = "x".repeat(limits::CLIENT_MESSAGE_BYTES);
    let huge = message("ping", json!({"padding": huge}));
    assert_eq!(refused(&huge), ErrorCode::TooLarge);
    assert!(
        ClientMessage::parse(&prompt(&"x".repeat(limits::PROMPT_BYTES), "opus").to_string())
            .is_ok()
    );
}

#[test]
fn a_refusal_names_the_message_when_it_can() {
    let unknown = ClientMessage::parse(&message("reboot", json!({})).to_string());
    let reply = unknown.expect_err("refused").into_message();
    let HostMessage::Reply {
        id,
        body: Body::Error(error),
    } = reply
    else {
        panic!("{reply:?}");
    };
    assert_eq!((id.as_str(), error.code), (ID, ErrorCode::UnknownOperation));

    let unreadable = ClientMessage::parse("nonsense").expect_err("refused");
    assert!(matches!(
        unreadable.into_message(),
        HostMessage::Error { .. }
    ));
}

#[test]
fn the_version_is_checked_before_anything_a_newer_app_may_have_changed() {
    for (version, update) in [(0, Side::App), (2, Side::Computer)] {
        for op in ["pair", "sign_in"] {
            let newer = message(op, json!({"protocol": version, "proof": {"shape": "new"}}));
            assert_eq!(refused(&newer), ErrorCode::VersionMismatch { update });
        }
    }
}

#[test]
fn desktop_modes_are_display_only_even_for_a_newer_client() {
    for mode in ["plan", "edits"] {
        for target in ["settings", "seen"] {
            let mut asked = prompt("Go on", "opus");
            asked[target]["permissions"] = json!(mode);
            assert_eq!(refused(&asked), ErrorCode::InvalidMessage);
            let plain = prompt("Go on", "opus");
            let mut extra = plain.clone();
            extra[target]["desktop_mode"] = json!(mode);
            let parsed = ClientMessage::parse(&extra.to_string()).expect("ignored detail");
            assert_eq!(serde_json::to_value(parsed).expect("a prompt"), plain);
        }
    }
}

#[test]
fn fields_and_pushes_from_a_newer_side_are_ignored() {
    let mut extra = prompt("go", "opus");
    extra["priority"] = json!("high");
    extra["settings"]["sandbox"] = json!(true);
    assert!(ClientMessage::parse(&extra.to_string()).is_ok());

    let push: HostMessage =
        serde_json::from_value(json!({"type": "banner", "watch": ID, "text": "hi"}))
            .expect("an unknown push");
    assert!(matches!(push, HostMessage::Unknown));
    let changes: HostMessage = serde_json::from_value(json!({
        "type": "changes", "watch": ID, "cursor": {"run": "r", "seq": 1}, "extra": 1,
        "changes": [{"change": "move_item", "turn": "1"}]
    }))
    .expect("an unknown change");
    let HostMessage::Changes { changes, .. } = changes else {
        panic!("{changes:?}");
    };
    assert_eq!(changes, [Change::Unknown]);
    let reply: HostMessage = serde_json::from_value(json!({
        "type": "reply", "id": ID, "error": {"code": "moon_phase", "message": "Wait."}
    }))
    .expect("an unknown code");
    let HostMessage::Reply {
        body: Body::Error(error),
        ..
    } = reply
    else {
        panic!("{reply:?}");
    };
    assert_eq!(
        (error.code, error.message.as_str()),
        (ErrorCode::Unknown, "Wait.")
    );
}

#[test]
fn codes_and_keys_never_print() {
    let pair = message(
        "pair",
        json!({"protocol": 1, "code": CODE, "name": "phone"}),
    );
    let sign_in = message("sign_in", json!({"protocol": 1, "device": "d", "key": KEY}));
    let paired: Response =
        serde_json::from_value(json!({"kind": "paired", "device": "d", "key": KEY}))
            .expect("reply");
    let mut printed = format!("{paired:?}");
    for message in [pair, sign_in] {
        let read = ClientMessage::parse(&message.to_string()).expect("valid");
        printed.push_str(&format!("{read:?}"));
    }
    assert!(printed.contains("PairingCode(hidden)"), "{printed}");
    assert!(printed.contains("DeviceKey(hidden)"), "{printed}");
    assert!(
        !printed.contains(CODE) && !printed.contains(KEY),
        "{printed}"
    );
}
