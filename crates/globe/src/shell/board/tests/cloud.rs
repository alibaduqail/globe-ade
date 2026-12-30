use super::{board, draft, hear, open_talk, said, script, shows};
use crate::shell::tests::click;
use globe_engine::board::{
    Agent, By, CloudAsk, CloudSeat, CloudStatus, Fact, Maker, Say, TaskId, TaskState, Told,
};
use gpui::TestAppContext;

fn research() -> CloudSeat {
    CloudSeat {
        maker: Maker::Chatgpt,
        assistant: "AAAAAAAAAAAAAAAAAAAAAA".into(),
        name: "chatgpt-research".into(),
        title: "Research".into(),
    }
}

#[gpui::test]
fn a_cloud_task_has_a_report_and_a_reviewed_reply_but_no_local_chat(cx: &mut TestAppContext) {
    let (shell, mut script, cx) = open_talk(cx);
    let board = board(&shell, cx, 1);
    let seat = research();
    script.team.cloud.push(seat.clone());
    let id = TaskId(script.add(
        By::Main,
        Fact::Assigned {
            seat: seat.name.clone(),
            name: seat.name.clone(),
            title: "Research a workflow".into(),
            text: "Read the public guide.".into(),
            cloud: Some(seat.clone()),
        },
    ));
    let assigned_at = script.now;
    script.add(By::Globe, Fact::CloudTook { task: id });
    board.update(cx, |board, cx| board.set_team(script.team.clone(), "", cx));
    let space = script.space.clone();
    let cloud = |looked| Told::Cloud {
        space: space.clone(),
        address: Some("https://relay.example.com/mcp".into()),
        online: true,
        assistants: vec![CloudStatus {
            assistant: seat.assistant.clone(),
            maker: Some(seat.maker),
            linked: true,
            looked,
            ..CloudStatus::default()
        }],
    };
    hear(&shell, cx, [script.board(), cloud(None)]);
    let status = |cx: &gpui::VisualTestContext| {
        board.read_with(cx, |board, _| {
            super::super::rows::doing(board, id, board.task(id).unwrap())
        })
    };
    assert!(shows(cx, "agent-chatgpt-research"));
    assert_eq!(status(cx), "Waiting for it to look");
    hear(&shell, cx, [cloud(Some(assigned_at))]);
    assert_eq!(status(cx), "Waiting for its report");
    script.add(By::Globe, Fact::CloudDelayed { task: id });
    hear(&shell, cx, script.news());
    assert_eq!(status(cx), "Waiting for Globe Connect");
    script.add(
        By::Globe,
        Fact::CloudCarried {
            entry: id.0,
            sequence: 1,
        },
    );
    script.add(
        By::Task(id),
        Fact::Moved {
            task: id,
            to: TaskState::Ready,
            text: "The guide is ready.".into(),
            needs_user: false,
        },
    );
    hear(&shell, cx, script.news());
    assert_eq!(status(cx), "Ready for review");
    click(cx, "task-card-3");
    assert!(shows(cx, "task-prompt") && !shows(cx, "open-task-chat"));
    board.read_with(cx, |board, _| {
        assert!(board.seat(Agent::Task(id)).is_none());
        assert_eq!(board.label(Agent::Task(id)), "ChatGPT dot Research");
    });
    said(&shell, cx, 1);
    cx.simulate_input("Send a link");
    cx.simulate_keystrokes("enter");
    assert!(shows(cx, "board-cloud-sharing"));
    assert!(said(&shell, cx, 1).is_empty());
    click(cx, "board-confirm");
    let request = said(&shell, cx, 1);
    let [Say::Did { id: sent, fact, .. }] = request.as_slice() else {
        panic!("{request:?}")
    };
    assert!(
        matches!(fact, Fact::Posted { task: Some(task), text, .. } if *task == id && text == "Send a link")
    );
    script.add_as(sent, By::User, fact.clone());
    hear(&shell, cx, script.news());
    cx.simulate_input("Another reply");
    cx.simulate_keystrokes("enter");
    assert!(shows(cx, "board-confirm"));

    // Keeping the same name doesn't authorize a replacement connection.
    script.team.cloud[0].assistant = "BBBBBBBBBBBBBBBBBBBBBA".into();
    board.update(cx, |board, cx| board.set_team(script.team.clone(), "", cx));
    hear(&shell, cx, [script.board()]);
    assert!(shows(cx, "cloud-unavailable"));
    assert!(!shows(cx, "board-confirm"));
    assert_eq!(draft(&shell, cx), "Another reply");
    assert!(matches!(said(&shell, cx, 1).as_slice(), [Say::Team { .. }]));
}

#[gpui::test]
fn cloud_setup_belongs_to_its_host_and_never_replays_secrets(cx: &mut TestAppContext) {
    let (shell, script_one, cx) = open_talk(cx);
    let first = board(&shell, cx, 1);
    let second = board(&shell, cx, 0);
    let mut other = script(&shell, cx, 0);
    let seat = research();
    let status = CloudStatus {
        assistant: seat.assistant.clone(),
        maker: Some(seat.maker),
        code: Some(("SYNTHETIC".into(), globe_connect::relay::now() + 60_000)),
        ..CloudStatus::default()
    };
    let cloud = |online| Told::Cloud {
        space: script_one.space.clone(),
        address: Some("https://relay.example.com/mcp".into()),
        online,
        assistants: vec![status.clone()],
    };
    hear(&shell, cx, [other.board(), cloud(true)]);
    assert!(first.read_with(cx, |board, _| {
        board.cloud_status(&seat).unwrap().code.is_some()
    }));
    assert!(second.read_with(cx, |board, _| board.cloud_status(&seat).is_none()));
    let code = || CloudAsk::Code {
        assistant: seat.assistant.clone(),
    };
    said(&shell, cx, 1);
    assert!(first.update(cx, |board, _| board.ask_cloud(code())));
    assert!(
        matches!(said(&shell, cx, 1).as_slice(), [Say::Cloud { space, ask }] if *space == script_one.space && *ask == code())
    );
    hear(&shell, cx, [cloud(false)]);
    assert!(first.read_with(cx, |board, _| {
        board.cloud_status(&seat).unwrap().code.is_none()
    }));
    assert!(!first.update(cx, |board, _| board.ask_cloud(code())));
    first.update(cx, |board, cx| board.disconnect(cx));
    hear(&shell, cx, [cloud(true)]);
    assert!(first.read_with(cx, |board, _| board.cloud_status(&seat).is_none()));
    assert!(!first.update(cx, |board, _| board.ask_cloud(code())));
    first.update(cx, |board, _| board.link());
    assert!(matches!(said(&shell, cx, 1).as_slice(), [Say::Team { .. }]));
}
