//! This fixture owns its edit target outside the native profile. Only
//! verify-replay.sh supplies the disposable project and its loopback server.
use super::{Panel, click, setup, until, until_with_context};
use gpui::{Modifiers, TestAppContext, VisualTestContext, px, size};
use std::{
    env, fs,
    path::PathBuf,
    time::{Duration, Instant},
};
use t3_client::Files;

fn visible(w: &mut VisualTestContext, name: &'static str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        w.executor().advance_clock(Duration::from_millis(25));
        w.run_until_parked();
        if w.debug_bounds(name).is_some() {
            return;
        }
        assert!(Instant::now() < deadline, "waiting for {name}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[gpui::test]
#[ignore = "requires the private project made by verify-replay.sh"]
fn concurrent_disk_edits_require_review_before_saving(cx: &mut TestAppContext) {
    let endpoint = env::var("T3_NATIVE_ENDPOINT").unwrap();
    assert!(
        endpoint
            .strip_prefix("http://127.0.0.1:")
            .and_then(|x| x.parse::<u16>().ok())
            .is_some()
    );
    let token = env::var("T3_NATIVE_TOKEN").unwrap();
    let id = env::var("T3_NATIVE_CHANGES_ID").unwrap();
    let root = PathBuf::from(env::var_os("T3_NATIVE_EDIT_FIXTURE").unwrap());
    let path = root.join("save-fixture.txt");
    let before = "\u{feff}Café 🦀\r\nFirst\r\n";
    assert!(root.is_absolute() && root.ends_with("project"));
    assert!(path.symlink_metadata().unwrap().is_file());
    assert_eq!(fs::read_to_string(&path).unwrap(), before);
    cx.executor().allow_parking();
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1180.), px(790.)));
    w.simulate_input("Local message");
    w.simulate_keystrokes("secondary-shift-h");
    w.run_until_parked();
    let server = shell.read_with(w, |s, _| s.server_view().unwrap());
    w.simulate_input(&endpoint);
    click(w, "use-token");
    w.simulate_input(&token);
    click(w, "connect-direct");
    until(&server, w, "a connected file editor", |s| {
        s.config.is_some() && s.shell.is_some()
    });
    let ix = server.read_with(w, |s, _| {
        assert!(
            s.can_edit_files(),
            "Replay must grant conditional file writes"
        );
        s.filtered.iter().position(|t| t.id == id).unwrap()
    });
    let selector = Box::leak(format!("connected-thread-{ix}").into_boxed_str());
    let row = w.debug_bounds(selector).unwrap();
    w.simulate_click(row.center(), Modifiers::default());
    until(&server, w, "active fixture", |s| {
        s.detail.as_ref().is_some_and(|t| t.id == id)
    });
    w.simulate_input("Remote message");
    click(w, "remote-files");
    w.run_until_parked();
    w.simulate_input("save-fixture");
    w.simulate_keystrokes("enter");
    until(&server, w, "filename", |s| {
        matches!(&s.panel,Panel::Files(browser)
        if matches!(browser.ready(),Some(Files::List{paths,..}) if paths==&["save-fixture.txt"]))
    });
    click(w, "remote-file-0");
    until(&server, w, "editable text", |s| {
        matches!(&s.panel,Panel::Files(browser)
        if matches!(browser.ready(),Some(Files::Text(file)) if file.path=="save-fixture.txt"))
    });
    click(w, "remote-file-edit");
    w.run_until_parked();
    assert_eq!(
        server.read_with(w, |s, cx| s.edited_text(cx)).as_deref(),
        Some("Café 🦀\nFirst\n")
    );
    w.simulate_keystrokes("secondary-a");
    w.simulate_input("Café 🦀\nMy update\n");
    visible(w, "remote-file-dirty");

    // Only this simulated external editor knows the local fixture path.
    let external = "\u{feff}Café 🦀\r\nExternal edit\r\n";
    fs::write(&path, external).unwrap();
    w.simulate_keystrokes("secondary-s");
    visible(w, "remote-file-conflict");
    assert_eq!(fs::read_to_string(&path).unwrap(), external);
    click(w, "remote-file-read-latest");
    visible(w, "remote-file-latest");
    click(w, "remote-file-keep-mine");
    visible(w, "remote-file-dirty");
    assert_eq!(fs::read_to_string(&path).unwrap(), external);
    assert_eq!(
        server.read_with(w, |s, cx| s.edited_text(cx)).as_deref(),
        Some("Café 🦀\nMy update\n")
    );
    click(w, "remote-file-save");
    until_with_context(&server, w, "confirmed conditional save", |s, cx| {
        s.file_clean(cx)
    });
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "\u{feff}Café 🦀\r\nMy update\r\n"
    );
    w.simulate_keystrokes("secondary-a");
    w.simulate_input("A second update\n");
    visible(w, "remote-file-dirty");
    w.simulate_keystrokes("secondary-s");
    until_with_context(&server, w, "second save", |s, cx| s.file_clean(cx));
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        "\u{feff}A second update\r\n"
    );
    click(w, "remote-file-done");
    w.run_until_parked();
    server.read_with(w, |s, cx| {
        assert_eq!(s.draft.read(cx).value().as_str(), "Remote message");
        assert!(s.pending.is_none());
    });
    w.simulate_keystrokes("secondary-shift-h");
    w.run_until_parked();
    w.simulate_keystrokes("secondary-a secondary-c");
    assert_eq!(
        w.read_from_clipboard().unwrap().text().as_deref(),
        Some("Local message")
    );
}
