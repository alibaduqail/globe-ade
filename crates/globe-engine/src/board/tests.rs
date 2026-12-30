//! The rules of the state, and what its file survives.

// A test may stop at the first surprise. The board itself may not.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::{
    Board,
    By::{self, Globe, User},
    Seat,
    TaskState::{self, Assigned, Blocked, Done, Dropped, Ready, Working},
    Team, Whom,
    fact::*,
    mention::mentions,
    rules::TEXT,
    state::{Post, State},
};
use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf};
use tempfile::{TempDir, tempdir};

const STATES: [TaskState; 6] = [Assigned, Working, Ready, Blocked, Done, Dropped];
const MAIN: By = By::Main;

fn entry(state: &State, by: By, fact: Fact) -> Entry {
    let seq = state.last + 1;
    Entry {
        seq,
        at_ms: seq,
        id: format!("id-{seq}"),
        by,
        fact,
    }
}

/// Applies a fact that must be allowed.
fn does(state: &mut State, by: By, fact: Fact) -> u64 {
    state.allowed(by, &fact).expect("allowed");
    let entry = entry(state, by, fact);
    state.apply(&entry);
    entry.seq
}

/// A refused fact also changes nothing if a file holds it.
fn refused(state: &State, by: By, fact: Fact) -> String {
    let why = state.allowed(by, &fact).expect_err("refused");
    let mut after = state.clone();
    after.apply(&entry(state, by, fact));
    after.last = state.last;
    // The id stays known.
    assert_eq!(after.tasks, state.tasks);
    assert_eq!(after.posts, state.posts);
    assert_eq!(after.questions, state.questions);
    assert_eq!(after.paused, state.paused);
    why
}

fn posted(task: Option<TaskId>, text: &str) -> Fact {
    Fact::Posted {
        task,
        text: text.into(),
        needs_user: false,
        reply: None,
    }
}

fn assigned(name: &str) -> Fact {
    Fact::Assigned {
        cloud: None,
        seat: "builder".into(),
        name: name.into(),
        title: "A title".into(),
        text: "The work.".into(),
    }
}

fn moved(task: TaskId, to: TaskState) -> Fact {
    Fact::Moved {
        task,
        to,
        text: "Because.".into(),
        needs_user: false,
    }
}

fn asked() -> Fact {
    Fact::Asked {
        text: "Which?".into(),
        options: vec!["One".into(), "Two".into()],
    }
}

/// Starts the task's thread, and ends that turn if `idle`.
fn start(state: &mut State, id: TaskId, idle: bool) {
    let who = Agent::Task(id);
    let took = Fact::Took {
        to: who,
        seat: Seat::default(),
        starts: true,
        entries: vec![],
    };
    let step = does(state, Globe, took);
    let thread = format!("thread-{id}");
    does(state, Globe, Fact::Carried { step, thread });
    if idle {
        let (how, why) = (End::Done, String::new());
        does(state, Globe, Fact::Ended { who, how, why });
    }
}

/// A board whose first task is in `state`, and that task.
fn board(wanted: TaskState) -> (State, TaskId) {
    let mut state = State::default();
    let id = TaskId(does(&mut state, MAIN, assigned("builder")));
    let own = By::Task(id);
    match wanted {
        Assigned => {}
        Working => start(&mut state, id, false),
        Ready | Blocked | Done => {
            start(&mut state, id, false);
            let first = if wanted == Blocked { Blocked } else { Ready };
            does(&mut state, own, moved(id, first));
            if wanted == Done {
                does(&mut state, MAIN, moved(id, Done));
            }
        }
        Dropped => drop(does(&mut state, User, moved(id, Dropped))),
    }
    assert_eq!(state.tasks[&id].state, wanted);
    (state, id)
}

#[test]
fn each_state_can_only_become_what_the_table_says() {
    let (own, other) = (By::Task(TaskId(1)), By::Task(TaskId(99)));
    let mut legal = vec![
        (Assigned, Working, Globe),
        (Blocked, Working, Globe),
        (Assigned, Blocked, Globe),
        (Working, Blocked, Globe),
        (Working, Blocked, own),
        (Working, Ready, own),
        (Ready, Assigned, MAIN),
        (Blocked, Assigned, MAIN),
        (Ready, Done, MAIN),
    ];
    for open in [Assigned, Working, Ready, Blocked] {
        legal.extend([(open, Dropped, MAIN), (open, Dropped, User)]);
    }
    for from in STATES {
        for to in STATES {
            for by in [User, Globe, MAIN, own, other] {
                let (mut state, id) = board(from);
                assert_eq!(id, TaskId(1));
                if legal.contains(&(from, to, by)) {
                    does(&mut state, by, moved(id, to));
                    assert_eq!(state.tasks[&id].state, to);
                } else {
                    let why = refused(&state, by, moved(id, to));
                    assert!(why.ends_with('.'), "{why}");
                }
            }
        }
    }
}

#[test]
fn only_the_allowed_can_write_each_fact() {
    let (mut state, id) = board(Ready);
    let other = TaskId(does(&mut state, MAIN, assigned("tester")));
    let question = does(&mut state, MAIN, asked());
    let post = does(&mut state, User, posted(None, "Hello."));
    let answer = Fact::Answered {
        question,
        choice: 1,
    };
    let (own, wrong) = (By::Task(id), By::Task(other));
    let everybody = [User, Globe, MAIN, own, wrong];
    let mark = |emoji: &str| Fact::Reacted {
        post,
        emoji: emoji.into(),
        on: true,
    };
    let cells: [(Fact, &[By]); 13] = [
        (posted(None, "Hi."), &[User, MAIN]),
        (posted(Some(id), "Hi."), &[User, MAIN, own]),
        (assigned("third"), &[MAIN]),
        (moved(id, Assigned), &[MAIN]),
        (moved(id, Done), &[MAIN]),
        (moved(id, Dropped), &[MAIN, User]),
        (asked(), &[MAIN]),
        (answer, &[User]),
        (Fact::Removed { post }, &[User]),
        (mark("👍"), &[User]),
        (mark("🦀"), &[]),
        (Fact::Pinned { post, on: true }, &[User]),
        (Fact::Paused { why: "?".into() }, &[Globe]),
    ];
    for (fact, may) in cells {
        for by in everybody {
            if may.contains(&by) {
                does(&mut state.clone(), by, fact.clone());
            } else {
                refused(&state, by, fact.clone());
            }
        }
    }
    let (working, id) = board(Working);
    for to in [Ready, Blocked] {
        does(&mut working.clone(), By::Task(id), moved(id, to));
        refused(&working, MAIN, moved(id, to));
        refused(&working, User, moved(id, to));
        refused(&working, By::Task(TaskId(9)), moved(id, to));
    }
}

#[test]
fn nothing_is_said_in_a_closed_or_unknown_task() {
    for closed in [Done, Dropped] {
        let (state, id) = board(closed);
        for by in [User, MAIN, By::Task(id)] {
            refused(&state, by, posted(Some(id), "Hi."));
            refused(&state, by, posted(Some(TaskId(77)), "Hi."));
        }
    }
}

#[test]
fn a_question_takes_one_answer_that_it_offers() {
    let mut state = State::default();
    let question = does(&mut state, MAIN, asked());
    let answer = |choice| Fact::Answered { question, choice };
    refused(&state, User, answer(2));
    does(&mut state, User, answer(1));
    assert!(state.questions.is_empty());
    refused(&state, User, answer(1));
}

#[test]
fn what_is_too_long_or_empty_is_refused_with_advice() {
    let mut state = State::default();
    let refuse = |state: &State, fact: Fact| state.limits(&fact).expect_err("over the limit");
    let long = "x".repeat(TEXT);
    assert_eq!(state.limits(&posted(None, &long)), Ok(()));
    assert!(refuse(&state, posted(None, &format!("{long}x"))).contains("Shorten"));
    refuse(&state, posted(None, " \n"));
    let titled = |title: &str| Fact::Assigned {
        cloud: None,
        seat: "builder".into(),
        name: "builder".into(),
        title: title.into(),
        text: "Work.".into(),
    };
    assert_eq!(state.limits(&titled(&"é".repeat(120))), Ok(()));
    for title in ["", "a\nb", "a\u{2028}b", &"é".repeat(121)] {
        refuse(&state, titled(title));
    }
    let ask = |options: &[&str]| Fact::Asked {
        text: "Which?".into(),
        options: options.iter().map(|o| (*o).into()).collect(),
    };
    let edge = "é".repeat(40);
    assert_eq!(state.limits(&ask(&["a", "b", "c", &edge])), Ok(()));
    let over = "é".repeat(41);
    for options in [
        &["a"][..],
        &["a", "b", "c", "d", "e"],
        &["a", "a"],
        &["a", " "],
        &["a", "b\nc"],
        &["a", &over],
    ] {
        refuse(&state, ask(options));
    }
    for n in 0..200 {
        assert_eq!(state.limits(&assigned("x")), Ok(()));
        does(&mut state, MAIN, assigned(&format!("b{n}")));
    }
    assert!(refuse(&state, assigned("x")).contains("200"));
    // A file from a build with other limits still counts.
    does(&mut state, MAIN, assigned("one-more"));
}

#[test]
fn seat_names_are_checked() {
    let team = |names: &[&str]| Team {
        seats: names
            .iter()
            .map(|name| Seat {
                name: (*name).into(),
                ..Seat::default()
            })
            .collect(),
        ..Team::default()
    };
    let longest = "a".repeat(32);
    assert_eq!(team(&["builder", "b_2-x", &longest]).check("sam"), Ok(()));
    let over = "a".repeat(33);
    for bad in [
        "", "Builder", "a b", "a.b", "é", &over, "main", "globe", "user", "all", "sam",
    ] {
        assert!(team(&[bad]).check("Sam").is_err(), "{bad}");
    }
    assert!(team(&["a", "a"]).check("sam").is_err());
    for (title, good) in [
        ("PR tester", true),
        ("Prüfer", true),
        (&"a".repeat(25), false),
        ("two\nlines", false),
    ] {
        let mut team = team(&["a"]);
        team.main.title = title.into();
        assert_eq!(team.check("sam").is_ok(), good, "{title}");
    }
}

#[test]
fn a_mention_is_a_word_outside_code_addresses_and_links() {
    for yes in [
        "@main",
        "Hey @main, look.",
        "(@main)",
        "**@main**: done",
        "@Main?",
        "It ends with @main.",
        "a `x` @main",
        "one ` backtick @main",
        "```\ncode\n```\n@main",
        "text\n    continued @main",
        "[@main](https://example.com)",
    ] {
        assert!(mentions(yes, "main"), "{yes}");
    }
    for no in [
        "main",
        "@maintainer",
        "@main-2",
        "@main_x",
        "me@main",
        "me@main.example",
        "a.@main",
        "@main.example",
        "@main/package",
        "@main@host",
        "https://example.com/@main",
        "https://example.com/?to=(@main)",
        "www.example.com/x(@main",
        "`@main`",
        "``a ` @main``",
        "```\n@main\n```",
        "~~~ text\n```\n@main",
        "> ```\n> @main\n> ```",
        "````\n```\n@main\n````",
        "    @main",
        "Text.\n\n\t@main",
        "`a\n@main`",
    ] {
        assert!(!mentions(no, "main"), "{no}");
    }
    assert!(mentions("@builder-2 look", "builder-2"));
    assert!(!mentions("@builder-2 look", "builder"));
    assert!(!mentions("@ look", ""));
}

#[test]
fn a_mention_never_exposes_a_post_to_another_task() {
    let (mut state, id) = board(Working);
    let other = TaskId(does(&mut state, MAIN, assigned("tester")));
    let post = does(
        &mut state,
        By::Task(id),
        posted(Some(id), "@tester and @main"),
    );
    assert_eq!(state.unread(Agent::Task(other)).get(&post), None);
    assert_eq!(state.unread(Agent::Main).get(&post), Some(&true));
    let quiet = does(&mut state, By::Task(id), posted(Some(id), "Halfway."));
    assert_eq!(state.unread(Agent::Main).get(&quiet), Some(&false));
}

fn answering(post: u64) -> Fact {
    Fact::Posted {
        task: None,
        text: "Yes.".into(),
        needs_user: false,
        reply: Some(post),
    }
}

fn reacted(post: u64, emoji: &str, on: bool) -> Fact {
    let emoji = emoji.into();
    Fact::Reacted { post, emoji, on }
}

#[test]
fn a_reply_or_a_mark_needs_a_post_with_words() {
    let (mut state, id) = board(Working);
    let post = does(&mut state, User, posted(None, "Hello."));
    // What the main agent hands out has words, and what Globe notes has none.
    let started = |post: &Post| matches!(post.fact, Fact::Carried { .. });
    let started = state.posts.iter().find(|(_, post)| started(post));
    let started = *started.expect("a start").0;
    for good in [post, id.0] {
        does(&mut state.clone(), MAIN, answering(good));
        does(&mut state.clone(), User, reacted(good, "🎉", true));
        does(
            &mut state.clone(),
            User,
            Fact::Pinned {
                post: good,
                on: true,
            },
        );
    }
    does(&mut state, User, Fact::Pinned { post, on: true });
    let removed = does(&mut state, User, posted(None, "Oops."));
    does(&mut state, User, Fact::Removed { post: removed });
    for bad in [removed, started, 99] {
        refused(&state, MAIN, answering(bad));
        refused(&state, User, reacted(bad, "🎉", true));
        refused(
            &state,
            User,
            Fact::Pinned {
                post: bad,
                on: true,
            },
        );
    }
    assert!(state.posts[&post].marks.pinned);
    does(&mut state, User, Fact::Removed { post });
    assert!(!state.posts[&post].marks.pinned);
}

#[test]
fn reactions_keep_one_order_and_come_off_again() {
    let mut state = State::default();
    let post = does(&mut state, MAIN, posted(None, "Done."));
    for emoji in ["👎", "👍", "👍"] {
        does(&mut state, User, reacted(post, emoji, true));
    }
    assert_eq!(state.posts[&post].marks.reactions, ["👍", "👎"]);
    does(&mut state, User, reacted(post, "👍", false));
    assert_eq!(state.posts[&post].marks.reactions, ["👎"]);
}

#[test]
fn a_post_says_which_agents_have_it() {
    let (mut state, id) = board(Working);
    let task = Agent::Task(id);
    let seen = |state: &State, post: u64| -> Vec<Agent> {
        state.posts[&post].marks.seen.iter().copied().collect()
    };
    assert_eq!(
        seen(&state, id.0),
        [task],
        "its first prompt brought the task"
    );
    let post = does(&mut state, User, posted(None, "Hello."));
    let took = |entries| Fact::Took {
        to: Agent::Main,
        seat: Seat::default(),
        starts: true,
        entries,
    };
    let step = does(&mut state, Globe, took(vec![post]));
    assert_eq!(
        seen(&state, post),
        [],
        "nobody knows yet whether it arrived"
    );
    let why = Refusal::Failed("No.".into());
    does(&mut state, Globe, Fact::Refused { step, why });
    assert_eq!(seen(&state, post), []);
    let step = does(&mut state, Globe, took(vec![post]));
    let thread = "main".into();
    does(&mut state, Globe, Fact::Carried { step, thread });
    assert_eq!(seen(&state, post), [Agent::Main]);

    let word = does(&mut state, MAIN, posted(Some(id), "@builder look."));
    assert_eq!(seen(&state, word), []);
    let read = Fact::Read {
        entries: vec![word],
    };
    does(&mut state, By::Task(id), read);
    assert_eq!(seen(&state, word), [task]);
}

#[test]
fn a_post_knows_whom_it_mentions() {
    let (mut state, first) = board(Done);
    let early = does(&mut state, MAIN, posted(None, "Thanks, @builder."));
    let second = TaskId(does(&mut state, MAIN, assigned("builder")));
    let text = "é @Sam, @MAIN and @builder, not `@main` or @nobody";
    let late = does(&mut state, MAIN, posted(Some(second), text));
    let plain = does(&mut state, MAIN, posted(Some(second), "`@main` @nobody"));
    assert!(state.posts[&early].mentions && state.posts[&late].mentions);
    assert!(!state.posts[&plain].mentions);
    let whom = |seq, text| -> Vec<(&str, Whom)> {
        let found = state.whom(seq, text, "sam").into_iter();
        found.map(|(at, whom)| (&text[at], whom)).collect()
    };
    assert_eq!(
        whom(late, text),
        [
            ("@Sam", Whom::User),
            ("@MAIN", Whom::Agent(Agent::Main)),
            ("@builder", Whom::Agent(Agent::Task(second))),
        ]
    );
    // Its name went to a later task since.
    let then = [("@builder", Whom::Agent(Agent::Task(first)))];
    assert_eq!(whom(early, "@builder"), then);
}

/// A saved board with a task and a few posts, its folder and its file.
fn saved() -> (TempDir, Board, PathBuf) {
    let folder = tempdir().expect("folder");
    let mut board = Board::open(folder.path(), "space").expect("open");
    board.add(MAIN, assigned("builder")).expect("task");
    board.user("a", posted(None, "One.")).expect("post");
    board.add(MAIN, posted(None, "Two. é")).expect("post");
    let file = folder.path().join("space/log.jsonl");
    (folder, board, file)
}

fn reopen(folder: &TempDir) -> Board {
    Board::open(folder.path(), "space").expect("open again")
}

#[test]
fn a_board_comes_back_as_it_was_and_only_its_owner_reads_it() {
    let (folder, board, file) = saved();
    assert_eq!(reopen(&folder).state, board.state);
    let mode = fs::metadata(file).expect("file").permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn an_unused_board_leaves_no_file() {
    let folder = tempdir().expect("folder");
    let board = Board::open(folder.path(), "space").expect("open");
    assert_eq!(board.state, State::default());
    assert_eq!(fs::read_dir(folder.path()).expect("list").count(), 0);
    for bad in ["", "..", "a/b"] {
        assert!(Board::open(folder.path(), bad).is_err(), "{bad}");
    }
}

#[test]
fn the_same_id_adds_nothing_even_after_a_restart() {
    let (folder, mut board, file) = saved();
    let before = fs::read(&file).expect("log");
    let again = || posted(None, "One.");
    board.user("a", again()).expect("again");
    reopen(&folder).user("a", again()).expect("again");
    assert!(reopen(&folder).user("a", posted(None, "Instead.")).is_err());
    assert_eq!(fs::read(&file).expect("log"), before);
}

#[test]
fn a_last_line_cut_anywhere_is_dropped_and_the_next_one_is_clean() {
    let (folder, board, file) = saved();
    let whole = fs::read(&file).expect("log");
    let start = whole[..whole.len() - 1].iter().rposition(|b| *b == b'\n');
    let start = start.expect("earlier lines") + 1;
    let mut earlier = board.state.posts.clone();
    earlier.remove(&3);
    for cut in start..whole.len() {
        fs::write(&file, &whole[..cut]).expect("cut");
        let mut board = reopen(&folder);
        assert_eq!(board.state.posts, earlier, "cut at {cut}");
        assert_eq!((board.state.last, board.unreadable), (2, 0));
        assert_eq!(board.add(MAIN, posted(None, "New.")), Ok(3));
        let again = reopen(&folder);
        assert_eq!(again.state, board.state);
        assert_eq!(again.unreadable, 0);
        let now = fs::read(&file).expect("log");
        assert!(now.starts_with(&whole[..start]));
    }
}

#[test]
fn a_damaged_line_keeps_its_number_and_costs_no_other() {
    let (folder, _, file) = saved();
    let whole = fs::read_to_string(&file).expect("log");
    let lines: Vec<&str> = whole.lines().collect();
    let newer = r#"{"seq":2,"at_ms":1,"id":"n","by":"user","fact":"danced","with":7}"#;
    let robot = r#"{"seq":2,"at_ms":1,"id":"n","by":"robot","fact":"posted","text":"x"}"#;
    let lying = lines[1].replacen(r#""seq":2"#, r#""seq":9"#, 1);
    let split = lines[1].replacen(',', "\n", 1);
    let damages = ["", "{", "\0\0", "null", newer, robot, &lying, &split];
    for middle in damages {
        let damaged = format!("{}\n{middle}\n{}\n", lines[0], lines[2]);
        fs::write(&file, &damaged).expect("damage");
        let mut board = reopen(&folder);
        assert_eq!(board.state.last, 3, "{middle}");
        let posts: Vec<u64> = board.state.posts.keys().copied().collect();
        assert_eq!(posts, [1, 3], "{middle}");
        assert!(board.unreadable > 0);
        assert_eq!(board.add(MAIN, posted(None, "New.")), Ok(4));
        let now = fs::read_to_string(&file).expect("log");
        assert!(now.starts_with(&damaged));
        assert_eq!(reopen(&folder).state, board.state);
    }
    // At the end, a line that can't be read still has a number.
    let end = format!("{}\n{newer}\n???\n", lines[0]);
    fs::write(&file, end).expect("damage");
    assert_eq!(reopen(&folder).state.last, 3);
}

#[test]
fn a_file_from_before_replies_means_the_same_and_is_written_the_same() {
    let line = r#"{"seq":1,"at_ms":1,"id":"a","by":"user","fact":"posted","task":null,"text":"One.","needs_user":false}"#;
    let entry: Entry = serde_json::from_str(line).expect("an old line");
    assert_eq!(entry.fact, posted(None, "One."));
    assert_eq!(serde_json::to_string(&entry).expect("a line"), line);
}

#[test]
fn a_failed_write_refuses_the_change() {
    let (folder, _, file) = saved();
    let mut board = reopen(&folder);
    let (state, bytes) = (board.state.clone(), fs::read(&file).expect("log"));
    let allow = |mode| fs::set_permissions(&file, fs::Permissions::from_mode(mode));
    allow(0o400).expect("lock");
    let why = board.add(MAIN, posted(None, "Lost."));
    let why = why.expect_err("refused");
    assert!(why.contains("couldn't save"), "{why}");
    assert_eq!(board.state, state);
    assert_eq!(fs::read(&file).expect("log"), bytes);
    allow(0o600).expect("unlock");
    assert_eq!(board.add(MAIN, posted(None, "Kept.")), Ok(4));
    assert_eq!(reopen(&folder).state, board.state);
}

#[test]
fn half_a_line_from_a_failed_write_is_cut_off_before_the_next() {
    let (folder, mut board, file) = saved();
    let mut bytes = fs::read(&file).expect("log");
    bytes.extend(b"{\"seq\":4,");
    fs::write(&file, bytes).expect("half a line");
    assert_eq!(board.add(MAIN, posted(None, "Next.")), Ok(4));
    let again = reopen(&folder);
    assert_eq!((again.unreadable, &again.state), (0, &board.state));
}

#[test]
fn the_memory_is_kept_whole_or_not_at_all() {
    let (_folder, mut board, file) = saved();
    let path = file.with_file_name("memory.md");
    assert_eq!(board.memory().expect("none yet"), "");
    let notes = "- Ask first.\n  Always.\n- Second.\n";
    board.save_memory(notes, Some("")).expect("save");
    assert_eq!(board.memory().expect("memory"), notes);
    let mode = fs::metadata(&path).expect("file").permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let full = "x".repeat(TEXT);
    let stale = board.save_memory("Mine.", Some("- Ask first.\n  Always.\n"));
    assert!(stale.is_err(), "a note came since");
    assert_eq!(board.memory().expect("memory"), notes);
    board
        .save_memory(&full, Some(notes))
        .expect("the limit itself");
    let over = board.save_memory(&format!("{full}x"), None);
    assert!(over.is_err());
    assert_eq!(board.memory().expect("memory"), full);
    fs::write(&path, format!("{full}x")).expect("oversized external edit");
    assert!(board.memory().is_err());
    assert!(board.brief().memory().is_none());
    // A file that can't be read is never written over.
    fs::write(&path, b"\xff\xfe").expect("damage");
    assert!(board.save_memory("More.", None).is_err());
    assert_eq!(fs::read(&path).expect("bytes"), b"\xff\xfe");
}

#[test]
fn damaged_complete_entries_pause_before_dispatch_but_a_torn_tail_does_not() {
    use super::Step;
    for damaged in [false, true] {
        let folder = tempdir().expect("folder");
        reopen(&folder)
            .user("one", posted(None, "Hello."))
            .expect("post");
        let path = folder.path().join("space/log.jsonl");
        let mut original = fs::read(&path).expect("log");
        if damaged {
            original.extend_from_slice(b"{\"seq\":2,\"fact\":\"future_version\"}\n");
        }
        let mut torn = original.clone();
        torn.extend_from_slice(b"{\"seq\":");
        fs::write(&path, torn).expect("torn tail");

        let mut board = reopen(&folder);
        assert_eq!(board.unreadable(), usize::from(damaged));
        let mut steps = board.steps().expect("recover");
        assert_eq!(board.state().paused, damaged);
        if damaged {
            assert!(matches!(
                steps.as_slice(),
                [Step::Alert { needed: true, .. }]
            ));
            let question = board.state().last;
            assert!(board.state.questions[&question].text.contains("history"));
            drop(board);
            board = reopen(&folder);
            assert!(board.state().paused);
            board
                .user(
                    "answer",
                    Fact::Answered {
                        question,
                        choice: 0,
                    },
                )
                .expect("resume");
            steps = board.steps().expect("continue");
        }
        assert!(matches!(
            steps.as_slice(),
            [Step::Start {
                who: Agent::Main,
                ..
            }]
        ));
        assert!(
            fs::read(&path)
                .expect("preserved history")
                .starts_with(&original)
        );
        drop(board);
        assert_eq!(reopen(&folder).steps().expect("retry"), steps);
    }
}

#[test]
fn project_memory_and_board_history_do_not_follow_links_to_other_files() {
    use std::os::unix::fs::symlink;
    for hard in [false, true] {
        let folder = tempdir().unwrap();
        let mut board = reopen(&folder);
        let target = folder.path().join("unrelated");
        fs::write(&target, "Outside the board.").unwrap();
        let dir = folder.path().join("space");
        fs::create_dir_all(&dir).unwrap();
        for name in ["memory.md", "log.jsonl"] {
            let file = dir.join(name);
            if hard {
                fs::hard_link(&target, file).unwrap();
            } else {
                symlink(&target, file).unwrap();
            }
        }
        assert!(board.memory().is_err());
        assert!(board.brief().memory().is_none());
        assert!(board.save_memory("New.", None).is_err());
        assert!(board.user("one", posted(None, "Hello.")).is_err());
        assert!(Board::open(folder.path(), "space").is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), "Outside the board.");
    }
}
