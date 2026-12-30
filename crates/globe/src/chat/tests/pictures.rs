//! Pictures in the composer, on their way to the agent and in the transcript.
use super::{Chat, Record, Worker, begun, click, composer::program, open, wait, wait_for};
use crate::pictures::MOST;
use globe_core::{claude, session::Picture};
use globe_engine::thread::{Action, Thread};
use gpui::{ClipboardItem, Entity, Image, ImageFormat, TestAppContext, VisualTestContext};
use std::{fs, io::Cursor, path::Path};

pub(super) fn copied() -> ClipboardItem {
    let mut data = Cursor::new(Vec::new());
    let picture = image::RgbImage::from_pixel(120, 80, image::Rgb([90, 160, 240]));
    picture
        .write_to(&mut data, image::ImageFormat::Png)
        .unwrap();
    let picture = Image::from_bytes(ImageFormat::Png, data.into_inner());
    ClipboardItem::new_image(&picture)
}

fn paste(w: &mut VisualTestContext) {
    w.write_to_clipboard(copied());
    w.simulate_keystrokes("secondary-v");
    w.run_until_parked();
}

fn held(chat: &Entity<Chat>, w: &VisualTestContext) -> Vec<Picture> {
    chat.read_with(w, |chat, _| chat.pictures.list.clone())
}

/// What a restart would find in the composer.
fn kept(chat: &Entity<Chat>, w: &VisualTestContext) -> Vec<Picture> {
    chat.read_with(w, |chat, _| chat.thread.record().draft_pictures.clone())
}

/// Waits until the archive has done all it was asked to.
fn settle(worker: &Worker, chat: &Entity<Chat>, w: &VisualTestContext) {
    // Over a link, the engine may not have heard of the last click yet.
    chat.read_with(w, |chat, _| chat.thread.drain_saves());
    let _ = worker.archive.load("/nowhere".into(), None).recv_blocking();
}

fn files(chat: &Entity<Chat>, w: &VisualTestContext) -> usize {
    let folder = chat.read_with(w, |chat, _| chat.thread.read(Thread::pictures_folder));
    fs::read_dir(folder.unwrap()).map_or(0, |files| files.count())
}

/// The words and the number of pictures in each prompt that the CLI read.
fn sent(dir: &Path) -> Vec<(String, usize)> {
    let lines = fs::read_to_string(dir.join("prompts")).unwrap_or_default();
    let read = |line: &str| {
        let line = claude::parse_host_line(line).unwrap();
        let globe_core::session::Command::Prompt(text) = line.command else {
            panic!("expected a prompt");
        };
        (text.trim().to_owned(), line.pictures.len())
    };
    lines.lines().map(read).collect()
}

#[gpui::test]
fn multiple_models_leave_pending_and_attached_pictures_in_the_draft(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let root = super::worktrees::project(tmp.path());
    let (chat, w) = open(cx, Record::new(root), &worker);
    chat.update(w, |c, _| {
        c.thread.use_program(super::worktrees::agent(tmp.path()))
    });
    w.simulate_input("Look at this");
    click(w, "choose-model");
    w.simulate_input("Opus");
    w.simulate_keystrokes("shift-enter escape");
    assert!(w.debug_bounds("model-runs-2").is_some());
    w.update(|window, cx| {
        chat.update(cx, |chat, cx| {
            assert!(chat.paste(&copied(), window, cx));
            chat.submit(window, cx);
        })
    });
    wait_for(w, "picture", |w| held(&chat, w).len() == 1);
    click(w, "send");
    assert!(w.debug_bounds("thread-error").is_some());
    assert_eq!(held(&chat, w), kept(&chat, w));
    chat.read_with(w, |chat, cx| {
        assert_eq!(chat.draft_value(cx), "Look at this");
        assert_eq!(chat.thread.record().draft_pictures.len(), 1);
        assert!(!chat.thread.busy() && chat.thread.record().worktree().is_none());
    });
}

#[gpui::test]
fn a_document_is_removable_and_survives_a_restart_and_retry(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let mut worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    let source = tmp.path().join("costs.csv");
    fs::write(&source, b"item,price\npen,2").unwrap();
    let add = |w: &mut VisualTestContext| {
        w.update(|window, cx| {
            chat.update(cx, |c, cx| {
                c.attach(std::slice::from_ref(&source), window, cx)
            })
        });
        wait_for(w, "document", |w| held(&chat, w).len() == 1);
    };
    add(w);
    // An oversized drop must not silently attach a subset to the next send.
    let too_many = vec![source.clone(); globe_core::session::attachments::MAX_FILES];
    w.update(|window, cx| {
        chat.update(cx, |chat, cx| {
            chat.attach(&too_many, window, cx);
            assert!(!chat.pictures.adding());
            assert_eq!(chat.pictures.note(), Some(crate::pictures::LIMIT));
        })
    });
    let folder = chat.read_with(w, |c, _| c.thread.read(Thread::pictures_folder).unwrap());
    let removed = held(&chat, w)[0].path(&folder).unwrap();
    assert!(w.debug_bounds("attachment-document").is_some());
    click(w, "picture-remove-0");
    settle(&worker, &chat, w);
    assert!(held(&chat, w).is_empty() && !removed.exists());
    add(w);
    fs::remove_file(&source).unwrap();
    let kept = kept(&chat, w);
    assert_eq!(kept.len(), 1);
    chat.update(w, |c, _| c.shutdown());
    super::finish(&mut worker, &chat, w);
    let worker = Worker::start(tmp.path().join("support"));
    let listing = worker.archive.load(tmp.path().into(), None);
    let record = listing.recv_blocking().unwrap().unwrap().records.remove(0);
    let (chat, w) = open(cx, record, &worker);
    assert_eq!(held(&chat, w), kept);
    assert_eq!(
        chat.read_with(w, |c, _| c.thread.record().heading().into_owned()),
        "Attached file"
    );
    let script = tmp.path().join("fails");
    globe_testing::script(
        &script,
        "#!/bin/sh\nIFS= read -r line\nprintf '%s\\n' \"$line\" >> prompts\nexit 5\n",
    );
    chat.update(w, |c, _| c.thread.use_program(script));
    click(w, "send");
    wait(&chat, w, |c| c.turns().len() == 1 && !c.thread.busy());
    click(w, "try-again");
    wait(&chat, w, |c| c.turns().len() == 2 && !c.thread.busy());
    let prompts = sent(tmp.path());
    assert_eq!(prompts.len(), 2);
    assert_eq!(prompts[0], prompts[1]);
    assert_eq!(prompts[0].1, 0);
    assert!(prompts[0].0.contains(&kept[0].file));
    assert_eq!(
        kept[0].document_bytes(&folder).unwrap(),
        b"item,price\npen,2"
    );
    assert!(w.debug_bounds("attachment-document").is_some());
    chat.read_with(w, |c, _| {
        assert_eq!(c.thread.record().title, "Attached file");
        assert!(
            c.turns()
                .iter()
                .all(|t| t.prompt.as_deref() == Some("") && t.pictures == kept)
        );
    });
}

#[gpui::test]
fn editing_a_prompt_while_pictures_prepare_requires_another_send(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    chat.update(w, |c, _| c.thread.use_program(program(tmp.path())));
    fs::write(tmp.path().join("release"), "").unwrap();
    w.simulate_input("Review");
    let submit = |w: &mut VisualTestContext| {
        w.update(|window, cx| {
            chat.update(cx, |chat, cx| {
                assert!(chat.paste(&copied(), window, cx));
                chat.submit(window, cx);
            });
        });
    };
    let unsent = |w: &mut VisualTestContext, count| {
        w.run_until_parked();
        wait(&chat, w, |c| !c.pictures.adding() && !c.thread.busy());
        assert_eq!(held(&chat, w).len(), count);
        assert_eq!(held(&chat, w), kept(&chat, w));
        assert_eq!(chat.read_with(w, |c, cx| c.draft_value(cx)), "Review this");
        assert!(sent(tmp.path()).is_empty());
    };

    submit(w);
    w.simulate_input(" this");
    unsent(w, 1);

    submit(w);
    chat.update(w, |c, cx| c.toggle_plan(cx));
    unsent(w, 2);

    let remove = w.debug_bounds("picture-remove-0").unwrap().center();
    w.simulate_mouse_down(remove, gpui::MouseButton::Left, Default::default());
    submit(w);
    w.simulate_mouse_up(remove, gpui::MouseButton::Left, Default::default());
    unsent(w, 2);

    submit(w);
    w.update(|window, cx| chat.update(cx, |c, cx| assert!(c.paste(&copied(), window, cx))));
    unsent(w, 4);

    // Both pastes belong to this send, even when the second waits for the first.
    w.update(|window, cx| {
        chat.update(cx, |c, cx| {
            assert!(c.paste(&copied(), window, cx));
            assert!(c.paste(&copied(), window, cx));
            c.submit(window, cx);
        })
    });
    w.run_until_parked();
    wait(&chat, w, |c| !c.pictures.adding() && !c.thread.busy());
    assert_eq!(sent(tmp.path()), [("Review this".to_owned(), 6)]);
    assert!(held(&chat, w).is_empty());
}

#[gpui::test]
fn a_picture_goes_out_with_its_prompt_and_shows_after_a_restart(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let mut worker = Worker::start(tmp.path().join("support"));
    let record = Record::new(tmp.path().into());
    let (chat, w) = open(cx, record, &worker);
    chat.update(w, |c, _| c.thread.use_program(program(tmp.path())));
    w.simulate_input("What is this?");
    // Enter comes before the picture is ready.
    w.update(|window, cx| {
        chat.update(cx, |chat, cx| {
            assert!(chat.paste(&copied(), window, cx));
            chat.submit(window, cx);
            assert!(!chat.thread.busy() && chat.pictures.list.is_empty());
        })
    });
    w.run_until_parked();
    assert!(held(&chat, w).is_empty());
    wait(&chat, w, begun);
    // Another one, alone, waits for the reply.
    paste(w);
    click(w, "queue");
    assert!(held(&chat, w).is_empty() && kept(&chat, w).is_empty());
    assert!(w.debug_bounds("queue-bar").is_some());
    fs::write(tmp.path().join("release"), "").unwrap();
    wait(&chat, w, |c| c.turns().len() == 2 && !c.thread.busy());
    let expected = [("What is this?".to_owned(), 1), (String::new(), 1)];
    assert_eq!(sent(tmp.path()), expected);
    assert!(w.debug_bounds("prompt-pictures").is_some());
    chat.update(w, |c, _| c.shutdown());
    worker.finish();

    let mut worker = Worker::start(tmp.path().join("support"));
    let load = |worker: &Worker| {
        let listing = worker.archive.load(tmp.path().into(), None);
        listing.recv_blocking().unwrap().unwrap().records.remove(0)
    };
    let record = load(&worker);
    let (chat, w) = open(cx, record, &worker);
    wait(&chat, w, |c| c.turns().len() == 2);
    assert!(w.debug_bounds("prompt-pictures").is_some());
    let folder = chat.read_with(w, |c, _| c.thread.read(Thread::pictures_folder).unwrap());
    fs::remove_dir_all(folder).unwrap();
    chat.update(w, |c, _| c.shutdown());
    worker.finish();

    // The rest of the thread doesn't need them.
    let worker = Worker::start(tmp.path().join("support"));
    let record = load(&worker);
    let (chat, w) = open(cx, record, &worker);
    wait(&chat, w, |c| c.turns().len() == 2);
    assert!(w.debug_bounds("prompt-pictures").is_some());
    assert!(chat.read_with(w, |c, _| c.thread.error().is_none()));
}

#[gpui::test]
fn a_picture_can_be_taken_out_again_and_what_is_none_says_so(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    assert!(w.debug_bounds("pictures-bar").is_none());
    paste(w);
    paste(w);
    let both = held(&chat, w);
    assert_eq!((both.len(), files(&chat, w)), (2, 2));
    assert_eq!(kept(&chat, w), both);
    click(w, "picture-remove-0");
    w.run_until_parked();
    settle(&worker, &chat, w);
    assert_eq!(held(&chat, w), both[1..]);
    assert_eq!(kept(&chat, w), both[1..]);
    assert_eq!(files(&chat, w), 1);
    // The next words still go to the composer.
    w.simulate_input("Look");
    assert_eq!(
        chat.read_with(w, |c, cx| c.draft_value(cx).to_string()),
        "Look"
    );

    let fake = tmp.path().join("fake.png");
    fs::write(&fake, "text").unwrap();
    w.update(|window, cx| chat.update(cx, |c, cx| c.attach(&[fake], window, cx)));
    w.run_until_parked();
    let note = |chat: &Entity<Chat>, w: &VisualTestContext| {
        let note = chat.read_with(w, |c, _| c.pictures.note().map(str::to_owned));
        note.expect("a note")
    };
    assert!(note(&chat, w).contains("isn’t a picture"));
    assert_eq!(held(&chat, w).len(), 1);

    for _ in 1..=MOST {
        paste(w);
    }
    assert!(note(&chat, w).contains("10 pictures"));
    assert_eq!((held(&chat, w).len(), files(&chat, w)), (MOST, MOST));
}

#[gpui::test]
fn a_failed_prompt_takes_its_picture_along(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    let script = tmp.path().join("fails");
    let source = "#!/bin/sh\nIFS= read -r line && printf '%s\\n' \"$line\" >> prompts\nexit 5\n";
    globe_testing::script(&script, source);
    chat.update(w, |c, _| c.thread.use_program(script));
    paste(w);
    w.simulate_input("fix it");
    click(w, "send");
    wait(&chat, w, |c| c.thread.agent().is_none());
    click(w, "try-again");
    wait(&chat, w, |c| c.turns().len() == 2 && !c.thread.busy());
    assert_eq!(sent(tmp.path()), vec![("fix it".to_owned(), 1); 2]);
    let shown = chat.read_with(w, |c, _| c.turns()[0].pictures.clone());
    assert!(held(&chat, w).is_empty());

    click(w, "edit-again");
    assert_eq!(held(&chat, w), shown);
    assert!(w.debug_bounds("again-bar").is_none());
    // The transcript still shows it, so its file stays.
    click(w, "picture-remove-0");
    settle(&worker, &chat, w);
    assert_eq!(files(&chat, w), 1);
    w.update(|window, cx| chat.update(cx, |c, cx| c.clear_draft(window, cx)));
    w.simulate_keystrokes("up");
    assert_eq!(held(&chat, w), shown);
    w.simulate_keystrokes("down");
    assert!(held(&chat, w).is_empty());

    // Without its file the agent would have to guess, so nothing goes out.
    w.simulate_keystrokes("up");
    let folder = chat.read_with(w, |c, _| c.thread.read(Thread::pictures_folder).unwrap());
    fs::remove_file(shown[0].path(&folder).unwrap()).unwrap();
    click(w, "send");
    wait(&chat, w, |c| c.thread.agent().is_none() && !c.thread.busy());
    assert_eq!(sent(tmp.path()).len(), 2);
    assert_eq!(held(&chat, w), shown);
    let error = chat.read_with(w, |c, _| c.thread.error().map(|e| e.to_string()));
    assert!(error.unwrap().contains("Remove the picture"));
    let _ = chat.update(w, |c, _| c.thread.desk(Action::ClearError));
    chat.update(w, |c, _| c.shutdown());
}

/// A build log, for example. All its lines in the composer would freeze the window.
#[gpui::test]
fn a_long_paste_becomes_a_file_that_goes_with_the_prompt(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    chat.update(w, |c, _| c.thread.use_program(program(tmp.path())));
    let lines = |count: usize| "warning: unused\n".repeat(count);
    let text = |count| ClipboardItem::new_string(lines(count));
    w.simulate_input("Why? ");
    // Enter comes before the file is there.
    w.update(|window, cx| {
        chat.update(cx, |chat, cx| {
            assert!(!chat.paste(&text(1_000), window, cx), "this fits");
            assert!(chat.paste(&text(1_001), window, cx));
            chat.submit(window, cx);
            assert!(!chat.thread.busy());
        })
    });
    wait_for(w, "the prompt", |_| !sent(tmp.path()).is_empty());
    let folder = chat.read_with(w, |chat, _| chat.thread.read(Thread::pasted_folder));
    let folder = folder.unwrap();
    let file = folder.join("pasted-1.txt");
    assert_eq!(fs::read_to_string(&file).unwrap(), lines(1_001));
    let (said, _) = sent(tmp.path()).remove(0);
    assert_eq!(said, format!("Why? {}", crate::files::mention(&file)));

    // The next one gets a name of its own, and one long line counts too.
    w.update(|window, cx| {
        let long = ClipboardItem::new_string("x".repeat(70_000));
        chat.update(cx, |chat, cx| assert!(chat.paste(&long, window, cx)));
    });
    wait(&chat, w, |c| c.pictures.note().is_some());
    assert!(folder.join("pasted-2.txt").exists());
    w.run_until_parked();
    assert!(w.debug_bounds("pictures-bar").is_some());

    // A waiting message has no room for it.
    w.update(|_, cx| {
        chat.update(cx, |chat, cx| {
            assert!(chat.refuse_paste(&text(1_001), cx));
            assert!(!chat.refuse_paste(&text(10), cx));
        })
    });
}
