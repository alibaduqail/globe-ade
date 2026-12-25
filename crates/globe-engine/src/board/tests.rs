//! The rules of the state, and what its file survives.

use super::{
    By::{self, Globe, User},
    Seat,
    TaskState::{self, Assigned, Blocked, Done, Dropped, Ready, Working},
    Team,
    mention::mentions,
    state::*,
};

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
    }
}

fn assigned(name: &str) -> Fact {
    Fact::Assigned {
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
        seat: Some(Seat::default()),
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
    let cells: [(Fact, &[By]); 10] = [
        (posted(None, "Hi."), &[User, MAIN]),
        (posted(Some(id), "Hi."), &[User, MAIN, own]),
        (assigned("third"), &[MAIN]),
        (moved(id, Assigned), &[MAIN]),
        (moved(id, Done), &[MAIN]),
        (moved(id, Dropped), &[MAIN, User]),
        (asked(), &[MAIN]),
        (answer, &[User]),
        (Fact::Removed { post }, &[User]),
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
    let longest = "a".repeat(24);
    assert_eq!(team(&["builder", "b_2-x", &longest]).check("sam"), Ok(()));
    let over = "a".repeat(25);
    for bad in [
        "", "Builder", "a b", "a.b", "é", &over, "main", "globe", "user", "all", "sam",
    ] {
        assert!(team(&[bad]).check("Sam").is_err(), "{bad}");
    }
    assert!(team(&["a", "a"]).check("sam").is_err());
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
fn a_mention_reaches_another_sub_agent_without_a_turn() {
    let (mut state, id) = board(Working);
    let other = TaskId(does(&mut state, MAIN, assigned("tester")));
    let post = does(
        &mut state,
        By::Task(id),
        posted(Some(id), "@tester and @main"),
    );
    assert_eq!(state.unread(Agent::Task(other)).get(&post), Some(&false));
    assert_eq!(state.unread(Agent::Main).get(&post), Some(&true));
    let quiet = does(&mut state, By::Task(id), posted(Some(id), "Halfway."));
    assert_eq!(state.unread(Agent::Main).get(&quiet), Some(&false));
}
