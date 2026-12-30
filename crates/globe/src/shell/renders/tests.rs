use super::{Answer, Entry, Intent, Item, Operation, answer};
use crate::shell::tests::{click, setup};
use gpui::{ClipboardItem, Modifiers, TestAppContext, px, size};

#[test]
fn a_read_checks_the_visual_id_and_rejects_missing_or_ambiguous_documents() {
    let read = Operation::Read("chart".into(), Intent::Copy);
    let item = |id: &str, document: Option<&str>| Item {
        id: id.into(),
        title: "Chart".into(),
        created_ms: 0,
        html: document.map(str::to_owned),
    };
    for items in [
        vec![],
        vec![item("other", Some("<p>Wrong</p>"))],
        vec![item("chart", None)],
        vec![item("chart", Some("one")), item("chart", Some("two"))],
    ] {
        assert!(answer(&read, items).is_err());
    }
    assert!(matches!(
        answer(&read, vec![item("chart", Some("<p>Right</p>"))]),
        Ok(Answer::Document(Intent::Copy, html)) if html == "<p>Right</p>"
    ));
}

#[gpui::test]
fn a_closed_and_reopened_tray_rejects_old_reads_and_delete_needs_confirmation(
    cx: &mut TestAppContext,
) {
    let (shell, w) = setup(cx);
    let previous = w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.open_renders(window, cx);
            let revision = s.renders.revision;
            let entries = vec![Entry {
                id: "chart".into(),
                title: "Chart".into(),
                date: "Today".into(),
            }];
            s.finish_render(revision, Ok(Answer::Entries(entries)), window, cx);
            revision
        })
    });
    w.run_until_parked();
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    for control in [
        "visual-open-chart",
        "visual-interactive-chart",
        "visual-copy-chart",
    ] {
        assert!(w.debug_bounds(control).is_some(), "{control}");
    }
    click(w, "visual-delete-chart");
    assert!(w.debug_bounds("visual-confirm-chart").is_some());
    assert!(w.debug_bounds("visual-interactive-chart").is_none());
    click(w, "visual-cancel-chart");
    assert!(w.debug_bounds("visual-confirm-chart").is_none());
    click(w, "visual-search");
    w.simulate_input("table");
    assert!(w.debug_bounds("visual-delete-chart").is_none());
    w.simulate_keystrokes("secondary-a");
    w.simulate_input("CHAR");
    assert!(w.debug_bounds("visual-delete-chart").is_some());
    w.simulate_keystrokes("escape");
    w.write_to_clipboard(ClipboardItem::new_string("Kept".into()));
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.open_renders(window, cx);
            s.finish_render(
                previous,
                Ok(Answer::Document(Intent::Copy, "Late".into())),
                window,
                cx,
            );
        })
    });
    assert_eq!(
        w.read_from_clipboard().unwrap().text().as_deref(),
        Some("Kept")
    );
}

#[gpui::test]
fn a_saved_visual_opens_its_own_tray_and_preserves_the_draft(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(1320.), px(840.)));
    w.run_until_parked();
    let chat = shell.read_with(w, |s, _| s.spaces[0].threads[0].clone());
    w.update(|window, cx| chat.update(cx, |chat, cx| chat.receive_partial_reply(window, cx)));
    w.run_until_parked();
    assert!(w.debug_bounds("chat-visuals").is_none());
    w.simulate_input("Keep this draft");
    w.update(|_, cx| {
        chat.update(cx, |chat, cx| {
            chat.set_visuals(
                Some(crate::chat::visuals::Latest {
                    id: "one".into(),
                    title: "Distribution".into(),
                    count: 2,
                }),
                cx,
            );
        })
    });
    w.run_until_parked();
    click(w, "new-thread");
    w.simulate_input("Other draft");
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.split_with_current(chat.entity_id(), window, cx)
        });
    });
    w.run_until_parked();
    let other = w.debug_bounds("split-left").unwrap().center();
    w.simulate_click(other, Modifiers::default());
    w.run_until_parked();
    w.update(|window, cx| {
        assert_ne!(shell.read(cx).focused_chat(window, cx), chat);
    });
    click(w, "chat-visuals");
    shell.read_with(w, |s, cx| {
        assert_eq!(
            s.current_render_target(cx).unwrap().thread,
            chat.read(cx).id()
        );
    });
    w.simulate_keystrokes("escape secondary-a secondary-c");
    assert_eq!(
        w.read_from_clipboard().unwrap().text().as_deref(),
        Some("Keep this draft")
    );
    let thread = chat.read_with(w, |chat, _| chat.id().to_string());
    for (changed, keep) in [("other", true), (thread.as_str(), false)] {
        w.update(|window, cx| {
            shell.update(cx, |s, cx| s.visuals_changed(changed, window, cx));
        });
        w.run_until_parked();
        assert_eq!(w.debug_bounds("chat-visuals").is_some(), keep);
    }
}
