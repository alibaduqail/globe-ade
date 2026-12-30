use super::{Panel, Shell, TakeSnapshot};
use crate::shell::tests::{click, setup};
use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
use std::{io::Cursor, path::Path};

const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

fn fixture<'a>(
    cx: &'a mut TestAppContext,
    root: &Path,
) -> (
    Entity<Shell>,
    &'a mut VisualTestContext,
    async_channel::Sender<Vec<u8>>,
) {
    cx.executor().allow_parking();
    let project = root.join("Fixture");
    std::fs::create_dir(&project).unwrap();
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1280.), px(800.)));
    w.update(|window, cx| {
        cx.set_reduce_motion(true);
        shell.update(cx, |s, cx| {
            s.preferences = Some(root.join("spaces.json"));
            s.use_storage(root.to_owned(), window, cx);
            s.open_folders(vec![project], window, cx);
        });
    });
    w.run_until_parked();
    assert!(w.debug_bounds("snapshot-button").is_none());
    w.dispatch_action(TakeSnapshot);
    w.run_until_parked();
    click(w, "snapshots-enabled");
    w.run_until_parked();
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    let (send, events) = async_channel::bounded(4);
    shell.update(w, |s, _| s.snapshots.bridge.fixture = Some(events));
    (shell, w, send)
}

fn window() -> serde_json::Value {
    serde_json::json!({"key":KEY,"app":"Notes","title":"Spec","width":16,"height":8})
}

fn windows() -> Vec<u8> {
    format!(
        "{}\n",
        serde_json::json!({"status":"windows","windows":[window()]})
    )
    .into_bytes()
}

fn image() -> Vec<u8> {
    let mut data = format!(
        "{}\n",
        serde_json::json!({
            "status":"image","window":window(),"text":"unexpected text"
        })
    )
    .into_bytes();
    let mut pixels = Cursor::new(Vec::new());
    image::RgbImage::new(16, 8)
        .write_to(&mut pixels, image::ImageFormat::Png)
        .unwrap();
    data.extend(pixels.into_inner());
    data
}

fn select_window(w: &mut VisualTestContext, send: &async_channel::Sender<Vec<u8>>) {
    send.try_send(windows()).unwrap();
    click(w, "snapshot-button");
    w.run_until_parked();
    assert!(w.debug_bounds("palette").is_some());
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    assert!(w.debug_bounds("snapshot-status").is_some());
}

#[gpui::test]
fn opt_in_picker_attaches_one_removable_image_and_never_submits(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let (shell, w, send) = fixture(cx, root.path());
    w.simulate_input("Check this");
    select_window(w, &send);
    send.try_send(image()).unwrap();
    w.run_until_parked();
    shell.read_with(w, |s, cx| {
        let chat = s.open_now().upgrade().unwrap();
        let draft = chat.read(cx).stash_draft(cx).unwrap();
        assert_eq!(draft.text, "Check this\n\nWindow snapshot · Notes — Spec");
        assert_eq!(draft.pictures.len(), 1);
        assert_eq!((draft.pictures[0].width, draft.pictures[0].height), (16, 8));
        assert!(
            s.engine
                .thread(chat.read(cx).id())
                .unwrap()
                .record()
                .session
                .turns()
                .is_empty()
        );
    });
    click(w, "picture-remove-0");
    w.run_until_parked();
    assert!(w.debug_bounds("picture-remove-0").is_none());
}

#[gpui::test]
fn screen_denial_and_mismatched_window_leave_the_draft_editable(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let (shell, w, send) = fixture(cx, root.path());
    w.simulate_input("First");
    send.try_send(b"{\"status\":\"error\",\"code\":\"screenPermission\"}\n".to_vec())
        .unwrap();
    click(w, "snapshot-button");
    w.run_until_parked();
    assert!(w.debug_bounds("snapshot-settings").is_some());
    click(w, "snapshot-dismiss");
    w.simulate_input(" draft");
    select_window(w, &send);
    let mut stale = image();
    let at = stale
        .windows(KEY.len())
        .position(|bytes| bytes == KEY.as_bytes())
        .unwrap();
    stale[at] = b'B';
    send.try_send(stale).unwrap();
    w.run_until_parked();
    assert!(w.debug_bounds("snapshot-settings").is_some());
    shell.read_with(w, |s, cx| {
        let chat = s.open_now().upgrade().unwrap();
        assert_eq!(chat.read(cx).stash_draft(cx).unwrap(), "First draft".into());
    });
}

#[gpui::test]
fn a_late_capture_cannot_follow_the_user_to_another_thread(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let (shell, w, send) = fixture(cx, root.path());
    w.simulate_input("Original");
    let original = shell.read_with(w, |s, _| s.open_now().upgrade().unwrap());
    select_window(w, &send);
    // NewThread in the all-projects inbox opens the project chooser.
    w.update(|window, cx| shell.update(cx, |s, cx| s.new_in_project(window, cx)));
    w.run_until_parked();
    assert_ne!(
        shell.read_with(w, |s, _| s.open_now().upgrade().unwrap()),
        original
    );
    send.try_send(image()).unwrap();
    w.run_until_parked();
    shell.read_with(w, |s, cx| {
        let new = s.open_now().upgrade().unwrap();
        assert_ne!(new, original);
        assert!(new.read(cx).stash_draft(cx).unwrap().is_blank());
        assert_eq!(
            original.read(cx).stash_draft(cx).unwrap(),
            "Original".into()
        );
    });
}

#[gpui::test]
fn cancellation_and_concurrent_edits_keep_newer_work_and_discard_pixels(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let (shell, w, send) = fixture(cx, root.path());
    w.simulate_input("Keep");
    select_window(w, &send);
    click(w, "snapshot-dismiss");
    w.run_until_parked();
    assert!(w.debug_bounds("snapshot-status").is_none());
    select_window(w, &send);
    w.simulate_input(" typing");
    send.try_send(image()).unwrap();
    w.run_until_parked();
    let chat = shell.read_with(w, |s, _| s.open_now().upgrade().unwrap());
    let folder = shell.read_with(w, |s, cx| {
        let chat = chat.read(cx);
        assert_eq!(chat.stash_draft(cx).unwrap(), "Keep typing".into());
        s.engine
            .thread(chat.id())
            .unwrap()
            .read(globe_engine::thread::Thread::pictures_folder)
            .unwrap()
    });
    chat.read_with(w, |chat, _| chat.drain());
    assert!(!folder.exists() || folder.read_dir().unwrap().next().is_none());
}

#[gpui::test]
fn app_text_requires_separate_opt_in_and_capture_can_be_disabled(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let (shell, w, send) = fixture(cx, root.path());
    let access = b"{\"status\":\"access\",\"screen\":true,\"accessibility\":false}\n";
    send.try_send(access.to_vec()).unwrap();
    w.update(|window, cx| shell.update(cx, |s, cx| s.open_panel(Panel::Snapshots, window, cx)));
    w.run_until_parked();
    assert!(w.debug_bounds("snapshot-access-text").is_none());
    send.try_send(access.to_vec()).unwrap();
    click(w, "snapshot-text");
    w.run_until_parked();
    assert!(w.debug_bounds("snapshot-access-text").is_some());
    click(w, "snapshot-name");
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    send.try_send(image()).unwrap();
    w.update(|window, cx| shell.update(cx, |s, cx| s.begin_snapshot(Some(KEY.into()), window, cx)));
    w.run_until_parked();
    shell.read_with(w, |s, cx| {
        let chat = s.open_now().upgrade().unwrap();
        let draft = chat.read(cx).stash_draft(cx).unwrap();
        assert_eq!(draft.text, "App text\n> unexpected text");
        assert_eq!(draft.pictures.len(), 1);
    });
    send.try_send(access.to_vec()).unwrap();
    w.update(|window, cx| shell.update(cx, |s, cx| s.open_panel(Panel::Snapshots, window, cx)));
    w.run_until_parked();
    click(w, "snapshots-enabled");
    w.simulate_keystrokes("escape");
    w.run_until_parked();
    assert!(w.debug_bounds("snapshot-button").is_none());
    let saved = std::fs::read(root.path().join("snapshots.json")).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&saved).unwrap()["enabled"],
        false
    );
}
