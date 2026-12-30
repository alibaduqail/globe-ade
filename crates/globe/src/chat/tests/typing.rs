//! What is typed goes to the composer, stays there until the agent has it, and
//! can be had again.
use super::{
    Chat, Record, Worker, begun, click, composer::program, open, wait, worktrees::project,
};
use crate::{accounts::Provider, models::Catalog};
use globe_core::{
    claude::ListedCommand,
    runtime::Own,
    session::{BlockId, BlockKind, Command, Event, Outcome},
};
use globe_engine::thread::Thread;
use gpui::{
    BorrowAppContext, ClipboardEntry, ClipboardItem, Entity, ExternalPaths, FileDropEvent,
    Modifiers, TestAppContext, VisualTestContext, point, px, size,
};
use std::{fs, path::Path, time::Duration};

fn draft(chat: &Entity<Chat>, w: &VisualTestContext) -> String {
    chat.read_with(w, |chat, cx| chat.draft_value(cx).to_string())
}

/// The draft as a restart would find it.
fn kept(chat: &Entity<Chat>, w: &VisualTestContext) -> String {
    chat.read_with(w, |chat, _| chat.thread.record().draft.clone())
}

fn feed(chat: &Entity<Chat>, w: &mut VisualTestContext, events: Vec<Event>) {
    w.update(|window, cx| chat.update(cx, |chat, cx| chat.feed(events, window, cx)));
    w.run_until_parked();
}

fn prompts(dir: &Path) -> Vec<String> {
    let lines = fs::read_to_string(dir.join("prompts")).unwrap_or_default();
    lines.lines().map(str::to_owned).collect()
}

#[gpui::test]
fn a_tool_beside_the_chat_gets_no_words_meant_for_the_agent(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("figures.py"), "").unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let mut record = Record::new(tmp.path().into());
    record.session.import_exchange("Hi".into(), "Hello".into());
    let (chat, w) = open(cx, record, &worker);
    w.simulate_resize(size(px(1200.), px(700.)));
    click(w, "files");
    w.run_until_parked();
    click(w, "tool-split");
    w.run_until_parked();
    click(w, "composer");
    w.simulate_input("see @fig");
    w.simulate_keystrokes("enter");
    w.simulate_input("and @fig");
    click(w, "mention-0");
    w.simulate_input("run ");
    click(w, "choose-model");
    click(w, "effort-low");
    w.simulate_keystrokes("escape");
    w.simulate_input("it ");
    w.update(|window, cx| {
        chat.update(cx, |chat, cx| {
            assert!(chat.tools.docked && chat.tools.active.is_some());
            chat.start_rename(window, cx);
        })
    });
    w.run_until_parked();
    w.simulate_keystrokes("enter");
    w.simulate_input("again");
    assert_eq!(
        draft(&chat, w).trim_end(),
        "see @figures.py and @figures.py run it again"
    );
}

#[gpui::test]
fn a_click_anywhere_in_the_composer_leaves_the_keyboard_there(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    // The pane around a chat takes the focus of whatever is clicked in it.
    let pane = w.update(|window, cx| chat.update(cx, |chat, cx| chat.pane_focus(window, cx)));
    let composer = w.debug_bounds("composer").unwrap();
    let permissions = w.debug_bounds("choose-permissions").unwrap();
    let edge = composer.origin + point(px(200.), px(5.));
    let between = point(permissions.right() + px(12.), permissions.center().y);
    let mut expected = String::new();
    for place in [edge, between] {
        w.update(|window, cx| pane.focus(window, cx));
        w.simulate_click(place, Modifiers::default());
        w.simulate_input("typed");
        expected.push_str("typed");
        assert_eq!(draft(&chat, w), expected);
    }
}

#[gpui::test]
fn a_sent_prompt_leaves_the_composer_and_goes_out_once(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let root = project(tmp.path());
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(root), &worker);
    chat.update(w, |c, _| c.thread.use_program(program(tmp.path())));
    let steps = chat.read_with(w, |c, _| c.thread.engine().hold_steps());
    w.simulate_input("first");
    click(w, "send");
    w.simulate_input("and more");
    w.simulate_keystrokes("shift-enter");
    assert_eq!(draft(&chat, w), "and more\n");
    assert_eq!(kept(&chat, w), "first\n\nand more\n");
    let title = chat.read_with(w, |c, _| c.summary().title.into_owned());
    assert_eq!(title, "first");
    assert!(w.debug_bounds("outgoing").is_none(), "too soon to tell");
    w.executor().advance_clock(Duration::from_millis(300));
    w.run_until_parked();
    assert!(w.debug_bounds("outgoing").is_some());
    // It can be queued already. The first one still shows and is still saved.
    click(w, "queue");
    assert!(w.debug_bounds("outgoing").is_some());
    assert_eq!(kept(&chat, w), "first");
    w.simulate_input("unsent");
    steps.close();
    wait(&chat, w, |c| {
        c.thread.agent().is_some() && c.turns().len() == 1
    });
    assert!(w.debug_bounds("outgoing").is_none());
    assert_eq!(draft(&chat, w), "unsent");
    assert_eq!(kept(&chat, w), "unsent");
    let cwd = chat.read_with(w, |c, _| c.working_directory());
    fs::write(cwd.join("release"), "").unwrap();
    wait(&chat, w, |c| c.turns().len() == 2 && !c.thread.busy());
    let sent = prompts(&cwd);
    assert_eq!(sent.len(), 2);
    assert!(sent[0].contains("first") && sent[1].contains("and more"));
    chat.update(w, |c, _| c.shutdown());
}

#[gpui::test]
fn a_prompt_that_never_left_comes_back_before_what_was_typed_since(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let root = project(tmp.path());
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(root), &worker);
    chat.update(w, |c, _| c.thread.use_program(program(tmp.path())));
    let steps = chat.read_with(w, |c, _| c.thread.engine().hold_steps());
    w.simulate_input("first");
    click(w, "send");
    w.simulate_input("queued");
    click(w, "queue");
    w.simulate_input("and more");
    click(w, "stop");
    steps.close();
    wait(&chat, w, |c| !c.thread.busy());
    assert_eq!(draft(&chat, w), "first\n\nand more");
    assert_eq!(kept(&chat, w), "first\n\nand more");
    assert!(chat.read_with(w, |c, _| c.turns().is_empty()));
    chat.read_with(w, |c, _| assert!(c.thread.queue().paused()));
    chat.update(w, |c, _| c.shutdown());
}

#[gpui::test]
fn a_reply_stopped_before_it_said_anything_gives_the_words_back(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    let prompt = |text: &str| Event::Sent(Command::Prompt(text.into()));
    let stopped = Event::TurnFinished {
        outcome: Outcome::Interrupted,
    };
    feed(&chat, w, vec![prompt("too soon")]);
    click(w, "stop");
    feed(&chat, w, vec![stopped.clone()]);
    assert_eq!(draft(&chat, w), "too soon");
    // The words are there already, so nothing offers them.
    assert!(w.debug_bounds("again-bar").is_none());

    w.simulate_keystrokes("secondary-a backspace");
    let block: BlockId = serde_json::from_str("1").unwrap();
    let begun = Event::BlockStarted {
        block,
        kind: BlockKind::Text,
    };
    let text = Event::BlockDelta {
        block,
        text: "So far".into(),
    };
    feed(&chat, w, vec![prompt("in time"), begun, text]);
    click(w, "stop");
    feed(&chat, w, vec![stopped]);
    assert_eq!(draft(&chat, w), "");
    w.simulate_input("but");
    click(w, "edit-again");
    assert_eq!(draft(&chat, w), "in time\n\nbut");
    assert!(w.debug_bounds("again-bar").is_none());
}

#[gpui::test]
fn a_failed_prompt_can_go_out_again_and_leaves_the_draft_alone(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    let script = program(tmp.path());
    let released = globe_testing::until("release");
    let source = fs::read_to_string(&script).unwrap().replace(
        &released,
        &format!("{released}\n[ -f failed ] || {{ touch failed; exit 5; }}"),
    );
    globe_testing::script(&script, &source);
    fs::write(tmp.path().join("release"), "").unwrap();
    chat.update(w, |c, _| c.thread.use_program(script));
    w.simulate_input("fix it");
    click(w, "send");
    wait(&chat, w, |c| c.thread.agent().is_none());
    w.simulate_input("later");
    click(w, "try-again");
    wait(&chat, w, |c| c.turns().len() == 2 && !c.thread.busy());
    let sent = prompts(tmp.path());
    assert_eq!(sent.len(), 2);
    assert!(sent.iter().all(|line| line.contains("fix it")));
    assert_eq!(draft(&chat, w), "later");
    assert_eq!(kept(&chat, w), "later");
    assert!(w.debug_bounds("again-bar").is_none());
    chat.update(w, |c, _| c.shutdown());
}

#[gpui::test]
fn up_in_an_empty_composer_steps_through_earlier_prompts(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let mut record = Record::new(tmp.path().into());
    for prompt in ["one", "two\nlines", "three"] {
        record
            .session
            .import_exchange(prompt.into(), "reply".into());
    }
    let (chat, w) = open(cx, record, &worker);
    let steps = [
        ("up", "three"),
        ("up", "two\nlines"),
        // The caret has a line to go to first.
        ("up", "two\nlines"),
        ("up", "one"),
        ("up", "one"),
        ("down", "two\nlines"),
        ("down", "three"),
        ("down", ""),
        ("down", ""),
        ("up", "three"),
    ];
    for (i, (key, expected)) in steps.into_iter().enumerate() {
        w.simulate_keystrokes(key);
        assert_eq!(draft(&chat, w), expected, "step {i}");
    }
    // Changed words are the user's own.
    w.simulate_input("!");
    w.simulate_keystrokes("up");
    assert_eq!(draft(&chat, w), "three!");
    assert_eq!(kept(&chat, w), "three!");
}

#[gpui::test]
fn every_queued_message_can_be_changed_while_the_queue_goes_on(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    chat.update(w, |c, _| c.thread.use_program(program(tmp.path())));
    w.simulate_input("first");
    click(w, "send");
    wait(&chat, w, begun);
    for text in ["second", "third", "fourth"] {
        w.simulate_input(text);
        click(w, "queue");
    }
    w.simulate_input("unsent");
    let order = |w: &mut VisualTestContext| {
        chat.read_with(w, |c, _| {
            c.thread
                .queue()
                .previews()
                .map(|(n, ..)| n)
                .collect::<Vec<_>>()
        })
    };
    click(w, "queue-up-2");
    assert_eq!(order(w), [0, 2, 1]);
    click(w, "queue-down-2");
    assert_eq!(order(w), [0, 1, 2]);
    click(w, "queue-remove-1");
    click(w, "queue-edit-2");
    w.simulate_input(" and last");
    // The new words count only once they are saved.
    w.simulate_keystrokes("escape");
    click(w, "queue-edit-2");
    w.simulate_input(", changed");
    w.simulate_keystrokes("enter");
    w.simulate_input("!");
    assert_eq!(draft(&chat, w), "unsent!");
    chat.read_with(w, |c, _| assert!(!c.thread.queue().paused()));

    // A choice that changes back leaves a paused queue, which can go on at once.
    for row in ["permissions-auto", "permissions-manual"] {
        click(w, "choose-permissions");
        click(w, row);
    }
    chat.read_with(w, |c, _| assert!(c.thread.queue().paused()));
    click(w, "queue-resume");
    chat.read_with(w, |c, _| assert!(!c.thread.queue().paused()));
    fs::write(tmp.path().join("release"), "").unwrap();
    wait(&chat, w, |c| c.turns().len() == 3 && !c.thread.busy());
    let sent = prompts(tmp.path());
    assert!(sent[1].contains("second") && sent[2].contains("fourth, changed"));
    chat.update(w, |c, _| c.shutdown());
}

#[gpui::test]
fn closing_keeps_the_words_of_a_message_that_is_being_rewritten(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let (chat, w) = open(cx, Record::new(tmp.path().into()), &worker);
    chat.update(w, |c, _| c.thread.use_program(program(tmp.path())));
    w.simulate_input("first");
    click(w, "send");
    wait(&chat, w, begun);
    w.simulate_input("second");
    click(w, "queue");
    click(w, "queue-edit-0");
    w.simulate_input(", longer");
    chat.update(w, |c, _| c.shutdown());
    let text = chat.read_with(w, |c, _| {
        let read = |thread: &Thread| Some(thread.queue().message(0)?.text.clone());
        c.thread.read(read)
    });
    assert_eq!(text.as_deref(), Some("second, longer"));
}

fn with_files<'a>(
    cx: &'a mut TestAppContext,
    root: &Path,
    files: &[&str],
    worker: &Worker,
) -> (Entity<Chat>, &'a mut VisualTestContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    for file in files {
        let file = root.join(file);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "").unwrap();
    }
    open(cx, Record::new(root.into()), worker)
}

#[gpui::test]
fn the_files_behind_an_at_sign_come_best_match_first(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let storage = tempfile::tempdir().unwrap();
    let worker = Worker::start(storage.path().into());
    let mut files: Vec<_> = (0..9).map(|i| format!("a{i}/store/notes.txt")).collect();
    files.push("z/deep/store.rs".into());
    let files: Vec<_> = files.iter().map(String::as_str).collect();
    let (chat, w) = with_files(cx, tmp.path(), &files, &worker);
    let found = |w: &VisualTestContext| {
        chat.read_with(w, |chat, _| {
            let found = chat.mentions.found.iter();
            found.map(|found| found.name()).collect::<Vec<_>>()
        })
    };
    w.simulate_input("@store");
    w.run_until_parked();
    // The folders of that name, the file of that name, then what is inside.
    let list = found(w);
    assert_eq!(list.len(), 9 + 1 + 9);
    assert_eq!(list[0], "a0/store/");
    assert_eq!(list[9], "z/deep/store.rs");
    assert_eq!(list[10], "a0/store/notes.txt");
    // The keyboard reaches the ones out of view, and brings them in.
    for _ in 0..9 {
        w.simulate_keystrokes("down");
    }
    w.run_until_parked();
    let menu = w.debug_bounds("mentions").unwrap();
    let row = w.debug_bounds("mention-9").unwrap();
    assert!(row.top() >= menu.top() && row.bottom() <= menu.bottom());
    w.simulate_keystrokes("tab");
    assert_eq!(draft(&chat, w), "@z/deep/store.rs ");
    w.simulate_input("@a3");
    w.run_until_parked();
    w.simulate_keystrokes("tab");
    assert_eq!(draft(&chat, w), "@z/deep/store.rs @a3/ ");
}

#[gpui::test]
fn a_colon_expands_an_approved_project_skill_into_an_unsent_draft(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let file = ".claude/skills/bake/SKILL.md";
    let (chat, w) = with_files(cx, tmp.path(), &[file], &worker);
    fs::write(
        tmp.path().join(file),
        "---\nname: bake\n---\nRead the recipe.\n",
    )
    .unwrap();
    w.simulate_input("At 12:30 :ba");
    w.run_until_parked();
    assert!(w.debug_bounds("mention-0").is_none());
    chat.update(w, |chat, cx| chat.set_instructions(Some(true), cx));
    w.simulate_input("ke");
    w.run_until_parked();
    assert!(w.debug_bounds("mention-0").is_some());
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    assert_eq!(draft(&chat, w), "At 12:30 Read the recipe. ");
    w.simulate_input(":bak");
    w.run_until_parked();
    fs::remove_file(tmp.path().join(file)).unwrap();
    w.simulate_keystrokes("tab");
    w.run_until_parked();
    assert_eq!(draft(&chat, w), "At 12:30 Read the recipe. :bak");
    assert!(w.debug_bounds("mentions-limit").is_some());
    chat.read_with(w, |chat, _| assert!(chat.turns().is_empty()));
}

#[gpui::test]
fn a_slash_at_the_start_lists_the_commands_of_the_user(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let storage = tempfile::tempdir().unwrap();
    let worker = Worker::start(storage.path().into());
    let (chat, w) = with_files(cx, tmp.path(), &["bakery.md"], &worker);
    let command = |name: &str, about: &str| ListedCommand {
        name: name.into(),
        description: about.into(),
        hint: String::new(),
        builtin: false,
    };
    let list = |w: &mut VisualTestContext, own, commands: Vec<ListedCommand>| {
        w.update(|_, cx| {
            cx.update_global(|catalog: &mut Catalog, _| {
                let mut group = catalog.groups()[0].clone();
                assert_eq!(group.provider, Provider::Claude);
                group.commands = commands;
                catalog.set_own(own);
                catalog.accept(Provider::Claude, Ok(vec![group]));
            });
        });
        w.run_until_parked();
    };
    let clear = |w: &mut VisualTestContext| w.simulate_keystrokes("secondary-a backspace");

    // They are off, and the menu is where someone looks for them.
    w.simulate_input("/");
    w.run_until_parked();
    assert!(w.debug_bounds("turn-on-skills").is_some());
    // It may be the name of one, typed from memory.
    w.simulate_input("deploy");
    w.run_until_parked();
    assert!(w.debug_bounds("turn-on-skills").is_some());
    clear(w);
    w.simulate_input("/Users/");
    w.run_until_parked();
    assert!(w.debug_bounds("mentions").is_none(), "this is a path");
    clear(w);

    let commands = vec![
        command("bakery:open", "Open the shop"),
        command("bread", "Bake"),
        command("clean", "Clean the bakery"),
    ];
    list(w, Own::Skills, commands);
    w.simulate_input("/b");
    w.run_until_parked();
    assert!(w.debug_bounds("turn-on-skills").is_none());
    let found = chat.read_with(w, |chat, _| {
        let found = chat.mentions.found.iter();
        found.map(|found| found.name()).collect::<Vec<_>>()
    });
    // Its own name comes before its plugin and what it is for.
    assert_eq!(found, ["/bread", "/bakery:open", "/clean"]);
    w.simulate_keystrokes("down enter");
    assert_eq!(draft(&chat, w), "/bakery:open ");
    // The rest of the message is no command, and files are still found in it.
    w.simulate_input("@bak");
    w.run_until_parked();
    assert!(w.debug_bounds("mention-0").is_some());
    w.simulate_keystrokes("enter");
    assert_eq!(draft(&chat, w), "/bakery:open @bakery.md ");
    clear(w);

    // Words that only say what a command is for don't choose it. Enter would
    // otherwise put another command in place of the one that was typed.
    let selected = |w: &VisualTestContext| {
        chat.read_with(w, |chat, _| {
            let menu = &chat.mentions;
            menu.takes.then(|| menu.found[menu.selected].name())
        })
    };
    for (typed, takes) in [
        ("/shop", None),
        // It is all there, so Enter sends it.
        ("/clean", None),
        ("/clea", Some("/clean")),
        ("／clea", Some("/clean")),
    ] {
        w.simulate_input(typed);
        w.run_until_parked();
        assert!(w.debug_bounds("mention-0").is_some(), "{typed}");
        assert_eq!(selected(w).as_deref(), takes, "{typed}");
        clear(w);
    }
    // The arrow keys still reach a suggestion.
    w.simulate_input("/shop");
    w.simulate_keystrokes("down enter");
    assert_eq!(draft(&chat, w), "/bakery:open ");
    clear(w);

    // Skills may be mentioned mid-message. Picking one replaces just the token.
    w.simulate_input("Please use $bre");
    w.run_until_parked();
    assert_eq!(selected(w).as_deref(), Some("$bread"));
    w.simulate_keystrokes("tab");
    assert_eq!(draft(&chat, w), "Please use $bread ");
    clear(w);
    // A plugin command without a local file remains a provider invocation.
    w.simulate_input("Please use :op");
    w.run_until_parked();
    assert_eq!(selected(w).as_deref(), Some("$bakery:open"));
    w.simulate_keystrokes("tab");
    assert_eq!(draft(&chat, w), "Please use $bakery:open ");
    clear(w);
    w.simulate_input("Please use $bakery:op");
    w.run_until_parked();
    w.simulate_keystrokes("tab");
    assert_eq!(draft(&chat, w), "Please use $bakery:open ");
    clear(w);
    w.simulate_input(":bread");
    w.run_until_parked();
    assert_eq!(selected(w).as_deref(), Some(":bread"));
    list(w, Own::Nothing, Vec::new());
    assert_eq!(selected(w), None);
    clear(w);
    w.simulate_input("/plan");
    w.run_until_parked();
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    assert_eq!(draft(&chat, w), "");
    chat.read_with(w, |chat, _| {
        assert!(chat.turns().is_empty());
        assert_eq!(
            chat.thread.record().interaction,
            globe_core::runtime::InteractionMode::Plan
        );
    });
    // A menu that is open hears of the switch, and of another list.
    w.simulate_input("/clea");
    w.run_until_parked();
    list(w, Own::Nothing, Vec::new());
    assert!(w.debug_bounds("mention-0").is_none());
    list(w, Own::Skills, vec![command("cleanse", "Rinse")]);
    assert_eq!(selected(w).as_deref(), Some("/cleanse"));
    // Files that take the place of commands are looked for.
    w.simulate_keystrokes("secondary-a");
    w.simulate_input("@bak");
    w.run_until_parked();
    assert_eq!(selected(w).as_deref(), Some("bakery.md"));
    clear(w);
    w.simulate_input("either /b");
    w.run_until_parked();
    assert!(w.debug_bounds("mentions").is_none());
}

#[gpui::test]
fn escape_keeps_the_list_closed_until_another_at_sign(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let storage = tempfile::tempdir().unwrap();
    let worker = Worker::start(storage.path().into());
    let (chat, w) = with_files(cx, tmp.path(), &["media.css"], &worker);
    w.simulate_input("@med");
    w.run_until_parked();
    assert!(w.debug_bounds("mention-0").is_some());
    w.simulate_keystrokes("escape");
    w.simulate_input("ia");
    w.run_until_parked();
    assert!(w.debug_bounds("mentions").is_none());
    w.simulate_input(" @med");
    w.run_until_parked();
    w.simulate_keystrokes("enter");
    assert_eq!(draft(&chat, w), "@media @media.css ");
    // Addresses, package names and paths are no mentions.
    for text in ["me@media", "react@med", "node_modules/@med"] {
        w.simulate_input(text);
        w.run_until_parked();
        assert!(w.debug_bounds("mentions").is_none(), "{text}");
        w.simulate_input(" ");
    }
}

#[gpui::test]
fn a_mention_can_follow_japanese_and_finds_names_as_a_mac_stores_them(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let storage = tempfile::tempdir().unwrap();
    let worker = Worker::start(storage.path().into());
    let stored = "カ\u{3099}ラス棚.md";
    let (chat, w) = with_files(cx, tmp.path(), &[stored], &worker);
    // What the disk calls it, which not every file system leaves as it was.
    let name = fs::read_dir(tmp.path()).unwrap().next().unwrap().unwrap();
    let name = name.file_name().into_string().unwrap();
    for sign in ["@", "＠"] {
        w.simulate_keystrokes("secondary-a backspace");
        w.update(|window, cx| {
            chat.update(cx, |chat, cx| {
                let field = chat.draft(window, cx);
                let text = format!("これは{sign}ガラス");
                field.update(cx, |field, cx| field.insert(text, window, cx));
            })
        });
        w.run_until_parked();
        w.simulate_keystrokes("enter");
        assert_eq!(draft(&chat, w), format!("これは @{name} "));
    }
}

#[gpui::test]
fn pasted_and_dropped_files_go_in_as_paths_and_pictures_beside_them(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let storage = tempfile::tempdir().unwrap();
    let worker = Worker::start(storage.path().into());
    let (chat, w) = with_files(cx, tmp.path(), &["src/my plan.md"], &worker);
    let inside = tmp.path().join("src/my plan.md");
    let outside = storage.path().join("shot.png");
    let picture = super::pictures::copied();
    let [ClipboardEntry::Image(picture)] = picture.entries() else {
        panic!("one picture");
    };
    fs::write(&outside, picture.bytes()).unwrap();
    let paste_paths = |w: &mut VisualTestContext| {
        let add = w.debug_bounds("add-pictures").unwrap().center();
        w.simulate_click(
            add,
            Modifiers {
                shift: true,
                ..Default::default()
            },
        );
    };
    w.simulate_input("Look at");
    let entries = vec![
        ClipboardEntry::ExternalPaths(ExternalPaths([inside.clone()].into_iter().collect())),
        ClipboardEntry::String(gpui::ClipboardString::new("my plan.md".into())),
    ];
    w.write_to_clipboard(ClipboardItem { entries });
    paste_paths(w);
    let mut expected = String::from(r#"Look at @"src/my plan.md" "#);
    assert_eq!(draft(&chat, w), expected);

    // Anywhere in the chat will do.
    let position = point(px(300.), px(120.));
    w.simulate_event(FileDropEvent::Entered {
        position,
        paths: ExternalPaths([outside.clone()].into_iter().collect()),
    });
    w.simulate_event(FileDropEvent::Submit { position });
    w.run_until_parked();
    assert_eq!(draft(&chat, w), expected);
    let pictures = |w: &VisualTestContext| chat.read_with(w, |c, _| c.pictures.list.len());
    assert_eq!(pictures(w), 1);

    // The agent may have to change this very file, so it gets the path too.
    let logo = tmp.path().join("logo.png");
    fs::copy(&outside, &logo).unwrap();
    let paths = ExternalPaths([logo, outside.with_extension("txt")].into_iter().collect());
    let entries = vec![ClipboardEntry::ExternalPaths(paths)];
    w.write_to_clipboard(ClipboardItem { entries });
    paste_paths(w);
    w.run_until_parked();
    let text = outside.with_extension("txt");
    expected.push_str(&format!("@logo.png @{} ", text.display()));
    assert_eq!(draft(&chat, w), expected);
    assert_eq!(pictures(w), 2);
}

#[gpui::test]
fn pasted_and_dropped_files_are_copied_without_pasting_their_source_paths(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let storage = tempfile::tempdir().unwrap();
    let worker = Worker::start(storage.path().into());
    let (chat, w) = with_files(cx, tmp.path(), &["src/my plan.md"], &worker);
    let inside = tmp.path().join("src/my plan.md");
    fs::write(&inside, "My plan").unwrap();
    let outside = storage.path().join("shot.png");
    let picture = super::pictures::copied();
    let [ClipboardEntry::Image(picture)] = picture.entries() else {
        panic!("one picture");
    };
    fs::write(&outside, picture.bytes()).unwrap();
    w.simulate_input("Look at");
    let entries = vec![
        ClipboardEntry::ExternalPaths(ExternalPaths([inside.clone()].into_iter().collect())),
        ClipboardEntry::String(gpui::ClipboardString::new("my plan.md".into())),
    ];
    w.write_to_clipboard(ClipboardItem { entries });
    w.simulate_keystrokes("secondary-v");
    w.run_until_parked();
    let mut expected = String::from("Look at");
    assert_eq!(draft(&chat, w), expected);
    fs::remove_file(&inside).unwrap();
    chat.read_with(w, |c, _| {
        let folder = c.thread.read(Thread::pictures_folder).unwrap();
        assert_eq!(
            c.pictures.list[0].document_bytes(&folder).unwrap(),
            b"My plan"
        );
    });

    // Anywhere in the chat will do.
    let position = point(px(300.), px(120.));
    w.simulate_event(FileDropEvent::Entered {
        position,
        paths: ExternalPaths([outside.clone()].into_iter().collect()),
    });
    w.simulate_event(FileDropEvent::Submit { position });
    w.run_until_parked();
    assert_eq!(draft(&chat, w), expected);
    let pictures = |w: &VisualTestContext| chat.read_with(w, |c, _| c.pictures.list.len());
    assert_eq!(pictures(w), 2);

    // The agent may have to change this very file, so it gets the path too.
    let logo = tmp.path().join("logo.png");
    fs::copy(&outside, &logo).unwrap();
    fs::write(outside.with_extension("txt"), "Review").unwrap();
    let paths = ExternalPaths([logo, outside.with_extension("txt")].into_iter().collect());
    let entries = vec![ClipboardEntry::ExternalPaths(paths)];
    w.write_to_clipboard(ClipboardItem { entries });
    w.simulate_keystrokes("secondary-v");
    w.run_until_parked();
    expected.push_str(" @logo.png ");
    assert_eq!(draft(&chat, w), expected);
    assert_eq!(pictures(w), 4);
}

/// Whoever clicks into a reply while reading has not put the message aside.
#[gpui::test]
fn typing_after_a_click_on_a_reply_goes_into_the_message(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    let tmp = tempfile::tempdir().unwrap();
    let worker = Worker::start(tmp.path().join("support"));
    let mut record = Record::new(tmp.path().into());
    record
        .session
        .import_exchange("A question".into(), "An answer in some words".into());
    let (chat, w) = open(cx, record, &worker);
    w.simulate_input("Well");
    let answer = w.debug_bounds("live-answer").unwrap();
    w.simulate_click(
        answer.origin + point(px(40.), px(10.)),
        Modifiers::default(),
    );
    w.run_until_parked();
    w.simulate_keystrokes("a n d");
    w.run_until_parked();
    assert_eq!(draft(&chat, w), "Welland");
    // From then on the keyboard is there, and a shortcut stays one.
    w.simulate_input(" so");
    assert_eq!(draft(&chat, w), "Welland so");
}

#[gpui::test]
fn linked_items_keep_the_composer_and_do_not_start_or_reopen_a_watch(cx: &mut TestAppContext) {
    cx.update(crate::initialize);
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().unwrap();
    let root = project(tmp.path());
    super::worktrees::git(
        &root,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/project.git",
        ],
    );
    let worker = Worker::start(tmp.path().join("support"));
    let mut record = Record::new(root);
    record
        .session
        .import_exchange("Earlier question".into(), "Answer".into());
    let (chat, w) = open(cx, record, &worker);
    w.simulate_input("Keep this draft");
    click(w, "links");
    w.run_until_parked();
    w.simulate_input("https://github.com/acme/project/pull/78?tracking=none");
    w.simulate_keystrokes("enter");
    w.run_until_parked();
    let handle = chat.read_with(w, |chat, _| chat.thread.clone());
    assert_eq!(handle.read(|t| t.links().len()), 1);
    assert_eq!(
        handle.read(|t| t.links()[0].url.clone()),
        "https://github.com/acme/project/pull/78"
    );
    super::wait_for(w, "origin of the linked pull request", |w| {
        w.debug_bounds("watch-link-0").is_some()
    });
    click(w, "watch-link-0");
    w.run_until_parked();
    assert!(!handle.read(Thread::watching));
    click(w, "watch-merged-0");
    w.run_until_parked();
    assert!(handle.read(|t| t.links()[0].until_merged()));
    click(w, "unwatch-link-0");
    w.run_until_parked();
    assert!(!handle.read(Thread::watching));
    click(w, "unlink-0");
    w.run_until_parked();
    assert!(handle.read(|t| t.links().is_empty()));
    click(w, "tool-back");
    w.run_until_parked();
    assert_eq!(draft(&chat, w), "Keep this draft");
}
