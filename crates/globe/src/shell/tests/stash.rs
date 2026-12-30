use super::{
    Shell,
    attention::asks,
    click,
    first_run::{launch, open},
    safety::selected,
};
use crate::{history::History, shell::stash::Request};
use globe_engine::thread::Message;
use gpui::{
    ClipboardEntry, ClipboardItem, Entity, ExternalPaths, Image, ImageFormat, OperatingSystem,
    PlatformInfo, PlatformTarget, TestAppContext, VisualTestContext,
};
use std::{fs, io::Cursor};

fn text(shell: &Entity<Shell>, w: &VisualTestContext) -> String {
    selected(shell, w).read_with(w, |chat, cx| chat.typed(cx))
}

fn command(w: &mut VisualTestContext, name: &str) {
    w.simulate_keystrokes("secondary-k");
    w.simulate_input(name);
    w.simulate_keystrokes("enter");
    w.run_until_parked();
}

#[gpui::test]
fn stash_survives_restart_and_restores_editable_pictures_to_another_thread(
    cx: &mut TestAppContext,
) {
    let profile = tempfile::tempdir().unwrap();
    let (shell, w) = open(cx, profile.path(), "Atlas");
    let mut bytes = Cursor::new(Vec::new());
    image::RgbImage::new(32, 24)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    w.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(
        ImageFormat::Png,
        bytes.into_inner(),
    )));
    w.simulate_input("Check @src/main.rs");
    w.simulate_keystrokes("secondary-v");
    w.run_until_parked();
    assert!(w.debug_bounds("picture-remove-0").is_some());
    let path = profile.path().join("source.pdf");
    fs::write(&path, b"%PDF-1.4\nprivate").unwrap();
    w.write_to_clipboard(ClipboardItem {
        entries: vec![ClipboardEntry::ExternalPaths(ExternalPaths(
            [path.clone()].into_iter().collect(),
        ))],
    });
    w.simulate_keystrokes("secondary-v");
    w.run_until_parked();
    assert!(w.debug_bounds("attachment-document").is_some());
    fs::remove_file(path).unwrap();
    w.simulate_keystrokes("secondary-s");
    w.run_until_parked();
    assert_eq!(text(&shell, w), "");
    assert!(w.debug_bounds("picture-remove-0").is_none());
    selected(&shell, w).read_with(w, |chat, _| chat.drain());
    drop(shell);
    w.update(|window, _| window.remove_window());
    w.run_until_parked();

    let (shell, w) = launch(cx, profile.path().join("spaces.json"));
    w.simulate_keystrokes("secondary-alt-n");
    w.run_until_parked();
    let chat = selected(&shell, w);
    let root = chat.read_with(w, |chat, _| chat.working_directory());
    assert!(root.starts_with(profile.path().join("scratch")));
    w.simulate_keystrokes("secondary-s");
    w.run_until_parked();
    assert_eq!(text(&shell, w), "Check @src/main.rs");
    let records = History::new(profile.path().into()).load(&root).unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].draft, "Check @src/main.rs");
    assert_eq!(records[0].draft_pictures.len(), 2);
    let document = &records[0].draft_pictures[1];
    let folder = shell.read_with(w, |s, _| {
        s.engine
            .thread(&records[0].id)
            .unwrap()
            .read(globe_engine::thread::Thread::pictures_folder)
            .unwrap()
    });
    assert_eq!(
        document.document_bytes(&folder).unwrap(),
        b"%PDF-1.4\nprivate"
    );
    assert!(records[0].session.turns().is_empty());
    click(w, "picture-remove-1");
    click(w, "picture-remove-0");
    w.simulate_input(" next");
    assert_eq!(text(&shell, w), "Check @src/main.rs next");
    w.simulate_keystrokes("secondary-a backspace secondary-s");
    w.run_until_parked();
    assert_eq!(text(&shell, w), "", "restoration consumed the saved entry");
}

#[gpui::test]
fn stash_picker_appends_only_the_chosen_prompt_and_can_remove_another(cx: &mut TestAppContext) {
    cx.set_platform_info(PlatformInfo {
        os: OperatingSystem::Linux,
        target: PlatformTarget::Native,
    });
    let profile = tempfile::tempdir().unwrap();
    let (shell, w) = open(cx, profile.path(), "Atlas");
    w.simulate_input("first draft");
    command(w, "Stash or restore prompt");
    assert_eq!(text(&shell, w), "");
    w.simulate_input("second draft");
    w.simulate_keystrokes("ctrl-s");
    w.run_until_parked();
    assert_eq!(text(&shell, w), "");
    assert!(w.debug_bounds("sidebar").is_some());
    w.simulate_keystrokes("ctrl-s");
    w.run_until_parked();
    assert!(w.debug_bounds("palette").is_some());
    w.simulate_input("missing");
    w.simulate_keystrokes("enter");
    assert!(w.debug_bounds("palette-empty").is_some());
    assert!(w.debug_bounds("recall").is_none());
    w.simulate_keystrokes("escape");
    w.simulate_input("in progress");
    command(w, "Restore stashed prompt");
    w.simulate_input("first");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    assert_eq!(text(&shell, w), "in progress\n\nfirst draft");
    command(w, "Remove stashed prompt");
    w.simulate_input("second");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    assert_eq!(text(&shell, w), "in progress\n\nfirst draft");
    w.simulate_keystrokes("ctrl-a backspace ctrl-s");
    w.run_until_parked();
    assert_eq!(text(&shell, w), "");
    assert!(w.debug_bounds("palette").is_none());
}

#[gpui::test]
fn stash_cannot_overwrite_a_later_edit_or_answer_a_pending_request(cx: &mut TestAppContext) {
    let profile = tempfile::tempdir().unwrap();
    let (shell, w) = open(cx, profile.path(), "Atlas");
    let chat = selected(&shell, w);
    w.simulate_input("original");
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.prompt_stash(chat.clone(), Request::Shortcut, window, cx)
        });
        chat.update(cx, |c, cx| {
            c.replace_stash_draft(Message::from("newer"), window, cx)
        });
    });
    w.run_until_parked();
    assert_eq!(text(&shell, w), "newer");
    w.simulate_keystrokes("secondary-a backspace");
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.prompt_stash(chat.clone(), Request::Shortcut, window, cx)
        });
        chat.update(cx, |c, cx| c.feed(asks(), window, cx));
    });
    w.run_until_parked();
    w.simulate_keystrokes("secondary-s");
    w.run_until_parked();
    assert_eq!(text(&shell, w), "");
    assert!(w.debug_bounds("request").is_some());
    w.simulate_keystrokes("secondary-alt-n");
    w.run_until_parked();
    w.simulate_keystrokes("secondary-s");
    w.run_until_parked();
    assert_eq!(text(&shell, w), "original");
}

#[gpui::test]
fn stash_keeps_both_copies_when_the_archive_cannot_confirm_the_restored_draft(
    cx: &mut TestAppContext,
) {
    let profile = tempfile::tempdir().unwrap();
    let (shell, w) = super::safety::window(cx);
    shell.update(w, |s, _| {
        s.preferences = Some(profile.path().join("spaces.json"))
    });
    let path = profile.path().join("prompt-stash");
    fs::write(&path, "unavailable").unwrap();
    w.simulate_input("keep this");
    w.simulate_keystrokes("secondary-s");
    w.run_until_parked();
    assert_eq!(text(&shell, w), "keep this");
    assert_eq!(fs::read_to_string(&path).unwrap(), "unavailable");
    fs::remove_file(&path).unwrap();
    for _ in 0..2 {
        w.simulate_keystrokes("secondary-s");
        w.run_until_parked();
    }
    assert_eq!(text(&shell, w), "keep this");
    w.simulate_keystrokes("secondary-a backspace secondary-s");
    w.run_until_parked();
    assert_eq!(text(&shell, w), "keep this");
}
