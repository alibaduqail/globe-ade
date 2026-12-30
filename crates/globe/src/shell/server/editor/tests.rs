use crate::shell::server::{
    Link, Pending, Target,
    fixture::{Fixture, config, detail, listing},
};
use gpui::{ClipboardItem, Modifiers, MouseButton, Task, TestAppContext, px, size};
use std::sync::Arc;
use t3_client::{Command, Connection, Error, Event, FileRequest, FileSave, Files, Read};

impl Fixture<'_> {
    fn read(&self) -> FileRequest {
        let Command::Files(request) = self.commands.try_recv().expect("file read") else {
            panic!("expected a file read")
        };
        request
    }

    fn save(&self) -> FileSave {
        let Command::SaveFile(request) = self.commands.try_recv().expect("conditional save") else {
            panic!("expected a conditional save")
        };
        request
    }

    fn preview(&mut self, contents: &str, truncated: bool) -> FileRequest {
        self.click("remote-files");
        let search = self.read();
        assert!(matches!(search.operation, Read::Search(_)));
        self.event(Event::Files {
            request: search,
            result: Ok(Arc::new(Files::List {
                paths: vec!["notes.md".into()],
                truncated: false,
            })),
        });
        self.click("remote-file-0");
        let read = self.read();
        assert_eq!(read.operation, Read::Open("notes.md".into()));
        self.event(Event::Files {
            request: read.clone(),
            result: Ok(read.fixture(contents, truncated)),
        });
        read
    }

    fn edit(&mut self) -> FileRequest {
        let read = self.preview("Original\n", false);
        self.click("remote-file-edit");
        self.replace("My draft");
        read
    }

    fn copy(&mut self) -> String {
        self.click("remote-file-copy-draft");
        self.w.read_from_clipboard().unwrap().text().unwrap()
    }
}

#[gpui::test]
fn only_a_complete_editable_read_with_write_access_can_open_the_editor(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, false);
    f.preview("Preview", false);
    f.assert_visible("remote-file-copy");
    assert!(f.w.debug_bounds("remote-file-edit").is_none());
    f.event(Event::Config(config(true)));
    f.assert_visible("remote-file-edit");
    f.preview("Partial", true);
    assert!(f.w.debug_bounds("remote-file-edit").is_none());
    f.preview("Mixed\r\nlines\n", false);
    assert!(f.w.debug_bounds("remote-file-edit").is_none());
    f.preview("", false);
    f.click("remote-file-edit");
    f.assert_visible("remote-file-editor");
    f.w.simulate_keystrokes("secondary-s");
    assert!(f.commands.is_empty());
    f.click("remote-file-done");
    f.assert_visible("remote-file-edit");
}

#[gpui::test]
fn a_save_acknowledges_only_its_own_version_and_neither_composer(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, true);
    let read = f.preview("\u{feff}Original\r\n", false);
    f.click("remote-file-edit");
    f.w.simulate_resize(size(px(640.), px(480.)));
    f.w.run_until_parked();
    assert_eq!(f.copy(), "Original\n");
    f.w.write_to_clipboard(ClipboardItem::new_string("First\r\n".into()));
    f.w.simulate_keystrokes("secondary-a secondary-v");
    f.w.run_until_parked();
    assert_eq!(f.copy(), "First\n");
    assert!(f.commands.is_empty());
    f.server.update(f.w, |s, _| {
        s.pending = Some(Pending::Action("thread".into()))
    });
    f.w.simulate_keystrokes("secondary-s secondary-s");
    f.w.run_until_parked();
    let first = f.save();
    assert!(f.commands.is_empty());
    f.assert_visible("remote-file-saving");
    assert!(!f.w.simulate_close());
    f.replace("Second");
    let file = read.fixture("Something else", false);
    let Files::Text(other) = &*file else {
        unreachable!()
    };
    f.event(Event::FileSaved {
        request: FileSave::new(&read.checkout, other, "Second").unwrap(),
        result: Ok(read.fixture("Second", false)),
    });
    f.assert_visible("remote-file-saving");
    f.event(Event::FileSaved {
        request: first.clone(),
        result: Ok(read.fixture("\u{feff}First\r\n", false)),
    });
    f.assert_visible("remote-file-dirty");
    assert_eq!(f.copy(), "Second");
    f.server.read_with(f.w, |s, cx| {
        assert!(s.pending.is_some());
        assert_eq!(s.draft.read(cx).value().as_str(), "Remote draft");
    });
    f.click("remote-file-save");
    let second = f.save();
    f.event(Event::Accepted {
        thread_id: "thread".into(),
    });
    f.event(Event::FileSaved {
        request: first,
        result: Err(Error::FileChanged),
    });
    f.assert_visible("remote-file-saving");
    f.event(Event::FileSaved {
        request: second,
        result: Ok(read.fixture("\u{feff}Second", false)),
    });
    f.assert_visible("remote-file-saved");
    f.click("remote-file-done");
    f.click("remote-file-copy");
    assert_eq!(
        f.w.read_from_clipboard().unwrap().text().unwrap(),
        "\u{feff}Second"
    );
    f.w.simulate_keystrokes("secondary-shift-h");
    f.w.run_until_parked();
    f.w.simulate_keystrokes("secondary-a secondary-c");
    assert_eq!(
        f.w.read_from_clipboard().unwrap().text().unwrap(),
        "Local draft"
    );
}

#[gpui::test]
fn conflicts_require_reading_and_reviewing_the_same_file_before_an_explicit_save(
    cx: &mut TestAppContext,
) {
    let mut f = Fixture::new(cx, true);
    let read = f.edit();
    for choose in ["remote-file-keep-mine", "remote-file-use-server"] {
        f.click("remote-file-save");
        let request = f.save();
        f.event(Event::FileSaved {
            request,
            result: Err(Error::FileChanged),
        });
        f.assert_visible("remote-file-conflict");
        f.w.simulate_keystrokes("secondary-s");
        assert!(f.commands.is_empty());
        f.click("remote-file-read-latest");
        assert_eq!(f.read(), read);
        let wrong = FileRequest {
            operation: Read::Open("other".into()),
            ..read.clone()
        };
        f.event(Event::Files {
            result: Ok(wrong.fixture("unrelated", false)),
            request: wrong,
        });
        f.assert_visible("remote-file-reading");
        f.event(Event::Files {
            request: read.clone(),
            result: Ok(read.fixture("Their version", false)),
        });
        f.assert_visible("remote-file-latest");
        assert_eq!(f.copy(), "My draft");
        f.w.simulate_keystrokes("secondary-s");
        f.click(choose);
        assert!(f.commands.is_empty());
    }
    assert_eq!(f.copy(), "Their version");
    f.w.simulate_keystrokes("secondary-z");
    f.w.run_until_parked();
    assert_eq!(f.copy(), "My draft");
    f.assert_visible("remote-file-dirty");
}

#[gpui::test]
fn switching_closing_and_disconnecting_never_drop_a_server_draft(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, true);
    f.edit();
    assert!(!f.w.simulate_close());
    f.w.run_until_parked();
    f.click("remote-file-keep-editing");
    for keys in ["secondary-w", "secondary-q", "secondary-shift-h", "escape"] {
        f.w.simulate_keystrokes(keys);
        // Closing the window is deferred until the frame after the key
        // event so that the OS and the shortcut share the same close check.
        if keys == "secondary-w" {
            f.w.update(|window, cx| window.simulate_next_frame(cx));
        }
        f.w.run_until_parked();
        assert!(
            f.w.debug_bounds("remote-file-discard").is_some(),
            "no confirmation for {keys}"
        );
        f.click("remote-file-keep-editing");
        assert_eq!(f.copy(), "My draft");
    }
    f.w.simulate_keystrokes("secondary-j secondary-n secondary-, enter");
    f.w.run_until_parked();
    f.assert_visible("remote-file-editor");
    assert!(f.w.debug_bounds("remote-terminal").is_none());
    assert!(f.w.debug_bounds("settings-panel").is_none());
    f.w.update(|w, cx| {
        f.server.update(cx, |s, cx| {
            s.select(Target::Thread("other".into()), w, cx);
        });
    });
    f.w.run_until_parked();
    f.click("remote-file-keep-editing");
    f.w.update(|w, cx| f.server.update(cx, |s, cx| s.disconnect(w, cx)));
    f.w.run_until_parked();
    f.click("remote-file-keep-editing");
    assert_eq!(f.copy(), "My draft\n");
    let position = f.w.debug_bounds("remote-file-save").unwrap().center();
    f.w.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
    f.replace("Newer draft");
    f.w.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
    f.w.run_until_parked();
    assert!(f.commands.is_empty());
    f.click("remote-file-done");
    f.click("remote-file-discard");
    assert!(f.w.debug_bounds("remote-file-editor").is_none());
    f.click("remote-file-copy");
    assert_eq!(
        f.w.read_from_clipboard().unwrap().text().unwrap(),
        "Original\n"
    );
    assert!(f.commands.is_empty());
}

#[gpui::test]
fn first_difference_selects_both_versions_without_replacing_either(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, true);
    let read = f.edit();
    let prefix = "unchanged\n".repeat(140);
    let mine = format!("{prefix}fruit: 🍏\n");
    let theirs = format!("{prefix}fruit: 🍎\n");
    f.replace(&mine);
    f.click("remote-file-save");
    let request = f.save();
    f.event(Event::FileSaved {
        request,
        result: Err(Error::FileChanged),
    });
    f.click("remote-file-read-latest");
    let next = f.read();
    assert_eq!(read, next);
    f.event(Event::Files {
        result: Ok(read.fixture(&theirs, false)),
        request: next,
    });
    f.click("remote-file-difference");
    f.server.read_with(f.w, |s, cx| {
        let edit = s.editor.as_ref().unwrap();
        let super::State::Review(_, latest) = &edit.state else {
            panic!("not reviewing")
        };
        for (input, text, glyph) in [(&edit.input, &mine, "🍏"), (latest, &theirs, "🍎")] {
            let input = input.read(cx);
            assert_eq!(&text[input.selected_range()], glyph);
            assert_eq!(input.text(), text.as_str());
            assert!(input.scroll_offset().y < px(0.));
        }
    });
    assert!(f.commands.is_empty());
}

#[gpui::test]
fn a_branch_change_invalidates_an_in_flight_save_and_keeps_the_text(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, true);
    let read = f.edit();
    f.click("remote-file-save");
    let request = f.save();
    f.event(Event::Shell(listing("other")));
    f.event(Event::FileSaved {
        request,
        result: Ok(read.fixture("My draft", false)),
    });
    f.assert_visible("remote-file-blocked");
    assert!(f.w.debug_bounds("remote-file-read-latest").is_none());
    f.event(Event::Shell(listing("main")));
    f.w.simulate_keystrokes("secondary-s");
    f.assert_visible("remote-file-read-latest");
    f.event(Event::Config(config(false)));
    f.w.simulate_keystrokes("secondary-a backspace secondary-s");
    assert!(f.w.debug_bounds("remote-file-read-latest").is_none());
    assert_eq!(f.copy(), "My draft");
    assert!(f.commands.is_empty());
}

#[gpui::test]
fn rejoining_after_a_lost_ack_requires_an_explicit_read_and_review(cx: &mut TestAppContext) {
    let mut f = Fixture::new(cx, true);
    let read = f.edit();
    f.click("remote-file-save");
    let request = f.save();
    f.event(Event::Disconnected(Error::Closed));
    f.assert_visible("remote-file-blocked");
    assert_eq!(f.copy(), "My draft");
    f.click("remote-file-reconnect");
    f.click("remote-file-return");
    assert_eq!(f.copy(), "My draft");
    f.click("remote-file-reconnect");
    let (client, commands) = Connection::fixture();
    f.commands = commands;
    f.server.update(f.w, |s, _| {
        s.link = Some(Link {
            client,
            _reader: Task::ready(()),
        })
    });
    f.event(Event::Config(config(true)));
    f.event(Event::Shell(listing("main")));
    assert!(matches!(f.commands.try_recv(), Ok(Command::Open(id)) if id == "thread"));
    f.event(Event::Thread(detail()));
    f.event(Event::FileSaved {
        request,
        result: Ok(read.fixture("My draft", false)),
    });
    f.w.simulate_keystrokes("secondary-s");
    assert!(f.commands.is_empty());
    f.click("remote-file-read-latest");
    assert_eq!(f.read(), read);
    f.event(Event::Files {
        request: read.clone(),
        result: Ok(read.fixture("My draft", false)),
    });
    f.assert_visible("remote-file-review");
    f.click("remote-file-keep-mine");
    f.assert_visible("remote-file-saved");
    assert_eq!(f.copy(), "My draft");
    assert!(f.commands.is_empty());
}
