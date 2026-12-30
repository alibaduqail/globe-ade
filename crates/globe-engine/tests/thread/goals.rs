use super::*;

#[test]
fn only_explicit_native_opencode_commands_enable_goals() {
    use globe_core::{goals::Support, runtime::opencode::ARGUMENTS};
    for (name, executable, args, support) in [
        ("OpenCode 2", "other", ARGUMENTS, None),
        ("OpenCode 2", "opencode", &["acp"][..], None),
        (
            "Installed CLI",
            "opencode",
            ARGUMENTS,
            Some(Support::OpenCode),
        ),
    ] {
        let mut owner = Owner::new("#!/bin/sh\nexit 1\n");
        let agent = LocalAgent::new(
            name.into(),
            owner.dir.path().join(executable),
            args.iter().map(|arg| (*arg).to_owned()).collect(),
            Vec::new(),
        )
        .unwrap();
        let model = Model {
            provider: Provider::Acp,
            backend: Some(agent.id()),
            id: None,
        };
        owner.catalog.set_local_agents(vec![agent]);
        owner.thread.set_model(&owner.catalog, model);
        assert_eq!(owner.thread.goal_support(&owner.catalog), support);
        if support.is_none() {
            assert!(matches!(
                owner.thread.submit(&owner.catalog, "/goal fix"),
                Err(Refusal::Failed(_))
            ));
            assert!(owner.thread.agent().is_none());
        }
    }
}

#[test]
fn suggestions_follow_the_latest_completed_prompt_and_are_never_recorded() {
    let mut owner = Owner::new("#!/bin/sh\nexit 1\n");
    let thread = &mut owner.thread;
    let start = || {
        Update::Event(Event::TurnStarted {
            session: globe_core::session::SessionId::new("s"),
            model: "test".into(),
            cwd: "/test".into(),
        })
    };
    let sent = || Update::Event(Event::Sent(Command::Prompt("look".into())));
    let finish = || {
        Update::Event(Event::TurnFinished {
            outcome: Outcome::Completed,
        })
    };
    let text = || Update::Suggestion(Some("  Check the fix  ".into()));
    thread.receive(
        &owner.catalog,
        [
            Update::Event(Event::ProcessStarted),
            sent(),
            start(),
            text(),
        ],
    );
    assert_eq!(thread.suggestion(), None);
    thread.receive(&owner.catalog, [finish()]);
    assert_eq!(thread.suggestion(), Some("Check the fix"));
    assert!(
        !serde_json::to_string(&thread.record().session)
            .unwrap()
            .contains("Check the fix")
    );
    thread.receive(&owner.catalog, [Update::Suggestion(None)]);
    assert_eq!(thread.suggestion(), None);
    thread.receive(&owner.catalog, [text(), sent(), start(), finish()]);
    assert_eq!(thread.suggestion(), None);
    thread.receive(
        &owner.catalog,
        [Update::Suggestion(Some("/goal begin".into()))],
    );
    assert_eq!(thread.suggestion(), None);
}

#[test]
fn goal_replacement_interrupts_but_show_and_an_explicit_queue_wait() {
    let mut owner = Owner::new(
        r#"#!/bin/sh
set -eu
recv() { IFS= read -r msg; printf '%s\n' "$msg" >> received; }
init() { echo '{"type":"system","subtype":"init","session_id":"one","model":"test","cwd":"/test"}'; }
recv
init
recv
echo '{"type":"result","terminal_reason":"aborted_tools"}'
recv
init
echo '{"type":"assistant","message":{"id":"a","model":"<synthetic>","content":[{"type":"text","text":"Goal set: fix the test"}]},"parent_tool_use_id":null}'
echo '{"type":"result","terminal_reason":"completed"}'
recv
init
echo '{"type":"result","terminal_reason":"completed"}'
recv
init
echo '{"type":"result","terminal_reason":"completed"}'
"#,
    );
    owner.submit("start");
    owner.run_until(replying);
    owner.submit("/goal");
    owner
        .thread
        .enqueue(&owner.catalog, "/goal wait your turn")
        .unwrap();
    assert!(!owner.thread.stopping());
    assert!(matches!(
        owner.thread.submit(&owner.catalog, "/goal pause"),
        Err(Refusal::Failed(_))
    ));
    assert!(!owner.thread.stopping());
    owner.submit("/goal fix the test");
    assert!(owner.thread.stopping());
    owner.run_until(|t| turns(t) == 4 && !t.busy());
    assert_eq!(
        owner.received(),
        [
            Command::Prompt("start".into()),
            Command::Interrupt,
            Command::Prompt("/goal fix the test".into()),
            Command::Prompt("/goal".into()),
            Command::Prompt("/goal wait your turn".into()),
        ]
    );
    assert!(owner.thread.queue().is_empty());
}
