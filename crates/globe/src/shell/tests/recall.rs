//! The search through what was said in every thread.
use super::{
    click,
    safety::{selected, window},
};
use crate::{
    history::{History, Record, Visibility, millis},
    shell::Shell,
};
use globe_core::session::{BlockContent, Command, Event, Outcome};
use gpui::{Entity, TestAppContext, VisualTestContext};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

const SEARCH: &str = "secondary-shift-f";

/// A saved thread in which each pair is a prompt and its reply.
fn saved(root: &Path, title: &str, age: u64, turns: &[(&str, &str)]) -> Record {
    let mut record = Record::new(root.to_owned());
    record.title = title.into();
    for (block, (prompt, reply)) in turns.iter().enumerate() {
        let events = [
            Event::Sent(Command::Prompt((*prompt).into())),
            Event::BlockCompleted {
                block: serde_json::from_value(block.into()).unwrap(),
                content: BlockContent::Text((*reply).into()),
                aborted: false,
            },
            Event::TurnFinished {
                outcome: Outcome::Completed,
            },
        ];
        for event in events {
            record.session.apply(event);
        }
    }
    record.updated_ms = millis(SystemTime::now()) - age;
    record
}

/// A window whose first space has these threads on disk, none of them open. The
/// thread on screen is a new one.
fn open<'a>(
    cx: &'a mut TestAppContext,
    storage: &Path,
    records: impl Fn(&Path) -> Vec<Record>,
) -> (Entity<Shell>, &'a mut VisualTestContext) {
    cx.executor().allow_parking();
    let (shell, w) = window(cx);
    let root: PathBuf = shell.read_with(w, |s, _| s.spaces[0].project.root.clone());
    let history = History::new(storage.into());
    for record in records(&root) {
        history.save(&record).unwrap();
    }
    // Text in the composer keeps the new thread on screen.
    w.simulate_input("draft");
    load(&shell, storage, w);
    (shell, w)
}

/// Lists the threads that are on disk.
fn load(shell: &Entity<Shell>, storage: &Path, w: &mut VisualTestContext) {
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.use_storage(storage.into(), window, cx);
            s.load_threads(0, window, cx);
            s.engine.finish_saving();
        })
    });
    w.run_until_parked();
}

/// Lets the search read and answer.
fn rest(w: &mut VisualTestContext) {
    for _ in 0..4 {
        w.executor().advance_clock(Duration::from_millis(500));
        w.run_until_parked();
    }
}

/// The thread on screen, once its transcript is here and has been searched: its
/// name, the match the user is at, and how many there are.
fn landed(shell: &Entity<Shell>, w: &mut VisualTestContext) -> (String, Option<usize>, usize) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        rest(w);
        let (title, (at, count)) = selected(shell, w).read_with(w, |chat, cx| {
            (chat.summary().title.into_owned(), chat.find_state(cx))
        });
        if count > 0 {
            return (title, at, count);
        }
        assert!(Instant::now() < deadline, "nothing found in {title}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn rows(shell: &Entity<Shell>, w: &VisualTestContext) -> Vec<String> {
    shell.read_with(w, |s, cx| s.recalled_rows(cx))
}

fn opened(shell: &Entity<Shell>, w: &VisualTestContext) -> usize {
    shell.read_with(w, |s, cx| {
        let threads = s.spaces[0].threads.iter();
        let read = |t: &&Entity<crate::chat::Chat>| t.read(cx).has_transcript();
        threads.filter(read).count()
    })
}

#[gpui::test]
fn recall_finds_snoozed_messages_but_skips_archived_threads(cx: &mut TestAppContext) {
    let storage = tempfile::tempdir().unwrap();
    let (shell, w) = open(cx, storage.path(), |root| {
        let mut snoozed = saved(root, "Later", 2_000, &[("Question", "Fennel seeds")]);
        snoozed.visibility = Visibility::Snoozed { until_ms: None };
        let mut archived = saved(root, "Fennel", 1_000, &[("Question", "Fennel seeds")]);
        archived.visibility = Visibility::Archived;
        vec![archived, snoozed]
    });
    w.simulate_keystrokes(SEARCH);
    w.simulate_input("fennel");
    rest(w);
    assert_eq!(rows(&shell, w), ["Later", "Agent: Fennel seeds"]);
}

#[gpui::test]
fn what_was_said_is_found_in_threads_that_were_not_opened(cx: &mut TestAppContext) {
    let storage = tempfile::tempdir().unwrap();
    let long = "Bread needs time. ".repeat(400);
    let (shell, w) = open(cx, storage.path(), |root| {
        vec![
            saved(
                root,
                "Opening hours",
                1_000,
                &[("When do we close?", "At six, and at four on **Saturday**.")],
            ),
            saved(
                root,
                "A starter",
                90_000_000,
                &[
                    ("How do I bake?", &long),
                    (
                        "Which flour?",
                        "Rye. We decided on Rye flour for the starter.",
                    ),
                    ("Thanks", &long),
                ],
            ),
        ]
    });
    let before = opened(&shell, w);
    w.simulate_keystrokes(SEARCH);
    rest(w);
    assert!(w.debug_bounds("recall").is_some());
    assert!(rows(&shell, w).is_empty(), "nothing is asked yet");
    w.simulate_input("rye FLOUR");
    rest(w);
    assert_eq!(
        rows(&shell, w),
        [
            "A starter",
            "Agent: Rye. We decided on Rye flour for the starter."
        ]
    );
    assert_eq!(opened(&shell, w), before, "a search opens no thread");

    // It opens the thread at that place, with the words found in it.
    w.simulate_keystrokes("enter");
    assert_eq!(landed(&shell, w), ("A starter".to_owned(), Some(0), 1));
    assert!(w.debug_bounds("recall").is_none());
    assert!(w.debug_bounds("find-bar").is_some());
    assert!(w.debug_bounds("latest").is_some(), "it is not at its end");
}

#[gpui::test]
fn a_result_split_between_rows_opens_at_the_identifier(cx: &mut TestAppContext) {
    let storage = tempfile::tempdir().unwrap();
    let reply = format!("{}unique_identifier", "x".repeat(3065));
    let (shell, w) = open(cx, storage.path(), |root| {
        vec![saved(root, "Identifiers", 1_000, &[("Find it", &reply)])]
    });
    w.simulate_keystrokes(SEARCH);
    w.simulate_input("unique_identifier");
    rest(w);
    assert!(rows(&shell, w)[1].contains("unique_identifier"));
    w.simulate_keystrokes("enter");
    assert_eq!(landed(&shell, w), ("Identifiers".to_owned(), Some(0), 1));
}

#[gpui::test]
fn words_that_are_apart_find_the_place_too(cx: &mut TestAppContext) {
    let storage = tempfile::tempdir().unwrap();
    let (shell, w) = open(cx, storage.path(), |root| {
        let reply = "The oven is broken.\nWe bake on Friday, once the oven is repaired.";
        vec![
            saved(root, "Oven", 2_000, &[("What now?", reply)]),
            // Nobody says anything about an oven here.
            saved(root, "Rota", 1_000, &[("Who works on Friday?", "Sam")]),
            saved(
                root,
                "Friday list for the oven",
                3_000,
                &[("Hello", "Hello")],
            ),
        ]
    });
    w.simulate_keystrokes(SEARCH);
    w.simulate_input("friday oven");
    rest(w);
    let found = rows(&shell, w);
    assert_eq!(found[0], "Oven");
    assert!(found[1].contains("We bake on Friday"), "{found:?}");
    assert_eq!(found[2], "Friday list for the oven");
    assert_eq!(found.len(), 3);
    // A thread with that name was listed first, before the others were read. The
    // place that was found since is still what Enter opens.
    w.simulate_keystrokes("enter");
    // The thread's own search finds whole phrases, so it gets the longest word.
    assert_eq!(landed(&shell, w), ("Oven".to_owned(), Some(0), 1));
}

#[gpui::test]
fn the_place_that_was_chosen_opens_and_not_the_first_one(cx: &mut TestAppContext) {
    let storage = tempfile::tempdir().unwrap();
    let (shell, w) = open(cx, storage.path(), |root| {
        let turns = [
            ("One", "Let the dough rest."),
            ("Two", "Let the dough rest longer."),
            ("Three", "Let the dough rest all night."),
        ];
        vec![saved(root, "Dough", 1_000, &turns)]
    });
    w.simulate_keystrokes(SEARCH);
    w.simulate_input("dough rest");
    rest(w);
    assert_eq!(rows(&shell, w).len(), 4);
    w.simulate_keystrokes("down down enter");
    assert_eq!(landed(&shell, w), ("Dough".to_owned(), Some(2), 3));
}

/// At launch the projects are read one after another.
#[gpui::test]
fn threads_that_are_listed_later_are_searched_too(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let storage = tempfile::tempdir().unwrap();
    let (shell, w) = window(cx);
    let root = shell.read_with(w, |s, _| s.spaces[0].project.root.clone());
    let record = saved(&root, "Oven", 1_000, &[("Bake", "With a poolish")]);
    History::new(storage.path().into()).save(&record).unwrap();
    w.simulate_keystrokes(SEARCH);
    w.simulate_input("poolish");
    rest(w);
    assert!(rows(&shell, w).is_empty());
    load(&shell, storage.path(), w);
    rest(w);
    assert_eq!(rows(&shell, w), ["Oven", "Agent: With a poolish"]);
    // The empty thread that had the keyboard is gone. Its place is taken.
    w.simulate_keystrokes("escape");
    w.simulate_input("hello");
    let chat = selected(&shell, w);
    assert_eq!(chat.read_with(w, |chat, cx| chat.typed(cx)), "hello");
}

#[gpui::test]
fn the_search_gives_the_keyboard_back_and_the_command_bar_hands_over(cx: &mut TestAppContext) {
    let storage = tempfile::tempdir().unwrap();
    let (shell, w) = open(cx, storage.path(), |root| {
        vec![saved(root, "Oven", 1_000, &[("Bake", "With a poolish")])]
    });
    let typed = |w: &VisualTestContext| {
        let chat = selected(&shell, w);
        chat.read_with(w, |chat, cx| chat.typed(cx))
    };
    w.simulate_keystrokes(SEARCH);
    w.simulate_input("anything");
    w.simulate_keystrokes("escape");
    assert!(w.debug_bounds("recall").is_none());
    w.simulate_input(" more");
    assert_eq!(typed(w), "draft more");
    // The same key closes it again.
    w.simulate_keystrokes(SEARCH);
    w.simulate_keystrokes(SEARCH);
    assert!(w.debug_bounds("recall").is_none());

    w.simulate_keystrokes("secondary-k");
    w.simulate_input("poolish");
    w.run_until_parked();
    assert!(w.debug_bounds("palette-elsewhere").is_some());
    w.simulate_keystrokes("enter");
    rest(w);
    assert!(w.debug_bounds("palette").is_none());
    assert_eq!(rows(&shell, w), ["Oven", "Agent: With a poolish"]);
    click(w, "recall-1");
    rest(w);
    let title = selected(&shell, w).read_with(w, |chat, _| chat.summary().title.into_owned());
    assert_eq!(title, "Oven");
}

#[gpui::test]
fn a_thread_that_cannot_be_read_hides_no_other(cx: &mut TestAppContext) {
    let storage = tempfile::tempdir().unwrap();
    let (shell, w) = open(cx, storage.path(), |root| {
        let turns = [("Bake", "Bread")];
        vec![
            saved(root, "Whole", 1_000, &turns),
            saved(root, "Damaged", 2_000, &turns),
        ]
    });
    let damaged = shell.read_with(w, |s, cx| {
        let mut threads = s.spaces[0].threads.iter().map(|t| t.read(cx));
        let damaged = threads.find(|t| t.summary().title == "Damaged").unwrap();
        damaged.id().to_owned()
    });
    let projects = std::fs::read_dir(storage.path().join("threads/v2")).unwrap();
    for project in projects {
        let folder = project.unwrap().path().join(&damaged);
        if folder.exists() {
            std::fs::remove_file(folder.join("snapshot.json")).unwrap();
        }
    }
    w.simulate_keystrokes(SEARCH);
    w.simulate_input("bread");
    rest(w);
    assert_eq!(rows(&shell, w), ["Whole", "Agent: Bread"]);
    let status = shell.read_with(w, |s, cx| s.recall_status(cx));
    assert!(status.starts_with("1 thread couldn’t be read."), "{status}");
}

/// Someone remembers the topic and one word of the answer.
#[gpui::test]
fn words_of_the_name_and_of_several_messages_find_a_thread_together(cx: &mut TestAppContext) {
    let storage = tempfile::tempdir().unwrap();
    let (shell, w) = open(cx, storage.path(), |root| {
        let small = [("The change is small", "Yes, and the coins are apart")];
        let phrase = [("What about small change?", "Keep it")];
        let spread = [
            ("Round the prices", "Done"),
            ("And coins?", "Whole cents, no small ones"),
            ("Thanks", "Any change is welcome"),
        ];
        vec![
            saved(root, "Coins", 1_000, &small),
            saved(root, "Till", 2_000, &spread),
            saved(root, "Purse", 3_000, &phrase),
        ]
    });
    w.simulate_keystrokes(SEARCH);
    w.simulate_input("small change");
    rest(w);
    // The phrase, then all words in one message, then all of them somewhere.
    assert_eq!(
        rows(&shell, w),
        [
            "Purse",
            "You: What about small change?",
            "Coins",
            "You: The change is small",
            "Till",
            "Agent: Whole cents, no small ones",
            "Agent: Any change is welcome",
        ]
    );
    // A word of the name needn't be said again.
    w.simulate_keystrokes("secondary-a");
    w.simulate_input("till prices");
    rest(w);
    assert_eq!(rows(&shell, w), ["Till", "You: Round the prices"]);
    w.simulate_keystrokes("enter");
    assert_eq!(landed(&shell, w), ("Till".to_owned(), Some(0), 1));
}

/// What was decided comes last.
#[gpui::test]
fn a_long_thread_lists_its_first_place_and_the_last_ones(cx: &mut TestAppContext) {
    let storage = tempfile::tempdir().unwrap();
    let (shell, w) = open(cx, storage.path(), |root| {
        let turns = [
            "Rye, wheat or spelt",
            "Rye is dark",
            "Rye it is, then",
            "Rye",
        ];
        let turns = turns.map(|prompt| (prompt, "Fine"));
        vec![saved(root, "Flour", 1_000, &turns)]
    });
    w.simulate_keystrokes(SEARCH);
    w.simulate_input("rye");
    rest(w);
    assert_eq!(
        rows(&shell, w),
        [
            "Flour",
            "You: Rye, wheat or spelt",
            "You: Rye it is, then",
            "You: Rye"
        ]
    );
}

#[gpui::test]
fn the_next_search_goes_on_where_the_last_one_ended(cx: &mut TestAppContext) {
    let storage = tempfile::tempdir().unwrap();
    let (shell, w) = open(cx, storage.path(), |root| {
        ["One", "Two", "Three"]
            .into_iter()
            .zip(1..)
            .map(|(title, age)| saved(root, title, age * 1_000, &[("Bake", "Rye bread")]))
            .collect()
    });
    w.simulate_keystrokes(SEARCH);
    w.simulate_input("bread");
    rest(w);
    // Name and place of One, then those of Two.
    w.simulate_keystrokes("down down enter");
    assert_eq!(landed(&shell, w).0, "Two");
    w.simulate_keystrokes(SEARCH);
    rest(w);
    assert_eq!(rows(&shell, w).len(), 6);
    w.simulate_keystrokes("down enter");
    assert_eq!(landed(&shell, w).0, "Three");
    // Typing replaces the last words.
    w.simulate_keystrokes(SEARCH);
    w.simulate_input("poolish");
    rest(w);
    assert!(rows(&shell, w).is_empty());
    // The command bar hands over what was typed there, not the last words.
    w.simulate_keystrokes("escape secondary-k");
    w.simulate_input("one");
    w.run_until_parked();
    assert!(w.debug_bounds("palette-said").is_some());
    w.simulate_keystrokes(SEARCH);
    rest(w);
    assert_eq!(rows(&shell, w), ["One"]);
}

/// A word of the name is often in the first message too, and says nothing new there.
#[gpui::test]
fn a_line_shows_the_word_that_its_message_was_found_for(cx: &mut TestAppContext) {
    let storage = tempfile::tempdir().unwrap();
    let far = format!(
        "Clean the grinder. {}The burr is worn.",
        "Again. ".repeat(60)
    );
    let (shell, w) = open(cx, storage.path(), |root| {
        let turns = [(&*far, "Fine"), ("And", "**Coffee** at\neight")];
        vec![
            saved(root, "Grinder notes", 1_000, &turns),
            // Nobody sees the signs and the end of a line between these.
            saved(
                root,
                "Morning",
                2_000,
                &[("When", "Bring coffee **at** eight")],
            ),
            saved(root, "Evening", 500, &[("No coffee", "Eight at most")]),
        ]
    });
    w.simulate_keystrokes(SEARCH);
    w.simulate_input("grinder burr eight");
    rest(w);
    let found = rows(&shell, w);
    assert_eq!(found.len(), 3, "{found:?}");
    assert!(found[1].contains("The burr is worn"), "{found:?}");
    assert!(found[2].contains("eight"), "{found:?}");
    w.simulate_keystrokes("secondary-a");
    w.simulate_input("coffee at eight");
    rest(w);
    let found = rows(&shell, w);
    let names: Vec<_> = found.iter().filter(|row| !row.contains(": ")).collect();
    assert_eq!(names, ["Grinder notes", "Morning", "Evening"]);
}

/// The first thread is listed by its name, and another one comes before it once that
/// has been read.
#[gpui::test]
fn the_chosen_thread_stays_chosen_while_others_are_read(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let storage = tempfile::tempdir().unwrap();
    let (shell, w) = window(cx);
    let root = shell.read_with(w, |s, _| s.spaces[0].project.root.clone());
    let history = History::new(storage.path().into());
    let turns = [("Who works on Friday?", "Sam")];
    history
        .save(&saved(&root, "Friday list", 3_000, &turns))
        .unwrap();
    load(&shell, storage.path(), w);
    w.simulate_keystrokes(SEARCH);
    w.simulate_input("friday");
    rest(w);
    w.simulate_keystrokes("down up");
    // A newer one with the same word comes in above it.
    history
        .save(&saved(&root, "Rota", 1_000, &[("Friday", "Yes")]))
        .unwrap();
    load(&shell, storage.path(), w);
    rest(w);
    let found = rows(&shell, w);
    assert!(found.len() >= 4, "{found:?}");
    w.simulate_keystrokes("enter");
    assert_eq!(landed(&shell, w).0, "Friday list");
}

/// Settings and other pages close the search. It isn't lost by that.
#[gpui::test]
fn a_search_that_another_page_closes_is_remembered(cx: &mut TestAppContext) {
    let storage = tempfile::tempdir().unwrap();
    let (shell, w) = open(cx, storage.path(), |root| {
        vec![saved(root, "Oven", 1_000, &[("Bake", "With a poolish")])]
    });
    w.simulate_keystrokes(SEARCH);
    w.simulate_input("poolish");
    rest(w);
    w.simulate_keystrokes("secondary-,");
    w.run_until_parked();
    assert!(w.debug_bounds("recall").is_none());
    w.simulate_keystrokes(SEARCH);
    rest(w);
    assert_eq!(rows(&shell, w), ["Oven", "Agent: With a poolish"]);
}
