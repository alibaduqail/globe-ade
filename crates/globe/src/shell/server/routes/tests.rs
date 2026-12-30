use super::super::tests::until;
use crate::shell::tests::{click, setup};
use globe_engine::{
    archive::Worker,
    engine::{Engine, Space},
    history::Record,
};
use gpui::{TestAppContext, VisualTestContext, px, size};
use t3_host::{Access, Endpoint, Listener, Options, token_digest};

#[gpui::test]
fn saved_routes_switch_only_after_sign_in_and_keep_the_original_draft(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let project = root.join("project");
    std::fs::create_dir(&project).unwrap();
    let space = Space {
        root: project.clone(),
        name: "Workspace".into(),
        symbol: "W".into(),
        colors: (0, 0),
        model: Default::default(),
        instructions: None,
    };
    let engine = Engine::new(Some(Worker::start(root.join("profile"))));
    engine.test_owner().set_thread_groups_enabled(true);
    engine.set_spaces(vec![space.clone()]);
    let mut thread = Record::new(project.clone());
    thread.group = Some(globe_core::thread_group::ThreadGroup {
        id: "release".into(),
        name: "Release".into(),
        icon: None,
    });
    thread
        .session
        .import_exchange("Question".into(), "Answer".into());
    engine.adopt(thread, space.model.clone());
    engine.loaded(&project);
    let share = |operate| {
        let key = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let listener = Listener::start_on(
            engine.test_owner(),
            Options {
                project_id: space.id(),
                token_digest: token_digest(&key).unwrap(),
                access: Access {
                    operate,
                    ..Default::default()
                },
            },
            Endpoint::Local.prepare().unwrap(),
        )
        .unwrap();
        (listener, key)
    };
    let (writer, write_key) = share(true);
    let (reader, read_key) = share(false);
    cx.executor().allow_parking();
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(960.), px(720.)));
    w.simulate_keystrokes("secondary-shift-h");
    w.run_until_parked();
    let server = shell.read_with(w, |s, _| s.server_view().unwrap());
    let sign_in = |w: &mut VisualTestContext, listener: &Listener, key: &str| {
        w.simulate_input(listener.origin());
        click(w, "use-token");
        w.simulate_input(key);
        click(w, "connect-direct");
        w.run_until_parked();
    };
    sign_in(w, &writer, &write_key);
    until(&server, w, "writer", |s| {
        s.can_operate() && s.detail.is_some()
    });
    assert!(w.debug_bounds("connected-topic-0").is_some());
    w.simulate_input("My unsent request");
    click(w, "server-picker");
    w.run_until_parked();
    click(w, "server-route-add");
    w.run_until_parked();
    let unrelated = Listener::start(
        engine.test_owner(),
        Options {
            project_id: space.id(),
            token_digest: token_digest(&write_key).unwrap(),
            access: Access::default(),
        },
    )
    .unwrap();
    sign_in(w, &unrelated, &write_key);
    until(&server, w, "different environment warning", |s| {
        s.routes.error().is_some()
    });
    assert!(w.debug_bounds("server-route-error").is_some());
    server.read_with(w, |s, cx| {
        assert!(s.can_operate());
        assert_eq!(s.draft.read(cx).value().as_str(), "My unsent request");
        assert!(s.credential.read(cx).value().is_empty());
        assert!(s.routes.saved.is_empty());
    });
    click(w, "server-route-add");
    w.run_until_parked();
    sign_in(w, &reader, &read_key);
    until(&server, w, "read-only route", |s| {
        !s.can_operate() && s.detail.is_some() && !s.choosing_server
    });
    assert!(w.debug_bounds("remote-send").is_none());
    assert!(w.debug_bounds("connected-topic-0").is_some());
    click(w, "server-picker");
    w.run_until_parked();
    click(w, "server-route-prefer-1");
    w.run_until_parked();
    click(w, "server-route-use-1");
    until(&server, w, "original route", |s| {
        s.can_operate() && s.detail.is_some()
    });
    assert!(w.debug_bounds("connected-topic-0").is_some());
    server.read_with(w, |s, cx| {
        assert_eq!(s.draft.read(cx).value().as_str(), "My unsent request");
        assert!(s.credential.read(cx).value().is_empty());
    });
    let saved = shell.read_with(w, |s, _| serde_json::to_string(&s.servers.saved).unwrap());
    assert!(saved.contains(writer.origin()) && saved.contains(reader.origin()));
    assert!(!saved.contains(&write_key) && !saved.contains(&read_key));
    assert!(!saved.contains(unrelated.origin()));
    click(w, "disconnect");
    w.run_until_parked();
    click(w, "discard-connection");
    w.run_until_parked();
    server.read_with(w, |s, cx| {
        assert_eq!(s.endpoint.read(cx).value().as_str(), reader.origin());
        assert!(s.credential.read(cx).value().is_empty());
    });
    click(w, "server-picker");
    w.run_until_parked();
    click(w, "server-route-forget-0");
    w.run_until_parked();
    click(w, "server-route-use-0");
    w.run_until_parked();
    server.read_with(w, |s, cx| {
        assert!(s.link.is_none());
        assert_eq!(s.endpoint.read(cx).value().as_str(), writer.origin());
        assert!(s.credential.read(cx).value().is_empty());
    });
    engine.shutdown();
}
