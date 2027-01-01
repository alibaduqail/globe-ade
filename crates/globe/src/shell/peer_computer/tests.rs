//! Native controls and the real protocol client. The other end of the carrier
//! is a pair of bounded test channels. No host, network or saved profile.

use super::{PeerComputer, actions::Controls, balance::Dial, transcript::Transcript};
use crate::shell::tests::click;
use async_channel::{Receiver, Sender};
use globe_connect::list::Kind;
use globe_host::{
    Carrier,
    connect::{Device, State, Status},
};
use globe_protocol::{ClientMessage, HostMessage};
use gpui::{
    AppContext, ClipboardItem, Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext,
    px, size,
};
use serde_json::{Value, json};
use std::{path::PathBuf, rc::Rc, time::Duration};

mod balance;

/// No saved balancing settings, and no other computer is ever reached.
fn nowhere() -> Dial {
    Dial {
        data: PathBuf::from("/nonexistent/globe-peer-tests"),
        open: Rc::new(|_: &str| -> Carrier { panic!("no other computer is read") }),
    }
}

fn take(hears: &Receiver<String>, operation: &str) -> Value {
    let sent = hears.try_recv().expect("outgoing request");
    let checked = ClientMessage::parse(&sent).expect("valid protocol request");
    let message = serde_json::to_value(checked).expect("request");
    assert_eq!(message["op"], operation);
    message
}

fn membership() -> Status {
    let device = |id: &str, this: bool| Device {
        id: id.into(),
        name: id.into(),
        kind: if this { Kind::Computer } else { Kind::Server },
        this,
        connected: false,
        online: true,
        added_by: None,
        let_in: Vec::new(),
        removing: false,
    };
    Status {
        state: State::On,
        devices: vec![device("local", true), device("studio", false)],
        entries: 2,
        ..Status::default()
    }
}

#[test]
fn only_reachable_approved_computers_and_servers_are_offered() {
    let mut list = membership();
    assert!(PeerComputer::can_open(&list, &list.devices[1]));
    assert!(!PeerComputer::can_open(&list, &list.devices[0]));
    let absent = list.devices[1].clone();
    list.devices[1].kind = Kind::Phone;
    assert!(!PeerComputer::can_open(&list, &list.devices[1]));
    assert!(!PeerComputer::can_open(&list, &absent));
    list.devices[1].kind = Kind::Computer;
    list.devices[1].online = false;
    assert!(!PeerComputer::can_open(&list, &list.devices[1]));
    list.devices[1].connected = true;
    assert!(PeerComputer::can_open(&list, &list.devices[1]));
    list.devices[1].removing = true;
    assert!(!PeerComputer::can_open(&list, &list.devices[1]));
    list.devices[1].removing = false;
    list.state = State::Off;
    assert!(!PeerComputer::can_open(&list, &list.devices[1]));
    list.state = State::On;
    list.devices.push(absent);
    assert!(!PeerComputer::can_open(&list, &list.devices[1]));
}

const DIRECTORY: &str = include_str!("../../../../../fixtures/remote-protocol/thread-list.jsonl");
const REPLY: &str = include_str!("../../../../../fixtures/remote-protocol/stream-reply.jsonl");
const ASK: &str = include_str!("../../../../../fixtures/remote-protocol/permission-allowed.jsonl");

fn fixture(source: &str, kind: &str) -> Value {
    source
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("fixture"))
        .find(|v| v["from"] == "host" && v["message"]["type"] == kind)
        .expect("host frame")["message"]
        .take()
}

struct Desk<'a> {
    peer: Entity<PeerComputer>,
    w: &'a mut VisualTestContext,
    hears: Receiver<String>,
    sends: Sender<String>,
    directory: Value,
    watch: Value,
}

impl<'a> Desk<'a> {
    fn open(cx: &'a mut TestAppContext) -> Self {
        Self::with_features(cx, true)
    }

    fn with_features(cx: &'a mut TestAppContext, changes: bool) -> Self {
        let mut desk = Self::connect(cx, membership(), nowhere(), changes);
        desk.click("peer-row-0");
        desk.thread();
        desk
    }

    /// Signed in and listing the spaces of the computer named `studio`.
    fn connect(cx: &'a mut TestAppContext, list: Status, dial: Dial, changes: bool) -> Self {
        let (outgoing, hears) = async_channel::bounded(12);
        let (sends, incoming) = async_channel::bounded(1);
        let carrier = Carrier {
            outgoing,
            incoming,
            activity: None,
        };
        cx.update(crate::initialize);
        let mut made = None;
        let (_, w) = cx.add_window_view(|window, cx| {
            let peer =
                cx.new(|cx| PeerComputer::new(&list.devices[1], &list, carrier, dial, window, cx));
            made = Some(peer.clone());
            gpui_component::Root::new(peer, window, cx)
        });
        w.update(|window, _| window.activate_window());
        w.simulate_resize(size(px(390.), px(680.)));
        w.run_until_parked();
        let mut desk = Desk {
            peer: made.expect("peer"),
            w,
            hears,
            sends,
            directory: Value::Null,
            watch: Value::Null,
        };
        assert!(desk.hears.is_empty());
        let mut hello = fixture(DIRECTORY, "hello");
        if !changes {
            hello["features"] = json!([]);
        }
        desk.push(hello);
        let start = desk.take("watch_threads");
        desk.directory = start["id"].clone();
        let mut rows = fixture(DIRECTORY, "list");
        rows["watch"] = desk.directory.clone();
        desk.push(rows);
        desk
    }

    fn thread(&mut self) {
        self.click("peer-row-0");
        let selected = self.take("watch_thread");
        assert_eq!(selected["thread"], "thread-1");
        assert!(selected.get("after").is_none());
        self.watch = selected["id"].clone();
    }

    fn click(&mut self, id: &'static str) {
        click(self.w, id);
        self.w.run_until_parked();
    }

    fn push(&mut self, frame: Value) {
        serde_json::from_value::<HostMessage>(frame.clone()).expect("valid host frame");
        self.sends
            .try_send(frame.to_string())
            .expect("live channel");
        self.w.run_until_parked();
    }

    fn watched(&mut self, mut frame: Value) {
        frame["watch"] = self.watch.clone();
        self.push(frame);
    }

    fn take(&self, operation: &str) -> Value {
        take(&self.hears, operation)
    }

    fn ready(&mut self) {
        self.watched(fixture(REPLY, "snapshot"));
        self.watched(fixture(REPLY, "status"));
    }

    fn draft(&self) -> String {
        self.peer.read_with(self.w, |peer, cx| {
            peer.thread
                .as_ref()
                .expect("thread")
                .draft
                .read(cx)
                .value()
                .to_string()
        })
    }

    fn wait(&self) {
        self.w.executor().advance_clock(Duration::from_millis(550));
        self.w.run_until_parked();
    }
}

#[gpui::test]
fn channel_greeting_then_reviewed_follow_up_preserves_newer_text(cx: &mut TestAppContext) {
    let mut desk = Desk::open(cx);
    desk.ready();
    let text = "Look at this\nsecond line";
    desk.w
        .write_to_clipboard(ClipboardItem::new_string(text.into()));
    desk.w.simulate_keystrokes("secondary-v");
    desk.w.run_until_parked();
    assert_eq!(desk.draft(), text);
    assert!(desk.hears.is_empty());
    for (width, height) in [(390., 680.), (1000., 740.)] {
        desk.w.simulate_resize(size(px(width), px(height)));
        desk.w.run_until_parked();
        let send = desk.w.debug_bounds("peer-send").expect("send button");
        let close = desk.w.debug_bounds("peer-close").expect("close button");
        assert!(send.left() >= px(0.) && send.right() <= px(width));
        assert!(close.bottom() <= send.top() && send.bottom() <= px(height));
    }
    desk.click("peer-send");
    assert!(desk.hears.is_empty());
    desk.click("peer-confirm");
    let sent = desk.take("send_prompt");
    assert_eq!(sent["text"], text);
    assert_eq!(sent["thread"], "thread-1");
    assert_eq!(sent["seen"], fixture(REPLY, "status")["status"]["settings"]);
    assert_eq!(sent["settings"], sent["seen"]);
    assert!(desk.hears.is_empty());
    desk.w.update(|w, cx| {
        let draft = desk
            .peer
            .read(cx)
            .thread
            .as_ref()
            .expect("thread")
            .draft
            .clone();
        draft.update(cx, |d, cx| d.set_value("My next message", w, cx));
    });
    desk.push(json!({"type":"reply", "id":sent["id"], "result":{"kind":"started"}}));
    assert_eq!(desk.draft(), "My next message");
    desk.click("peer-send");
    desk.click("peer-confirm");
    let next = desk.take("send_prompt");
    assert_ne!(sent["id"], next["id"]);
    desk.push(json!({"type":"reply", "id":next["id"], "result":{"kind":"queued"}}));
    assert_eq!(desk.draft(), "");
}

#[gpui::test]
fn a_changed_mode_invalidates_a_pressed_send_without_resubmission(cx: &mut TestAppContext) {
    let mut desk = Desk::open(cx);
    desk.ready();
    desk.w.simulate_input("Please inspect the page");
    assert_eq!(desk.draft(), "Please inspect the page");
    desk.click("peer-send");
    let point = desk
        .w
        .debug_bounds("peer-confirm")
        .expect("confirmation")
        .center();
    desk.w
        .simulate_mouse_down(point, MouseButton::Left, Modifiers::default());
    let mut changed = fixture(REPLY, "status");
    changed["status"]["settings"]["permissions"] = json!("bypass");
    desk.watched(changed);
    desk.w
        .simulate_mouse_up(point, MouseButton::Left, Modifiers::default());
    desk.w.run_until_parked();
    assert!(desk.hears.is_empty());
    assert!(desk.w.debug_bounds("peer-confirm").is_none());
    assert_eq!(desk.draft(), "Please inspect the page");
    desk.click("peer-send");
    desk.click("peer-confirm");
    let sent = desk.take("send_prompt");
    assert_eq!(sent["seen"]["permissions"], "bypass");
    desk.sends.close();
    desk.w.run_until_parked();
    desk.w.executor().advance_clock(Duration::from_secs(70));
    desk.w.run_until_parked();
    assert!(desk.hears.is_closed() && desk.hears.is_empty());
    assert!(desk.w.debug_bounds("peer-confirm").is_none());
    desk.click("peer-copy-draft");
    assert_eq!(
        desk.w
            .read_from_clipboard()
            .and_then(|c| c.text())
            .as_deref(),
        Some("Please inspect the page")
    );
}

#[gpui::test]
fn an_old_stop_cannot_end_the_replacement_turn(cx: &mut TestAppContext) {
    let mut desk = Desk::open(cx);
    desk.watched(fixture(ASK, "snapshot"));
    desk.watched(fixture(ASK, "status"));
    let point = desk.w.debug_bounds("peer-stop").expect("stop").center();
    desk.w
        .simulate_mouse_down(point, MouseButton::Left, Modifiers::default());
    desk.watched(
        json!({"type":"changes", "cursor":{"run":"run-b41e","seq":46}, "changes":[
            {"change":"put_turn","turn":{"id":"2","state":"completed"}},
            {"change":"put_turn","turn":{"id":"3","state":"running","prompt":"new"}}
        ]}),
    );
    assert!(desk.w.debug_bounds("peer-review").is_none());
    let mut new_status = fixture(REPLY, "status");
    new_status["status"]["state"] = json!("running");
    desk.watched(new_status);
    desk.w
        .simulate_mouse_up(point, MouseButton::Left, Modifiers::default());
    desk.w.run_until_parked();
    assert!(desk.hears.is_empty());
    desk.click("peer-stop");
    let sent = desk.take("stop");
    assert_eq!(sent["thread"], "thread-1");
    assert_eq!(sent["turn"], "3");
    desk.push(json!({"type":"reply","id":sent["id"],"result":{"kind":"done"}}));
    assert!(desk.w.debug_bounds("peer-stop").is_none());
}

#[gpui::test]
fn only_a_visible_current_permission_takes_one_answer(cx: &mut TestAppContext) {
    let mut desk = Desk::open(cx);
    desk.watched(fixture(ASK, "early_status"));
    assert!(desk.w.debug_bounds("peer-review").is_none());
    desk.watched(fixture(ASK, "snapshot"));
    assert!(desk.w.debug_bounds("peer-review").is_none());
    desk.watched(fixture(ASK, "status"));
    desk.click("peer-review");
    desk.click("peer-allow");
    assert!(desk.hears.is_empty());
    desk.wait();
    let point = desk.w.debug_bounds("peer-allow").expect("allow").center();
    desk.w
        .simulate_mouse_down(point, MouseButton::Left, Modifiers::default());
    let mut next = fixture(ASK, "status");
    next["status"]["requests"][0]["id"] = json!("new-request");
    desk.watched(next);
    desk.w
        .simulate_mouse_up(point, MouseButton::Left, Modifiers::default());
    desk.w.run_until_parked();
    assert!(desk.hears.is_empty());
    assert!(desk.w.debug_bounds("peer-allow").is_none());
    desk.click("peer-review");
    desk.wait();
    desk.click("peer-deny");
    let answer = desk.take("answer");
    assert_eq!(answer["request"], "new-request");
    assert_eq!(answer["answer"], json!({"kind":"deny"}));
    desk.push(json!({"type":"reply","id":answer["id"],"result":{"kind":"done"}}));
    assert!(desk.w.debug_bounds("peer-review").is_none());
    assert!(desk.hears.is_empty());
}

#[gpui::test]
fn stale_watches_cannot_restore_a_request_or_a_draft(cx: &mut TestAppContext) {
    let mut desk = Desk::open(cx);
    desk.ready();
    let first = desk.watch.clone();
    desk.w.simulate_input("This draft belongs here");
    assert_eq!(desk.draft(), "This draft belongs here");
    desk.click("peer-back");
    desk.click("peer-discard");
    let unwatch = desk.take("unwatch");
    assert_eq!(unwatch["watch"], first);
    desk.thread();
    assert_ne!(first, desk.watch);
    desk.ready();
    let mut stale = fixture(ASK, "status");
    stale["watch"] = first;
    desk.push(stale);
    assert!(desk.w.debug_bounds("peer-review").is_none());
    assert_eq!(desk.draft(), "");
    desk.w.simulate_keystrokes("secondary-z");
    desk.w.run_until_parked();
    assert_eq!(desk.draft(), "");
    desk.push(json!({"type":"remove_space","watch":desk.directory,"space":"space-1"}));
    assert!(desk.w.debug_bounds("peer-composer").is_none());
    assert_eq!(desk.take("unwatch")["watch"], desk.watch);
}

#[gpui::test]
fn revoked_membership_closes_both_ends_and_erases_the_view(cx: &mut TestAppContext) {
    let mut desk = Desk::open(cx);
    desk.ready();
    let mut status = membership();
    status.devices[0].id = "different membership".into();
    desk.peer
        .update(desk.w, |view, cx| view.report(&status, cx));
    desk.w.run_until_parked();
    assert!(desk.hears.is_closed() && desk.sends.is_closed());
    assert!(desk.w.debug_bounds("peer-computer").is_none());
    assert!(desk.hears.is_empty());
}

#[test]
fn hidden_oversized_and_non_permission_requests_are_never_approvable() {
    use super::actions::Request;
    let mut fixture = fixture(ASK, "status")["status"].take();
    for input in ["x".repeat(5000), "hidden\u{202e}operation".into()] {
        fixture["requests"][0]["input"] = json!({"command":input});
        let controls = Controls::from(
            serde_json::from_value::<globe_protocol::Status>(fixture.clone()).expect("status"),
        );
        assert!(matches!(controls.request, Some(Request::Elsewhere(_))));
    }
    fixture["requests"][0] =
        json!({"id":"form","deny_text":"sent","kind":"question","questions":[]});
    let controls =
        Controls::from(serde_json::from_value::<globe_protocol::Status>(fixture).expect("status"));
    assert!(matches!(controls.request, Some(Request::Elsewhere(_))));
}

#[test]
fn streamed_text_and_older_pages_keep_their_turn_and_full_markdown() {
    let snapshot = fixture(REPLY, "snapshot");
    let turns = serde_json::from_value(snapshot["turns"].clone()).expect("turns");
    let mut transcript = Transcript::new(turns).expect("snapshot");
    let earlier = json!([{"id":"0","state":"completed","prompt":"Older","items":[]}]);
    transcript
        .prepend(serde_json::from_value(earlier).expect("page"))
        .expect("older");
    let changes = json!([
        {"change":"put_item","turn":"1","item":{"id":"2","kind":"text","state":"streaming","text":"**Hello"}},
        {"change":"append","turn":"1","item":"2","text":" there**"}
    ]);
    transcript
        .apply(serde_json::from_value(changes).expect("changes"))
        .expect("applied");
    assert_eq!(transcript.block(0).expect("older").text, "Older");
    assert_eq!(
        transcript.block(1).expect("prompt").text,
        "Where is the theme set?"
    );
    assert_eq!(transcript.block(3).expect("reply").text, "**Hello there**");
    let broken = json!([{"change":"append","turn":"gone","item":"2","text":"bad"}]);
    assert!(
        transcript
            .apply(serde_json::from_value(broken).expect("change"))
            .is_err()
    );
}

#[gpui::test]
fn optional_changes_require_the_remote_capability(cx: &mut TestAppContext) {
    let mut desk = Desk::with_features(cx, false);
    desk.ready();
    assert!(desk.w.debug_bounds("peer-changes").is_none());
    assert!(desk.w.debug_bounds("peer-send").is_some());
    assert!(desk.hears.is_empty());
    desk.click("peer-close");
    assert!(desk.hears.is_closed() && desk.sends.is_closed());
}

#[gpui::test]
fn changes_send_only_opaque_ids_and_reject_late_diffs(cx: &mut TestAppContext) {
    let mut desk = Desk::open(cx);
    desk.ready();
    desk.click("peer-changes");
    let list = desk.take("list_changes");
    assert_eq!(list["thread"], "thread-1");
    desk.push(json!({
        "type":"reply","id":list["id"],"result":{"kind":"change_list","total":1,"files":[
            {"id":"opaque","path":"../../not-a-local-file","area":"working","kind":"modified"}
        ]}
    }));
    desk.click("peer-file-0");
    let read = desk.take("read_change");
    assert_eq!(read["change"], "opaque");
    assert_eq!(read["thread"], "thread-1");
    assert!(!read.to_string().contains("not-a-local-file"));
    desk.click("peer-back");
    let patch = "diff --git a/a b/a\n@@ -1 +1 @@\n-old\n+new\n";
    let diff =
        |id: &Value| json!({"type":"reply","id":id,"result":{"kind":"change_diff","diff":patch}});
    desk.push(diff(&read["id"]));
    assert!(desk.w.debug_bounds("peer-copy-patch").is_none());
    desk.click("peer-file-0");
    let next = desk.take("read_change");
    assert_ne!(read["id"], next["id"]);
    desk.push(diff(&next["id"]));
    desk.click("peer-copy-patch");
    assert_eq!(
        desk.w
            .read_from_clipboard()
            .and_then(|c| c.text())
            .as_deref(),
        Some(patch)
    );
    desk.click("peer-back");
    desk.click("peer-back");
    assert!(desk.w.debug_bounds("peer-composer").is_some());
    assert!(desk.hears.is_empty());
}

#[gpui::test]
fn load_earlier_keeps_the_watch_and_copy_preserves_markdown(cx: &mut TestAppContext) {
    let mut desk = Desk::open(cx);
    let mut snapshot = fixture(REPLY, "snapshot");
    snapshot["turns"][0]["id"] = json!("2");
    snapshot["earlier"] = json!(true);
    desk.watched(snapshot);
    desk.watched(fixture(REPLY, "status"));
    desk.click("peer-earlier");
    let older = desk.take("load_earlier");
    assert_eq!(older["before"], "2");
    assert_eq!(older["thread"], "thread-1");
    desk.push(json!({
        "type":"reply","id":older["id"],"result":{"kind":"earlier_turns","earlier":false,"turns":[
            {"id":"1","state":"completed","prompt":"Earlier message","items":[]}
        ]}
    }));
    assert!(desk.w.debug_bounds("peer-earlier").is_none());
    desk.click("peer-copy-2");
    assert_eq!(
        desk.w
            .read_from_clipboard()
            .and_then(|c| c.text())
            .as_deref(),
        Some("The theme is set in `theme.rs`.")
    );
    assert!(desk.hears.is_empty());
}

#[gpui::test]
fn an_approval_is_once_and_never_a_session_grant(cx: &mut TestAppContext) {
    let mut desk = Desk::open(cx);
    desk.watched(fixture(ASK, "snapshot"));
    let mut status = fixture(ASK, "status");
    status["status"]["allowed_for_session"] = json!(true);
    desk.watched(status);
    assert!(desk.w.debug_bounds("peer-review").is_none());
    assert!(desk.w.debug_bounds("peer-stop").is_some());
    desk.watched(fixture(ASK, "status"));
    desk.click("peer-review");
    desk.wait();
    desk.click("peer-allow");
    let sent = desk.take("answer");
    assert_eq!(sent["request"], "request-1");
    assert_eq!(sent["answer"], json!({"kind":"allow"}));
    assert!(desk.w.debug_bounds("peer-allow").is_none());
    assert!(desk.hears.is_empty());
}

#[gpui::test]
fn a_status_push_does_not_confirm_an_unacknowledged_follow_up(cx: &mut TestAppContext) {
    let mut desk = Desk::open(cx);
    desk.ready();
    desk.w.simulate_input("Keep this text");
    desk.click("peer-send");
    desk.click("peer-confirm");
    let sent = desk.take("send_prompt");
    for _ in 0..11 {
        desk.w.executor().advance_clock(Duration::from_secs(5));
        desk.w.run_until_parked();
        let ping = desk.take("ping");
        desk.push(json!({"type":"reply","id":ping["id"],"result":{"kind":"done"}}));
        desk.watched(fixture(REPLY, "status"));
    }
    assert_eq!(desk.draft(), sent["text"].as_str().expect("text"));
    desk.w.executor().advance_clock(Duration::from_secs(6));
    desk.w.run_until_parked();
    assert!(desk.w.debug_bounds("peer-copy-draft").is_some());
    assert!(desk.hears.is_closed() && desk.hears.is_empty());
}

#[gpui::test]
fn a_window_switch_closes_permission_review_and_escape_cancels_the_link(cx: &mut TestAppContext) {
    let mut desk = Desk::open(cx);
    desk.watched(fixture(ASK, "snapshot"));
    desk.watched(fixture(ASK, "status"));
    desk.click("peer-review");
    desk.wait();
    desk.w.deactivate_window();
    desk.w.update(|window, _| window.activate_window());
    desk.w.run_until_parked();
    assert!(desk.w.debug_bounds("peer-allow").is_none());
    assert!(desk.w.debug_bounds("peer-review").is_some());
    desk.w.simulate_keystrokes("escape");
    desk.w.run_until_parked();
    assert!(desk.hears.is_closed() && desk.sends.is_closed());
    assert!(desk.hears.is_empty());
}

#[gpui::test]
fn local_files_and_oversized_pastes_stay_out_of_the_remote_draft(cx: &mut TestAppContext) {
    use gpui::{ClipboardEntry, ClipboardString, ExternalPaths};
    let mut desk = Desk::open(cx);
    desk.ready();
    desk.w.simulate_input("Keep me");
    desk.w.write_to_clipboard(ClipboardItem {
        entries: vec![
            ClipboardEntry::ExternalPaths(ExternalPaths(
                [std::path::PathBuf::from("/fixture/private")]
                    .into_iter()
                    .collect(),
            )),
            ClipboardEntry::String(ClipboardString::new("/fixture/private".into())),
        ],
    });
    desk.w.simulate_keystrokes("secondary-v");
    assert_eq!(desk.draft(), "Keep me");
    desk.w.write_to_clipboard(ClipboardItem::new_string(
        "x".repeat(globe_protocol::limits::PROMPT_BYTES + 1),
    ));
    desk.w.simulate_keystrokes("secondary-v");
    assert_eq!(desk.draft(), "Keep me");
    assert!(desk.hears.is_empty());
}

#[gpui::test]
fn losing_reachability_keeps_only_the_local_draft_until_revocation(cx: &mut TestAppContext) {
    let mut desk = Desk::open(cx);
    desk.ready();
    desk.w.simulate_input("Local draft");
    let mut status = membership();
    status.devices[1].online = false;
    desk.peer
        .update(desk.w, |view, cx| view.report(&status, cx));
    desk.w.run_until_parked();
    assert!(desk.hears.is_closed() && desk.sends.is_closed());
    assert!(desk.w.debug_bounds("peer-composer").is_none());
    desk.click("peer-copy-draft");
    assert_eq!(
        desk.w
            .read_from_clipboard()
            .and_then(|c| c.text())
            .as_deref(),
        Some("Local draft")
    );
    status.devices[1].online = true;
    desk.peer
        .update(desk.w, |view, cx| view.report(&status, cx));
    desk.w.run_until_parked();
    assert!(desk.w.debug_bounds("peer-copy-draft").is_some());
    assert!(desk.hears.is_empty());
    status.devices[1].removing = true;
    desk.peer
        .update(desk.w, |view, cx| view.report(&status, cx));
    desk.w.run_until_parked();
    assert!(desk.w.debug_bounds("peer-computer").is_none());
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "renders synthetic peer views to PEER_PICTURES"]
fn native_windows() {
    use gpui::{AnyWindowHandle, HeadlessAppContext};
    use std::{path::PathBuf, sync::Arc};

    let folder = PathBuf::from(std::env::var_os("PEER_PICTURES").expect("output folder"));
    std::fs::create_dir_all(&folder).expect("create output folder");
    let mut app = HeadlessAppContext::with_platform(
        Arc::new(gpui_platform_apple::AppleTextSystem::new()),
        Arc::new(()),
        gpui_platform::current_headless_renderer,
    );
    app.allow_parking();
    app.update(crate::initialize);
    app.update(|cx| cx.set_reduce_motion(true));
    for (name, width, height) in [("narrow", 390., 680.), ("wide", 1180., 760.)] {
        let (outgoing, hears) = async_channel::bounded(8);
        let (sends, incoming) = async_channel::bounded(8);
        let carrier = Carrier {
            outgoing,
            incoming,
            activity: None,
        };
        let status = membership();
        let mut made = None;
        let window = app.open_window(size(px(width), px(height)), |window, cx| {
            let peer = cx.new(|cx| {
                PeerComputer::new(&status.devices[1], &status, carrier, nowhere(), window, cx)
            });
            made = Some(peer.clone());
            cx.new(|cx| gpui_component::Root::new(peer, window, cx))
        });
        let window: AnyWindowHandle = window.expect("test window").into();
        let peer = made.expect("view");
        let take = || {
            ClientMessage::parse(&hears.try_recv().expect("client frame"))
                .expect("message")
                .id
        };
        let draw = |app: &mut HeadlessAppContext, page: &str| {
            for _ in 0..4 {
                app.advance_clock(Duration::from_millis(24));
                app.update_window(window, |_, w, cx| w.simulate_next_frame(cx))
                    .expect("frame");
                app.run_until_parked();
            }
            app.capture_screenshot(window)
                .expect("picture")
                .save(folder.join(format!("peer-{name}-{page}.png")))
                .expect("save picture");
        };
        sends
            .try_send(fixture(DIRECTORY, "hello").to_string())
            .expect("hello");
        app.run_until_parked();
        let mut rows = fixture(DIRECTORY, "list");
        rows["watch"] = json!(take());
        sends.try_send(rows.to_string()).expect("list");
        app.run_until_parked();
        let open = |app: &mut HeadlessAppContext, place| {
            app.update_window(window, |_, w, cx| {
                peer.update(cx, |peer, cx| peer.select(&place, w, cx))
            })
            .expect("navigate");
            app.run_until_parked();
        };
        open(
            &mut app,
            super::Place::Space("space-1".to_owned().try_into().expect("space")),
        );
        draw(&mut app, "threads");
        app.update_window(window, |_, w, cx| {
            peer.update(cx, |peer, cx| {
                peer.new_thread(&(cx.entity_id(), "space-1".into()), w, cx);
                assert!(peer.launch.is_some());
            });
        })
        .expect("open the computer picker");
        draw(&mut app, "start");
        app.update_window(window, |_, w, cx| {
            peer.update(cx, |peer, cx| peer.back(w, cx));
        })
        .expect("leave the computer picker");
        open(
            &mut app,
            super::Place::Thread("thread-1".to_owned().try_into().expect("thread")),
        );
        let watch = take();
        for (source, page) in [(REPLY, "conversation"), (ASK, "request")] {
            for kind in ["snapshot", "status"] {
                let mut frame = fixture(source, kind);
                frame["watch"] = json!(watch);
                sends.try_send(frame.to_string()).expect("thread");
            }
            app.run_until_parked();
            draw(&mut app, page);
        }
        app.update_window(window, |_, w, _| w.remove_window())
            .expect("close test window");
    }
}
