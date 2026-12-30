//! A board as a phone gets it.

#![allow(clippy::unwrap_used)]

use globe_engine::board::{Agent, Entry, Fact, Scene, Seen, TaskId};
use globe_protocol::{AuthorKind, MainState, MessageId, PostKind, limits};
use serde_json::{Value, json};

const TESTER: Agent = Agent::Task(TaskId(5));

fn id(number: u32) -> MessageId {
    let id = format!("00000000-0000-4000-8000-{number:012}");
    id.try_into().unwrap()
}

fn posted(task: Option<u64>, text: &str) -> Fact {
    Fact::Posted {
        task: task.map(TaskId),
        text: text.into(),
        needs_user: false,
        reply: None,
    }
}

fn view(scene: &Scene) -> Value {
    serde_json::to_value(scene.board.view(|_| false).unwrap()).unwrap()
}

fn news(scene: &mut Scene) -> Vec<(Entry, Vec<u64>)> {
    scene.board.news_with_receipts()
}

#[test]
fn a_board_says_who_waits_who_works_and_as_what() {
    let mut scene = Scene::at_work();
    let board = view(&scene);
    assert_eq!(board["username"], "sam");
    let main = json!({"kind": "main", "name": "Claude Orchestrator", "provider": "claude", "model": "claude-opus-5-6"});
    let tester = json!({"kind": "task", "name": "Codex PR tester", "provider": "codex", "model": "gpt-6.1-terra"});
    assert_eq!(
        board["main"],
        json!({"state": "running", "thread": "thread-1", "by": main})
    );
    assert_eq!(board["questions"][0]["by"], main);
    assert_eq!(board["questions"][0]["options"], json!(["Violet", "Blue"]));
    assert_eq!(board["mentions"][0]["by"], tester);
    assert_eq!(board["mentions"][0]["task"], 5);
    let [builder, test] = board["tasks"].as_array().unwrap().as_slice() else {
        panic!("{board}");
    };
    assert_eq!(builder["branch"], "globe/add-a-dark-mode");
    assert_eq!(
        (&builder["replies"], &test["replies"]),
        (&json!(0), &json!(1))
    );
    assert_eq!((&test["state"], &test["by"]), (&json!("working"), &tester));

    let waits = scene.board.view(|thread| thread != "thread-2").unwrap();
    assert_eq!(waits.main.state, MainState::Waiting);
    let attention: Vec<bool> = waits
        .tasks
        .iter()
        .map(|task| task.needs_attention)
        .collect();
    assert_eq!(attention, [false, true]);

    // Writing in the task answers what was asked there.
    scene.says(Some(TaskId(5)), "Yes.");
    let board = view(&scene);
    assert_eq!(board["mentions"], json!([]));
    assert_eq!(board["questions"].as_array().unwrap().len(), 1);
}

#[test]
fn before_its_first_turn_an_agent_has_the_seat_of_the_team() {
    let mut scene = Scene::default();
    let board = view(&scene);
    assert_eq!(board["main"]["state"], "idle");
    assert_eq!(board["main"]["by"]["name"], "Claude Orchestrator");
    assert!(board["main"].get("thread").is_none());
    let task = json!({"clientRequestId": "test", "seat": "codex-pr-tester", "title": "Test", "text": "Test it."});
    scene.does(Agent::Main, "task_assign", task);
    let board = view(&scene);
    assert_eq!(board["tasks"][0]["by"]["name"], "Codex PR tester");
    assert_eq!(board["tasks"][0]["by"]["provider"], "codex");
}

#[test]
fn a_question_gets_its_answer_and_both_are_told() {
    let mut scene = Scene::at_work();
    let question = *scene.board.state().questions.keys().next().unwrap();
    news(&mut scene);
    let choice = 1;
    let answer = Fact::Answered { question, choice };
    scene.board.from_phone(&id(1), answer).unwrap();
    let entries = news(&mut scene);
    let changed = scene.board.changed(&entries[0].0, entries[0].1.clone());
    let [(None, asked), (None, answer)] = &changed[..] else {
        panic!("{changed:?}");
    };
    assert_eq!(asked.id, question);
    assert!(matches!(
        asked.kind,
        PostKind::Question {
            choice: Some(1),
            ..
        }
    ));
    assert_eq!(answer.kind, PostKind::Answer { question, choice });
    assert_eq!((answer.text.as_str(), &answer.post_id), ("Blue", &None));
    // A page says the same.
    let (page, _) = scene.board.page(None, None).unwrap();
    assert!(page.contains(asked) && page.contains(answer));
}

#[test]
fn only_a_post_from_a_phone_names_its_message() {
    let mut scene = Scene::at_work();
    for _ in 0..2 {
        scene
            .board
            .from_phone(&id(2), posted(Some(4), "Use violet."))
            .unwrap();
        // Also after a restart it counts once.
        scene.restart();
    }
    scene.says(Some(TaskId(4)), "From the window.");
    let (page, earlier) = scene.board.page(Some(4), None).unwrap();
    assert!(!earlier);
    let of: Vec<_> = page
        .iter()
        .filter(|post| post.by.kind == AuthorKind::User)
        .map(|post| (post.text.as_str(), post.post_id.clone()))
        .collect();
    assert_eq!(
        of,
        [("Use violet.", Some(id(2))), ("From the window.", None)]
    );
}

#[test]
fn a_place_has_its_own_posts_in_pages() {
    let mut scene = Scene::at_work();
    let kinds = |page: Vec<globe_protocol::Post>| -> Vec<String> {
        let kind = |post| serde_json::to_value(post).unwrap()["kind"].take();
        page.iter()
            .map(|post| kind(post).as_str().unwrap().into())
            .collect()
    };
    let (main, _) = scene.board.page(None, None).unwrap();
    assert_eq!(kinds(main), ["text", "task", "task", "text", "question"]);
    let (task, _) = scene.board.page(Some(5), None).unwrap();
    assert_eq!(kinds(task), ["task", "note", "text"]);
    assert_eq!(scene.board.page(Some(6), None), None);

    for number in 0..60 {
        scene.says(None, &format!("Post {number}."));
    }
    let (latest, earlier) = scene.board.page(None, None).unwrap();
    assert!(earlier);
    assert_eq!(latest.len(), limits::BOARD_POSTS);
    assert_eq!(latest.last().unwrap().text, "Post 59.");
    let (first, earlier) = scene.board.page(None, Some(latest[0].id)).unwrap();
    assert!(!earlier);
    assert_eq!(first.len() + latest.len(), 65);
    assert!(first.last().unwrap().id < latest[0].id);

    // Long ones end the page sooner.
    for _ in 0..5 {
        scene.says(None, &"a".repeat(limits::POST_BYTES));
    }
    let (long, earlier) = scene.board.page(None, None).unwrap();
    assert_eq!((long.len(), earlier), (3, true));
}

#[test]
fn a_task_mention_and_addressed_drop_reason_reach_both_places_without_needing_the_user() {
    let mut scene = Scene::at_work();
    news(&mut scene);
    let before = scene.board.view(|_| false).unwrap();
    scene.does(
        TESTER,
        "board_post",
        json!({"text": "@main I checked the slow path."}),
    );
    let entries = news(&mut scene);
    let [(entry, receipts)] = entries.as_slice() else {
        panic!("{entries:?}");
    };
    let changed = scene.board.changed(entry, receipts.clone());
    let [(None, in_main), (Some(5), in_task)] = changed.as_slice() else {
        panic!("{changed:?}");
    };
    assert_eq!(in_main, in_task);
    assert!(!in_main.details.as_ref().unwrap().for_you);
    assert!(!scene.board.needs_alert(entry.seq));
    assert_eq!(
        scene.board.view(|_| false).unwrap().mentions,
        before.mentions
    );

    scene.does(
        Agent::Main,
        "task_review",
        json!({"task": 5, "verdict": "drop", "text": "@main This work landed elsewhere."}),
    );
    let main = scene.board.page(None, None).unwrap().0;
    let task = scene.board.page(Some(5), None).unwrap().0;
    assert_eq!(main.last(), task.last());
    assert_eq!(
        main.last().unwrap().text,
        "@main This work landed elsewhere."
    );
    assert!(main.contains(in_main));
    assert!(task.iter().any(|post| post.kind == PostKind::Note));
    assert!(main.iter().all(|post| post.kind != PostKind::Note));
}

#[test]
fn a_removed_post_loses_its_text_and_a_long_mention_is_cut() {
    let mut scene = Scene::at_work();
    scene.says(None, "Never mind.");
    let post = *scene.board.state().posts.keys().last().unwrap();
    news(&mut scene);
    scene.board.user("gone", Fact::Removed { post }).unwrap();
    let entries = news(&mut scene);
    let changed = scene.board.changed(&entries[0].0, entries[0].1.clone());
    assert!(changed[0].1.removed && changed[0].1.text.is_empty());

    let text = format!("@sam {}", "ä".repeat(5000));
    scene.does(TESTER, "board_post", json!({"text": text}));
    let board = scene.board.view(|_| false).unwrap();
    let cut = &board.mentions.last().unwrap().text;
    assert!(cut.len() <= limits::BOARD_WAITING_BYTES && cut.ends_with('…'));
}

#[test]
fn what_went_wrong_is_a_note_and_a_question_in_globes_words() {
    use globe_engine::board::End::{Done, Failed};
    let mut scene = Scene::at_work();
    let end = |who, how| Seen::Ended {
        who,
        how,
        by_user: false,
        text: "No quota.".into(),
    };
    scene.sees(end(TESTER, Done));
    scene.sees(end(Agent::Main, Failed));
    let (task, _) = scene.board.page(Some(5), None).unwrap();
    let last = task.last().unwrap();
    assert_eq!(last.text, "Codex PR tester ended its turn without a report");
    assert_eq!(
        (last.by.kind, &last.kind),
        (AuthorKind::Globe, &PostKind::Note)
    );
    let board = scene.board.view(|_| false).unwrap();
    assert!(board.paused);
    let (main, _) = scene.board.page(None, None).unwrap();
    let asked = main.last().unwrap();
    assert_eq!(asked.text, board.questions.last().unwrap().text);
    // It stays readable once the user has gone on without an answer.
    scene.says(None, "Go on.");
    let (main, _) = scene.board.page(None, None).unwrap();
    assert!(main.contains(asked));
}

#[test]
fn a_phone_hears_why_something_was_not_done() {
    use globe_protocol::ErrorCode::{Failed, InvalidMessage, NotFound, RequestClosed};
    let mut scene = Scene::at_work();
    let question = *scene.board.state().questions.keys().next().unwrap();
    let answer = |question, choice| Fact::Answered { question, choice };
    let dropped = Fact::Moved {
        task: TaskId(4),
        to: globe_engine::board::TaskState::Dropped,
        text: String::new(),
        needs_user: false,
    };
    scene.board.user("drop", dropped).unwrap();
    let cases = [
        (posted(Some(99), "Hello."), NotFound),
        (posted(Some(4), "Too late."), Failed),
        (posted(None, " "), InvalidMessage),
        (answer(question, 2), InvalidMessage),
        (answer(99, 0), RequestClosed),
    ];
    for (number, (fact, code)) in (10..).zip(cases) {
        let error = scene.board.from_phone(&id(number), fact).unwrap_err();
        assert_eq!(error.code, code);
    }
    scene.board.from_phone(&id(1), answer(question, 0)).unwrap();
    let late = scene.board.from_phone(&id(2), answer(question, 1));
    assert_eq!(late.unwrap_err().code, RequestClosed);
    // The first one is known, so sending it again is no second answer.
    scene.board.from_phone(&id(1), answer(question, 0)).unwrap();
}

#[test]
fn a_phone_receives_the_updated_post_for_each_mark() {
    let mut scene = Scene::at_work();
    scene.does(Agent::Main, "board_post", json!({"text": "Done."}));
    let post = *scene.board.state().posts.keys().last().unwrap();
    let before = view(&scene);
    news(&mut scene);
    let emoji = "👍".into();
    let on = true;
    for (id, fact) in [
        ("react", Fact::Reacted { post, emoji, on }),
        ("pin", Fact::Pinned { post, on }),
    ] {
        scene.board.user(id, fact).unwrap();
    }
    for (entry, receipts) in news(&mut scene) {
        assert!(!scene.board.changed(&entry, receipts).is_empty());
    }
    assert_eq!(view(&scene), before);
    let page = scene.board.page(None, None).unwrap().0;
    let marks = page.last().unwrap().details.as_ref().unwrap();
    assert!(marks.pinned);
    assert_eq!(marks.reactions, ["👍"]);
    let fact = Fact::Reacted {
        post,
        emoji: "✅".into(),
        on: true,
    };
    scene.board.from_phone(&id(7), fact.clone()).unwrap();
    scene.restart();
    scene.board.from_phone(&id(7), fact).unwrap();
    assert!(news(&mut scene).is_empty());
}

#[test]
fn a_phone_cannot_drop_tasks_impersonate_agents_or_change_a_retried_post() {
    let mut scene = Scene::at_work();
    let board = &mut scene.board;
    let last = board.state().last;
    let (&first, _) = board
        .state()
        .posts
        .iter()
        .find(|(_, post)| post.by == globe_engine::board::By::Task(TaskId(5)))
        .unwrap();
    for fact in [
        Fact::Began { who: TESTER },
        Fact::Moved {
            task: TaskId(5),
            to: globe_engine::board::TaskState::Dropped,
            text: String::new(),
            needs_user: false,
        },
        Fact::Removed { post: first },
        Fact::CloudTook { task: TaskId(5) },
        Fact::Posted {
            task: None,
            text: "Spoof".into(),
            needs_user: true,
            reply: None,
        },
    ] {
        assert!(board.from_phone(&id(5), fact).is_err());
    }
    assert_eq!(board.state().last, last);
    board.from_phone(&id(5), posted(None, "Original.")).unwrap();
    scene.restart();
    scene
        .board
        .from_phone(&id(5), posted(None, "Original."))
        .unwrap();
    assert!(
        scene
            .board
            .from_phone(&id(5), posted(None, "Other."))
            .is_err()
    );
    assert_eq!(scene.board.state().last, last + 1);
}

#[test]
fn a_phone_gets_read_receipts_but_no_private_memory_or_checkout_folder() {
    let mut scene = Scene::default();
    scene
        .board
        .save_memory("Private project memory.", Some(""))
        .unwrap();
    scene.says(None, "Read this.");
    scene.runs();
    let mut changes = Vec::new();
    for (entry, receipts) in news(&mut scene) {
        if matches!(entry.fact, Fact::Carried { .. }) {
            changes.extend(scene.board.changed(&entry, receipts));
        }
    }
    let [(None, changed)] = &changes[..] else {
        panic!("{changes:?}")
    };
    assert_eq!(changed.text, "Read this.");
    assert_eq!(
        changed.details.as_ref().unwrap().seen,
        ["Claude Orchestrator"]
    );
    let page = scene.board.page(None, None).unwrap();
    assert_eq!(page.0.as_slice(), std::slice::from_ref(changed));
    let wire = serde_json::to_string(&(view(&scene), page)).unwrap();
    assert!(!wire.contains("Private project memory."));
    let busy = Scene::at_work();
    let wire = serde_json::to_string(&(view(&busy), busy.board.page(Some(4), None))).unwrap();
    assert!(wire.contains("globe/add-a-dark-mode"));
    assert!(!wire.contains("/projects/paper-planes"));
}

#[test]
fn ordinary_worker_updates_stay_in_their_own_task_on_both_snapshot_and_watch() {
    let mut scene = Scene::at_work();
    news(&mut scene);
    scene.does(
        TESTER,
        "board_post",
        json!({"text":"Checking the slow path."}),
    );
    let entries = news(&mut scene);
    let [(entry, receipts)] = entries.as_slice() else {
        panic!("{entries:?}")
    };
    let changes = scene.board.changed(entry, receipts.clone());
    let [(Some(5), shown)] = changes.as_slice() else {
        panic!("{changes:?}")
    };
    assert_eq!(shown.text, "Checking the slow path.");
    assert!(scene.board.page(Some(5), None).unwrap().0.contains(shown));
    assert!(!scene.board.page(None, None).unwrap().0.contains(shown));
}
