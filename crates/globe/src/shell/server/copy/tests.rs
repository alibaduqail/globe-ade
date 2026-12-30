use crate::shell::{
    Shell,
    server::fixture::{self, Fixture},
};
use globe_core::session::{BlockContent, Command, Event, Outcome};
use gpui::TestAppContext;
use t3_client::{Command as Send, Event as Receive};

fn reviewed(answer: &str) -> Receive {
    use globe_core::portable::{Exchange, ThreadCopy};
    Receive::CopyReview(Ok(ThreadCopy::select(
        "thread",
        1,
        [Exchange {
            user: "Question".into(),
            assistant: answer.into(),
        }]
        .into_iter(),
    )
    .unwrap()))
}

#[gpui::test]
fn opening_an_incoming_copy_keeps_the_server_draft(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let storage = tempfile::tempdir().unwrap();
    let mut app = Fixture::new(cx, false);
    let shell = app.w.update(|window, cx| {
        let shell = window
            .root::<gpui_component::Root>()
            .flatten()
            .unwrap()
            .read(cx)
            .view()
            .clone()
            .downcast::<Shell>()
            .unwrap();
        shell.update(cx, |s, cx| {
            s.use_storage(storage.path().into(), window, cx);
            s.share_spaces();
            s.engine.loaded(&s.spaces[s.active].project.root);
            // A linked destination cannot accept copies until the host has caught up.
            s.engine.sync();
            assert!(s.engine.caught_up());
        });
        shell
    });
    let mut config = fixture::config(false);
    config.threads.portable_copy = true;
    app.event(Receive::Config(config));
    app.click("remote-thread-actions");
    app.click("remote-copy");
    assert!(matches!(
        app.commands.try_recv(),
        Ok(Send::ReviewCopy { .. })
    ));
    app.event(reviewed("Saved here"));
    app.click("copy-confirm");
    assert!(matches!(
        app.commands.try_recv(),
        Ok(Send::ReviewCopy { .. })
    ));
    app.event(reviewed("Saved here"));
    app.click("copy-open");
    assert!(matches!(app.commands.try_recv(), Ok(Send::Close)));
    shell.read_with(app.w, |s, cx| {
        assert!(s.server_view().is_none());
        let space = &s.spaces[s.active];
        let chat = space.threads[space.selected].read(cx);
        assert_eq!(chat.summary().title, "Copy · Question");
        assert!(!chat.summary().at_work);
    });
    app.server.read_with(app.w, |s, cx| {
        assert_eq!(s.draft.read(cx).value().as_str(), "Remote draft")
    });
}

#[gpui::test]
fn paired_copy_checks_the_source_again_before_forwarding(cx: &mut TestAppContext) {
    use crate::shell::server::{Link, Server};
    use gpui::{AppContext, Task};
    let mut app = Fixture::new(cx, false);
    let mut config = fixture::config(false);
    config.threads.portable_copy = true;
    app.event(Receive::Config(config.clone()));
    let (client, sent) = t3_client::Connection::fixture();
    app.w.update(|window, cx| {
        let shell = window
            .root::<gpui_component::Root>()
            .flatten()
            .unwrap()
            .read(cx)
            .view()
            .clone()
            .downcast::<Shell>()
            .unwrap();
        let other = cx.new(|cx| Server::new(window, cx));
        other.update(cx, |s, cx| {
            s.background = true;
            s.link = Some(Link {
                client,
                _reader: Task::ready(()),
            });
            config.environment_id = "another".into();
            s.receive(Receive::Config(config), window, cx);
            s.receive(Receive::Shell(fixture::listing("main")), window, cx);
        });
        shell.update(cx, |s, _| s.servers.others.push(other));
    });
    app.click("remote-thread-actions");
    app.click("remote-copy");
    assert!(matches!(
        app.commands.try_recv(),
        Ok(Send::ReviewCopy { .. })
    ));
    app.event(reviewed("Initial answer"));
    assert!(sent.is_empty());
    app.click("copy-confirm");
    assert!(matches!(
        app.commands.try_recv(),
        Ok(Send::ReviewCopy { .. })
    ));
    app.event(reviewed("Changed answer"));
    assert!(sent.is_empty());
    app.click("copy-dismiss");
    let confirm = |app: &mut Fixture<'_>| {
        app.click("remote-thread-actions");
        app.click("remote-copy");
        assert!(matches!(
            app.commands.try_recv(),
            Ok(Send::ReviewCopy { .. })
        ));
        app.event(reviewed("Changed answer"));
        app.click("copy-confirm");
        assert!(matches!(
            app.commands.try_recv(),
            Ok(Send::ReviewCopy { .. })
        ));
    };
    confirm(&mut app);
    app.event(Receive::Config(fixture::config(false)));
    let mut restored = fixture::config(false);
    restored.threads.portable_copy = true;
    app.event(Receive::Config(restored));
    app.event(reviewed("Changed answer"));
    assert!(sent.is_empty());
    app.click("copy-dismiss");
    confirm(&mut app);
    app.event(reviewed("Changed answer"));
    assert!(
        matches!(sent.try_recv(), Ok(Send::CopyThread { environment_id, .. }) if environment_id == "another")
    );
}

#[gpui::test]
fn a_server_copy_needs_review_and_a_current_grant(cx: &mut TestAppContext) {
    let mut app = Fixture::new(cx, false);
    let shell = app.w.update(|w, cx| {
        w.root::<gpui_component::Root>()
            .flatten()
            .unwrap()
            .read(cx)
            .view()
            .clone()
            .downcast::<Shell>()
            .unwrap()
    });
    let mut config = fixture::config(false);
    config.threads.portable_copy = true;
    app.event(Receive::Config(config.clone()));
    app.click("back-to-local");
    assert!(shell.read_with(app.w, |s, _| s.server_view().is_none()));
    assert!(matches!(app.commands.try_recv(), Ok(Send::Close)));
    let chat = shell.read_with(app.w, |s, _| s.spaces[s.active].threads[0].clone());
    app.w.update(|window, cx| {
        chat.update(cx, |chat, cx| {
            chat.feed(
                vec![
                    Event::Sent(Command::Prompt("Local question".into())),
                    Event::TurnStarted {
                        session: serde_json::from_value("local".into()).unwrap(),
                        model: "model".into(),
                        cwd: "/".into(),
                    },
                    Event::BlockCompleted {
                        block: serde_json::from_value(1.into()).unwrap(),
                        content: BlockContent::Text("Complete answer".into()),
                        aborted: false,
                    },
                    Event::TurnFinished {
                        outcome: Outcome::Completed,
                    },
                ],
                window,
                cx,
            )
        })
    });
    let review = |app: &mut Fixture<'_>, allowed: bool| {
        app.w.update(|window, cx| {
            shell.update(cx, |s, cx| {
                s.review_copy(chat.clone(), window, cx);
            })
        });
        app.w.run_until_parked();
        app.assert_visible("copy-dismiss");
        assert_eq!(app.w.debug_bounds("copy-confirm").is_some(), allowed);
        assert!(app.commands.try_recv().is_err());
    };
    review(&mut app, false);
    app.click("copy-dismiss");
    app.click("handoff-toggle");
    review(&mut app, true);
    app.click("copy-dismiss");
    assert!(app.commands.try_recv().is_err());
    review(&mut app, true);
    app.event(Receive::Config(fixture::config(false)));
    app.click("copy-confirm");
    assert!(app.commands.try_recv().is_err());
    app.click("copy-dismiss");
    app.event(Receive::Config(config));
    review(&mut app, true);
    app.click("copy-confirm");
    let Send::CopyThread {
        environment_id,
        project_id,
        copy,
    } = app.commands.try_recv().unwrap()
    else {
        panic!("expected an explicit copy")
    };
    assert_eq!(environment_id, "fixture");
    assert_eq!(project_id, "project");
    assert_eq!(copy.turns[0].user, "Local question");
    assert!(app.w.debug_bounds("copy-open").is_none());
    app.event(Receive::Copied(Ok("thread".into())));
    app.click("copy-open");
    assert!(matches!(app.commands.try_recv(), Ok(Send::Open(id)) if id == "thread"));
    app.server.read_with(app.w, |s, cx| {
        assert_eq!(s.draft.read(cx).value().as_str(), "Remote draft")
    });
}
