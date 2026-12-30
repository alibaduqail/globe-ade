use super::{Document, Edit};
use crate::files::Folder;
use globe_core::git::Workspace;
use globe_engine::{engine::Engine, history::Record, models::Model};
use gpui::{
    AppContext, Entity, EntityInputHandler, Modifiers, TestAppContext, VisualTestContext, px, size,
};
use gpui_component::Root;
use std::{fs, path::Path, time::Duration};

fn open<'a>(
    cx: &'a mut TestAppContext,
    root: &Path,
    preview: &str,
    disk: &str,
) -> (Entity<Document>, &'a mut VisualTestContext) {
    let root = root.to_owned();
    fs::write(root.join("notes.md"), disk).unwrap();
    let engine = Engine::new(None);
    let thread = engine.adopt(Record::new(root.clone()), Model::default());
    // The real Files pane verifies the host is up to date before opening.
    // An isolated document must also wait for its linked window's first reply.
    engine.sync();
    assert!(engine.caught_up());
    let workspace = Workspace::Project(root.clone());
    let edit = Edit {
        root,
        path: "notes.md".into(),
        preview: preview.to_owned().into(),
        line: 1,
    };
    cx.update(crate::initialize);
    let (host, w) = cx.add_window_view(move |window, cx| {
        let doc = cx.new(|cx| Document::new(thread, workspace, edit, window, cx));
        Root::new(doc, window, cx)
    });
    let doc = host.read_with(w, |host, _| {
        host.view().clone().downcast::<Document>().unwrap()
    });
    w.simulate_resize(size(px(640.), px(480.)));
    w.run_until_parked();
    assert!(w.debug_bounds("file-error").is_none());
    assert!(w.debug_bounds("file-opening").is_none());
    (doc, w)
}

fn press(w: &mut VisualTestContext, selector: &'static str) {
    let position = w.debug_bounds(selector).unwrap().center();
    assert!(
        w.debug_bounds("workspace-editor")
            .unwrap()
            .contains(&position)
    );
    w.simulate_click(position, Modifiers::default());
    w.run_until_parked();
}

fn text(doc: &Entity<Document>, w: &VisualTestContext) -> String {
    doc.read_with(w, |doc, cx| doc.editor.read(cx).text().to_string())
}

#[gpui::test]
fn a_save_writes_only_the_submitted_text_and_an_outside_overwrite_preserves_both(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.md");
    let (doc, w) = open(cx, dir.path(), "", "");
    w.simulate_input("first");
    // Deliver the next edit before the UI can receive the background result.
    w.update(|window, cx| {
        doc.update(cx, |doc, cx| {
            doc.save(window, cx);
            assert!(doc.ask_to_close(window, cx));
            doc.editor
                .update(cx, |editor, cx| editor.insert(" second", window, cx));
        });
    });
    w.run_until_parked();
    assert_eq!(fs::read_to_string(&path).unwrap(), "first");
    assert_eq!(text(&doc, w), "first second");
    assert!(w.debug_bounds("file-dirty").is_some());
    press(w, "file-save");
    assert_eq!(fs::read_to_string(&path).unwrap(), "first second");
    w.executor().advance_clock(Duration::from_secs(60));
    w.run_until_parked();
    fs::write(&path, "agent edit").unwrap();
    w.update(|_, cx| Folder::at(dir.path(), cx).read(cx).touch("notes.md"));
    w.run_until_parked();
    w.executor().advance_clock(Duration::from_secs(1));
    w.run_until_parked();
    assert_eq!(text(&doc, w), "first second");
    assert!(w.debug_bounds("file-conflict").is_some());
    assert!(w.debug_bounds("file-on-disk").is_some());
    assert_eq!(fs::read_to_string(&path).unwrap(), "agent edit");
}

#[gpui::test]
fn marked_text_blocks_save_and_close_and_a_closed_thread_cannot_write(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (doc, w) = open(cx, dir.path(), "", "");
    let editor = doc.read_with(w, |doc, _| doc.editor.clone());
    w.update(|window, cx| {
        editor.update(cx, |input, cx| {
            input.replace_and_mark_text_in_range(None, "ni", Some(2..2), window, cx);
        });
        doc.update(cx, |doc, cx| {
            doc.save(window, cx);
            assert!(doc.ask_to_close(window, cx));
        });
    });
    w.run_until_parked();
    let path = dir.path().join("notes.md");
    assert_eq!(fs::read_to_string(&path).unwrap(), "");
    press(w, "file-keep-editing");
    w.update(|window, cx| {
        editor.update(cx, |input, cx| {
            input.replace_text_in_range(None, "你", window, cx)
        });
    });
    w.run_until_parked();
    assert_eq!(text(&doc, w), "你");
    doc.read_with(w, |doc, _| doc.target.thread.close());
    w.simulate_keystrokes("secondary-s");
    w.run_until_parked();
    assert!(w.debug_bounds("file-error").is_some());
    assert_eq!(fs::read_to_string(&path).unwrap(), "");
    press(w, "file-copy");
    assert_eq!(
        w.read_from_clipboard().unwrap().text().as_deref(),
        Some("你")
    );
}

#[gpui::test]
fn a_stale_preview_needs_review_and_use_disk_can_be_undone(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (doc, w) = open(cx, dir.path(), "version shown", "other version");
    assert!(w.debug_bounds("file-conflict").is_some());
    assert_eq!(text(&doc, w), "version shown");
    w.simulate_keystrokes("secondary-a");
    w.simulate_input("my text");
    press(w, "file-use-disk");
    assert_eq!(text(&doc, w), "other version");
    assert!(w.debug_bounds("file-saved").is_some());
    w.simulate_keystrokes("secondary-z");
    assert_eq!(text(&doc, w), "my text");
    assert!(w.debug_bounds("file-dirty").is_some());
    assert_eq!(
        fs::read_to_string(dir.path().join("notes.md")).unwrap(),
        "other version"
    );
}

#[gpui::test]
fn first_difference_reveals_both_unicode_runs_beyond_repeated_lines(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let prefix = format!(
        "{}{}",
        "repeated line\n".repeat(100),
        "same words ".repeat(60)
    );
    let mine = format!("{prefix}🍏 here\n{}", "repeated line\n".repeat(100));
    let disk = format!("{prefix}🍎 here\n{}", "repeated line\n".repeat(100));
    let (doc, w) = open(cx, dir.path(), &mine, &disk);
    // Opening review selects only the disk side. A click may move both.
    doc.read_with(w, |doc, cx| {
        assert_eq!(doc.editor.read(cx).selected_range(), 0..0);
        let super::State::Conflict { other, .. } = &doc.state else {
            panic!("expected both versions")
        };
        assert_eq!(other.read(cx).selected_value().as_ref(), "🍎");
    });
    press(w, "file-wrap");
    press(w, "file-first-difference");
    doc.read_with(w, |doc, cx| {
        let super::State::Conflict { other, .. } = &doc.state else {
            panic!("expected both versions")
        };
        for (pane, fruit) in [(&doc.editor, "🍏"), (other, "🍎")] {
            let field = pane.read(cx);
            assert_eq!(field.cursor(), prefix.len());
            assert_eq!(field.selected_value().as_ref(), fruit);
            let caret = field
                .range_to_bounds(&(prefix.len()..prefix.len()))
                .unwrap();
            assert!(
                field.input_bounds().contains(&caret.center()),
                "{caret:?} should be in {:?}",
                field.input_bounds()
            );
        }
    });
    assert_eq!(text(&doc, w), mine);
    assert_eq!(
        fs::read_to_string(dir.path().join("notes.md")).unwrap(),
        disk
    );
}
