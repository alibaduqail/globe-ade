//! Desktop behavior shared with the phone and the host.
use super::super::rows::{Answer, Row, doing};
use super::{
    Need, Place, board, draft, hear, needs, open, open_talk, said, script,
    script::{Script, posted},
    shows,
};
use crate::shell::tests::click;
use globe_engine::accounts::Provider;
use globe_engine::board::{Agent, By, End, Entry, Fact, Say, Seat, TaskId, TaskState, Team, Told};
use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext, px};

#[gpui::test]
fn an_answer_for_a_space_that_is_gone_is_ignored(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    let entry = Entry {
        seq: 1,
        at_ms: 1,
        id: "a".into(),
        by: By::Main,
        fact: posted("Hello", false),
    };
    let space = "elsewhere".to_owned();
    hear(&shell, cx, [Told::Entry { space, entry }]);
    assert!(board(&shell, cx, 0).read_with(cx, |b, _| b.state().is_none()));
    click(cx, "space-0");
}

#[gpui::test]
fn a_question_takes_one_answer_and_shows_it(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    let ask = |script: &mut Script, text: &str| {
        let options = ["Yes".to_owned(), "No".to_owned()].to_vec();
        let text = text.into();
        script.add(By::Main, Fact::Asked { text, options })
    };
    let first = ask(&mut script, "Merge it?");
    hear(&shell, cx, script.news());
    said(&shell, cx, 1);

    // Another question takes the place of this one while the button is down.
    let button = cx.debug_bounds("answer-3-1").unwrap().center();
    cx.simulate_mouse_down(button, MouseButton::Left, Modifiers::default());
    let answered = Fact::Answered {
        question: first,
        choice: 0,
    };
    script.add_as("phone", By::User, answered);
    let second = ask(&mut script, "Push it?");
    hear(&shell, cx, script.news());
    let replacement = cx.debug_bounds("answer-5-1").unwrap();
    cx.simulate_mouse_up(
        replacement.center(),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.simulate_mouse_up(button, MouseButton::Left, Modifiers::default());
    assert_eq!(said(&shell, cx, 1), []);

    click(cx, "answer-5-1");
    click(cx, "answer-5-0");
    let said_now = said(&shell, cx, 1);
    let [Say::Did { fact, id, .. }] = &said_now[..] else {
        panic!("{said_now:?}");
    };
    let answer = Fact::Answered {
        question: second,
        choice: 1,
    };
    assert_eq!(*fact, answer);
    script.add_as(id, By::User, answer);
    hear(&shell, cx, script.news());
    let rows = shell.read_with(cx, |shell, cx| {
        shell.open_channel().unwrap().read(cx).rows.clone()
    });
    let chosen = |seq, at| {
        rows.iter().any(|row| {
            matches!(row, Row::Post(line)
                if line.seq == seq && line.joined && line.answer == Some(Answer::Chosen(at)))
        })
    };
    assert!(chosen(first, 0) && chosen(second, 1));
}

#[gpui::test]
fn a_task_is_one_card_that_opens_its_thread(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    let task = script.assign("builder", "Health check");
    script.start(task, "no-such-chat");
    let id = TaskId(task);
    let report = |to, text: &str| Fact::Moved {
        task: id,
        to,
        text: text.into(),
        needs_user: false,
    };
    script.add(By::Task(id), report(TaskState::Ready, "Added GET /health."));
    hear(&shell, cx, script.news());
    let rows = shell.read_with(cx, |shell, cx| {
        shell.open_channel().unwrap().read(cx).rows.clone()
    });
    let cards: Vec<_> = rows
        .iter()
        .filter_map(|row| match row {
            Row::Post(line) => line.thread.as_ref(),
            _ => None,
        })
        .collect();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].id, id);
    assert_eq!(cards[0].state, TaskState::Ready);
    assert!(cards[0].working);
    assert_eq!(cards[0].replies, 1);
    assert_eq!(
        rows.len(),
        5,
        "a day, three posts and the assignment: {rows:?}"
    );

    click(cx, "task-card-3");
    assert!(shows(cx, "task-thread"));
    assert!(shows(cx, "task-prompt"));
    assert!(shows(cx, "open-task-chat"));
    cx.simulate_input("Nice");
    said(&shell, cx, 1);
    cx.simulate_keystrokes("enter");
    assert!(said(&shell, cx, 1).is_empty());
    click(cx, "board-confirm");
    let said_now = said(&shell, cx, 1);
    assert!(
        matches!(&said_now[..], [Say::Did { fact: Fact::Posted { task: Some(to), .. }, .. }] if *to == id)
    );

    // Dropping asks once.
    click(cx, "drop-task");
    click(cx, "drop-no");
    assert_eq!(said(&shell, cx, 1), []);
    click(cx, "drop-task");
    click(cx, "drop-yes");
    let said_now = said(&shell, cx, 1);
    let [Say::Did { fact, .. }] = &said_now[..] else {
        panic!("{said_now:?}");
    };
    assert_eq!(*fact, report(TaskState::Dropped, ""));
    script.add(By::User, fact.clone());
    hear(&shell, cx, script.news());
    assert!(shows(cx, "task-closed") && !shows(cx, "board-composer"));
    click(cx, "task-back");
    assert!(shows(cx, "main-chat"));
}

#[gpui::test]
fn a_task_without_a_chat_yet_is_starting(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    let task = TaskId(script.assign("builder", "Health check"));
    let took = Fact::Took {
        to: Agent::Task(task),
        seat: Default::default(),
        starts: true,
        entries: Vec::new(),
    };
    let step = script.add(By::Globe, took);
    hear(&shell, cx, script.news());
    let now = |cx: &VisualTestContext| {
        let board = board(&shell, cx, 1);
        board.read_with(cx, |board, _| doing(board, task, board.task(task).unwrap()))
    };
    assert_eq!(now(cx), "Starting");
    click(cx, "task-card-3");
    assert!(!shows(cx, "open-task-chat"));
    let thread = "a-chat".into();
    script.add(By::Globe, Fact::Carried { step, thread });
    hear(&shell, cx, script.news());
    assert_eq!(now(cx), "Working");
    assert!(shows(cx, "open-task-chat"));
}

#[gpui::test]
fn a_memory_that_the_host_cannot_read_is_not_saved_over(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    // A team that was refused says nothing about the memory.
    hear(&shell, cx, [script.board(), script.refuse(None, "No.")]);
    let board = board(&shell, cx, 1);
    let unreadable =
        |cx: &VisualTestContext| board.read_with(cx, |board, _| board.memory_unreadable());
    assert!(!unreadable(cx));
    script.readable = false;
    hear(&shell, cx, [script.board()]);
    assert!(unreadable(cx));
    said(&shell, cx, 1);
    board.update(cx, |board, cx| {
        board.save_memory("Mine".into(), "".into(), cx)
    });
    assert_eq!(said(&shell, cx, 1), []);
    // It can be read again.
    script.memory = "Theirs".into();
    hear(&shell, cx, [script.memory()]);
    assert!(!unreadable(cx));
}

#[gpui::test]
fn a_mention_leaves_once_the_user_answered_there(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    let task = TaskId(script.assign("builder", "Health check"));
    let within = |text: String, needs_user| Fact::Posted {
        task: Some(task),
        text,
        needs_user,
        reply: None,
    };
    // A report as long as agents write them stays small in the list.
    let report = format!("@sam it is done.\n\n{}", "- One more line\n".repeat(40));
    let by = By::Task(task);
    let mention = script.add(by, within(report, true));
    let options = vec!["Yes".to_owned()];
    let text = "Merge it?".into();
    let question = script.add(By::Main, Fact::Asked { text, options });
    cx.deactivate_window();
    hear(&shell, cx, script.news());
    click(cx, "needs");
    let row = cx.debug_bounds("need-4").unwrap();
    assert!(row.size.height < px(180.), "{row:?}");
    // The answer comes from a phone, in the task's thread.
    script.add(By::User, within("Thanks".into(), false));
    hear(&shell, cx, script.news());
    assert!(mention < question);
    assert_eq!(needs(&shell, cx, 1), [Need::Question(question)]);
}

#[gpui::test]
fn posts_in_a_row_show_their_author_once(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    script.add(By::Main, posted("The fix is in.", false));
    script.now += 10 * 60_000;
    script.add(By::Main, posted("And the tests pass.", false));
    let task = script.assign("builder", "Health check");
    let (branch, folder) = ("globe/health".into(), "/tmp/health".into());
    let task = TaskId(task);
    let placed = Fact::Placed {
        task,
        branch,
        folder,
    };
    script.add(By::Globe, placed);
    hear(&shell, cx, script.news());
    let joined = shell.read_with(cx, |shell, cx| {
        let channel = shell.open_channel().unwrap();
        let rows = channel.read(cx).rows.iter().filter_map(|row| match row {
            Row::Post(line) => Some(line.joined),
            _ => None,
        });
        rows.collect::<Vec<_>>()
    });
    assert_eq!(joined, [false, false, true, false, true]);
    click(cx, "task-card-5");
    assert!(shows(cx, "task-branch"));
}

#[gpui::test]
fn an_agent_goes_by_the_seat_it_runs_as(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    let mut seat = Seat {
        name: "builder".into(),
        title: "Builder".into(),
        ..Seat::default()
    };
    let mut team = Team {
        seats: vec![seat.clone()],
        ..Team::default()
    };
    let board = board(&shell, cx, 1);
    let set = |team: &Team, cx: &mut VisualTestContext| {
        board.update(cx, |board, cx| board.set_team(team.clone(), "sam", cx));
    };
    let label = |id, cx: &VisualTestContext| {
        board.read_with(cx, |board, _| board.label(Agent::Task(TaskId(id))))
    };
    set(&team, cx);
    script.team = team.clone();
    let task = script.assign("builder", "Health check");
    hear(&shell, cx, script.news());
    assert_eq!(label(task, cx), "Claude Builder");
    script.start(task, "health-chat");
    hear(&shell, cx, script.news());

    // The one that works now is still Claude's.
    seat.model.provider = Provider::Codex;
    team.seats = vec![seat];
    set(&team, cx);
    assert_eq!(label(task, cx), "Claude Builder");
    let next = script.assign("builder-2", "Docs");
    hear(&shell, cx, script.news());
    assert_eq!(label(next, cx), "Codex Builder (2)");
    team.seats.clear();
    set(&team, cx);
    assert_eq!(label(next, cx), "builder-2");

    // The logo changes in the middle of a run of posts, so the name comes again.
    script.begin(Agent::Main, "one");
    script.add(By::Main, posted("One.", false));
    let (who, how, why) = (Agent::Main, End::Done, String::new());
    script.add(By::Globe, Fact::Ended { who, how, why });
    script.team.main.model.provider = Provider::Codex;
    script.begin(Agent::Main, "two");
    script.add(By::Main, posted("Two.", false));
    script.add(By::Main, posted("Three.", false));
    hear(&shell, cx, script.news());
    let joined = shell.read_with(cx, |shell, cx| {
        let rows = &shell.open_channel().unwrap().read(cx).rows;
        let rows = rows.iter().filter_map(|row| match row {
            Row::Post(line) => Some(line.joined),
            _ => None,
        });
        rows.collect::<Vec<_>>()
    });
    assert_eq!(joined[joined.len() - 3..], [false, false, true]);
}

#[gpui::test]
fn a_mention_in_a_row_keeps_the_column_of_the_post_above(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    script.add(By::Main, posted("Done.", false));
    script.add(By::Main, posted("@sam have a look.", true));
    hear(&shell, cx, script.news());
    let left = |cx: &mut VisualTestContext, id| cx.debug_bounds(id).unwrap().left();
    assert_eq!(left(cx, "words-4"), left(cx, "words-3"));
    assert!(left(cx, "mention-4") < left(cx, "words-4"));
}

#[gpui::test]
fn the_desktop_keeps_quiet_task_updates_and_drop_reasons_in_their_task(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    let task = TaskId(script.assign("builder", "Health check"));
    script.start(task.0, "builder-chat");
    let note = script.add(
        By::Globe,
        Fact::Ended {
            who: Agent::Task(task),
            how: End::Failed,
            why: String::new(),
        },
    );
    let update = script.add(
        By::Task(task),
        Fact::Posted {
            task: Some(task),
            text: "I checked the database.".into(),
            needs_user: false,
            reply: None,
        },
    );
    let reason = script.add(
        By::Main,
        Fact::Moved {
            task,
            to: TaskState::Dropped,
            text: "The fix landed elsewhere.".into(),
            needs_user: false,
        },
    );
    hear(&shell, cx, script.news());
    let board = board(&shell, cx, 1);
    board.read_with(cx, |board, _| {
        let rows = |place| super::super::rows::rows(board, place, &jiff::tz::TimeZone::UTC);
        for place in [Place::Main, Place::Task(task)] {
            let rows = rows(place);
            for seq in [update, reason] {
                let shown = rows
                    .iter()
                    .any(|row| matches!(row, Row::Post(line) if line.seq == seq));
                assert_eq!(shown, place == Place::Task(task));
            }
            let has_note = rows
                .iter()
                .any(|row| matches!(row, &Row::Note { seq, .. } if seq == note));
            assert_eq!(has_note, place == Place::Task(task));
        }
        assert!(board.needs().is_empty());
    });
}

#[gpui::test]
fn unsent_text_is_saved_until_the_host_has_it(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    let storage = tempfile::tempdir().unwrap();
    let file = storage.path().join("spaces.json");
    shell.update(cx, |shell, _| shell.preferences = Some(file.clone()));
    let saved = |cx: &mut VisualTestContext| {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(300));
        cx.run_until_parked();
        shell.read_with(cx, |s, _| s.saver.finish());
        let saved = crate::spaces::Settings::load(&file).unwrap();
        saved.projects[1].profile.board.drafts.clone()
    };
    cx.simulate_input("Half a thought");
    assert_eq!(saved(cx), [(0, "Half a thought".to_owned())].into());

    // The next window makes its views from what was saved.
    click(cx, "talk");
    shell.update(cx, |shell, _| shell.spaces[1].places.clear());
    click(cx, "talk");
    assert_eq!(draft(&shell, cx), "Half a thought");
    cx.simulate_input(" more");
    cx.simulate_keystrokes("enter");
    let text = "Half a thought more";
    assert_eq!(saved(cx), [(0, text.to_owned())].into());
    click(cx, "board-confirm");
    let said = said(&shell, cx, 1);
    let Some(Say::Did { id, .. }) = said.last() else {
        panic!("{said:?}")
    };
    script.add_as(id, By::User, posted(text, false));
    hear(&shell, cx, script.news());
    assert_eq!(draft(&shell, cx), "");
    assert_eq!(saved(cx), Default::default());
}

#[gpui::test]
fn a_mention_is_seen_only_in_front_of_the_user(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    let storage = tempfile::tempdir().unwrap();
    let file = storage.path().join("spaces.json");
    shell.update(cx, |shell, _| shell.preferences = Some(file.clone()));
    cx.deactivate_window();
    let seq = script.add(By::Main, posted("@sam it is ready", true));
    hear(&shell, cx, script.news());
    assert_eq!(needs(&shell, cx, 1), [Need::Mention(seq)]);
    assert!(!file.exists());
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    assert_eq!(needs(&shell, cx, 1), []);
    shell.read_with(cx, |s, _| s.saver.finish());
    let saved = crate::spaces::Settings::load(&file).unwrap();
    assert_eq!(
        (
            saved.projects[0].profile.board.seen,
            saved.projects[1].profile.board.seen
        ),
        (0, seq)
    );
}

#[gpui::test]
fn needs_you_gathers_every_space_and_answers_there(cx: &mut TestAppContext) {
    let (shell, mut two, cx) = open_talk(cx);
    let mut one = script(&shell, cx, 0);
    let task = one.assign("builder", "Health check");
    let mention = Fact::Posted {
        task: Some(TaskId(task)),
        text: "@sam which port?".into(),
        needs_user: true,
        reply: None,
    };
    one.add(By::Task(TaskId(task)), mention);
    hear(&shell, cx, [one.board()]);
    click(cx, "needs");
    assert!(shows(cx, "needs-space-0") && shows(cx, "need-2"));
    assert!(!shows(cx, "needs-space-1"));

    let options = ["Yes".to_owned(), "No".to_owned()].to_vec();
    let text = "Merge it?".into();
    let asked = two.add(By::Main, Fact::Asked { text, options });
    hear(&shell, cx, two.news());
    assert!(shows(cx, "needs-space-1"));
    said(&shell, cx, 1);
    click(cx, "answer-3-0");
    let said_now = said(&shell, cx, 1);
    let [Say::Did { id, fact, .. }] = &said_now[..] else {
        panic!("{said_now:?}");
    };
    let choice = 0;
    assert_eq!(
        *fact,
        Fact::Answered {
            question: asked,
            choice
        }
    );
    two.add_as(id, By::User, fact.clone());
    hear(&shell, cx, two.news());
    assert!(!shows(cx, "needs-space-1"));

    // The mention is in the thread of a task in the other space.
    cx.update(|window, _| window.activate_window());
    click(cx, "need-open-2");
    assert!(shows(cx, "task-thread"));
    assert_eq!(shell.read_with(cx, |shell, _| shell.active), 0);
    assert_eq!(needs(&shell, cx, 0), []);
    click(cx, "needs");
    assert!(shows(cx, "needs-empty"));
}

#[gpui::test]
fn a_changed_model_reaches_the_host_and_a_username_every_board(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    let mut project = script(&shell, cx, 1);
    hear(&shell, cx, [project.board()]);
    for space in [0, 1] {
        said(&shell, cx, space);
    }
    let model = crate::models::Model {
        provider: Provider::Codex,
        ..Default::default()
    };
    shell.update(cx, |shell, cx| shell.apply_default(1, model.clone(), cx));
    assert_eq!(said(&shell, cx, 0), []);
    assert!(matches!(said(&shell, cx, 1).as_slice(),
        [Say::Team { team, .. }] if team.main.model == model));
    hear(&shell, cx, [project.board()]);
    // Once the owner opens the board, an ordinary chat change cannot redirect it.
    click(cx, "talk");
    shell.update(cx, |shell, cx| {
        shell.apply_default(1, crate::models::Model::default(), cx)
    });
    hear(
        &shell,
        cx,
        [Told::Name {
            name: Some("sam".into()),
            problem: None,
        }],
    );
    for space in [0, 1] {
        assert_eq!(said(&shell, cx, space), []);
        assert_eq!(
            board(&shell, cx, space).read_with(cx, |b, _| b.user().to_owned()),
            "sam"
        );
    }
    assert_eq!(
        board(&shell, cx, 1).read_with(cx, |b, _| b.team().main.model.clone()),
        model
    );
}

#[gpui::test]
fn a_chat_that_waits_for_a_permission_is_listed_and_opens(cx: &mut TestAppContext) {
    use globe_core::session::{Ask, Command, Event};
    let (shell, mut script, cx) = open_talk(cx);
    let chat = shell.read_with(cx, |s, _| s.spaces[0].threads[0].clone());
    let events = vec![
        Event::Sent(Command::Prompt("Check the changes".into())),
        Event::TurnStarted {
            session: serde_json::from_value("s1".into()).unwrap(),
            model: "model".into(),
            cwd: "/".into(),
        },
        Event::RequestOpened {
            request: serde_json::from_value("r1".into()).unwrap(),
            call: serde_json::from_value("c1".into()).unwrap(),
            ask: Ask::Permission {
                tool: "Bash".into(),
                input: serde_json::json!({}),
                description: None,
                grants: Vec::new(),
                why: Default::default(),
            },
        },
    ];
    cx.update(|w, cx| chat.update(cx, |chat, cx| chat.feed(events, w, cx)));
    let question = script.add(
        By::Main,
        Fact::Asked {
            text: "Should I proceed?".into(),
            options: vec!["Yes".into(), "No".into()],
        },
    );
    hear(&shell, cx, script.news());
    assert!(shows(cx, "needs-badge"));
    click(cx, "needs");
    assert!(shows(cx, "need-thread"));
    said(&shell, cx, 1);
    click(cx, "answer-3-0");
    let sent = said(&shell, cx, 1);
    let [Say::Did { id, fact, .. }] = sent.as_slice() else {
        panic!("{sent:?}")
    };
    assert_eq!(
        *fact,
        Fact::Answered {
            question,
            choice: 0
        }
    );
    script.add_as(id, By::User, fact.clone());
    hear(&shell, cx, script.news());
    assert!(
        shows(cx, "need-thread"),
        "a board answer never grants a tool request"
    );
    click(cx, "need-thread");
    shell.read_with(cx, |shell, cx| {
        let space = &shell.spaces[0];
        assert_eq!(shell.active, 0);
        assert!(matches!(space.page, crate::shell::Page::Chat));
        assert_eq!(space.threads[space.selected], chat);
        assert!(chat.read(cx).summary().needs_attention);
    });
}
