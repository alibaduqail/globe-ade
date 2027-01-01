//! Messages as the gateway reads them.
use super::*;

fn text(message: &[u8]) -> (u8, serde_json::Value) {
    let (tag, body) = message.split_first().expect("tag");
    (*tag, serde_json::from_slice(body).expect("json"))
}

#[test]
fn a_touch_is_a_fraction_of_the_screen_kept_inside_it() {
    let (tag, body) = text(&touch(Phase::Begin, 0.25, 1.5));
    assert_eq!(tag, 0x03);
    assert_eq!(body, json!({ "type": "begin", "x": 0.25, "y": 1.0 }));
    assert_eq!(text(&touch(Phase::End, f32::NAN, 0.)).1["x"], json!(0.5));
}

#[test]
fn buttons_and_keys_use_the_names_and_usages_simlock_reads() {
    assert_eq!(
        text(&press(Press::Recents)[0]),
        (0x04, json!({ "button": "app_switcher" }))
    );
    let enter: Vec<_> = press(Press::Enter).iter().map(|m| text(m)).collect();
    assert_eq!(
        enter,
        [
            (0x06, json!({ "type": "down", "usage": 0x28 })),
            (0x06, json!({ "type": "up", "usage": 0x28 })),
        ]
    );
}

#[test]
fn typed_text_becomes_us_keyboard_presses_with_shift_where_needed() {
    let keys: Vec<_> = typed("aB!")
        .expect("typable")
        .iter()
        .map(|m| text(m).1)
        .collect();
    let key = |kind: &str, usage: u8| json!({ "type": kind, "usage": usage });
    assert_eq!(
        keys,
        [
            key("down", 0x04),
            key("up", 0x04),
            key("down", 0xe1),
            key("down", 0x05),
            key("up", 0x05),
            key("up", 0xe1),
            key("down", 0xe1),
            key("down", 0x1e),
            key("up", 0x1e),
            key("up", 0xe1),
        ]
    );
    assert_eq!(usage('0'), Some((0x27, false)));
    assert_eq!(usage('?'), Some((0x38, true)));
    assert_eq!(usage('\''), Some((0x34, false)));
}

#[test]
fn text_a_us_keyboard_cannot_type_is_refused_whole() {
    assert_eq!(typed("café"), Err(UNTYPABLE));
    assert_eq!(typed("tab\there"), Err(UNTYPABLE));
    assert_eq!(typed(""), Err(UNTYPABLE));
    assert_eq!(typed(&"a".repeat(257)), Err(UNTYPABLE));
}

#[test]
fn a_close_says_whether_the_lease_or_only_input_ended() {
    assert!(matches!(
        closed(4001, "expired"),
        Event::Gone("The lease expired.")
    ));
    assert!(matches!(
        closed(4003, "token revoked"),
        Event::Failed(REFUSED)
    ));
    assert!(matches!(
        closed(1013, ""),
        Event::Input(InputState::Off(UNAVAILABLE))
    ));
    assert!(matches!(
        closed(1011, "Worker w1 stopped answering"),
        Event::Input(InputState::Off(LOST))
    ));
}
