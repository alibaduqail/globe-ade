use super::{Access, Client, Command, Connection, Engine, Error, Event, Fixture, Worker};
use globe_engine::thread::Action;

#[test]
fn portable_copy_requires_operate_and_survives_retries_and_host_restart() {
    let source = Fixture::new();
    let original = source.seed(&source.shown, "Local draft");
    let handle = source.engine.thread(&original).unwrap();
    let server = source.listen(true);
    let url = format!("http://127.0.0.1:{}", server.port());
    let review = |code: String| {
        let client = Client::from_connection(Connection::pair(&url, &code).unwrap());
        let Event::Config(config) = client.next() else {
            panic!("missing source")
        };
        assert!(matches!(client.next(), Event::Shell(_)));
        client.send(Command::Open(original.clone()));
        client.until_reply("fixture answer");
        client.send(Command::ReviewCopy {
            environment_id: config.environment_id,
            project_id: source.shown.id(),
            thread_id: original.clone(),
        });
        client.wait_for("review", |event| match event {
            Event::CopyReview(result) => Some(result),
            _ => None,
        })
    };
    let operator = || {
        server
            .issue_pairing_code(Access {
                operate: true,
                ..Default::default()
            })
            .unwrap()
    };
    assert!(matches!(review(operator()), Err(Error::PermissionDenied)));
    handle
        .desk(Action::SetHistory {
            index: 0,
            enabled: true,
        })
        .unwrap();
    assert!(matches!(
        review(server.issue_guest_code().unwrap()),
        Err(Error::PermissionDenied)
    ));
    let copy = review(operator()).unwrap();
    assert_eq!(copy.turns.len(), 1);
    assert_eq!(copy.turns[0].assistant, "fixture answer");
    let mut target = Fixture::new();
    let send = |client: &Client, environment: &str| {
        client.send(Command::CopyThread {
            environment_id: environment.into(),
            project_id: target.shown.id(),
            copy: copy.clone(),
        });
        client.wait_for("copy result", |event| match event {
            Event::Copied(result) => Some(result),
            _ => None,
        })
    };
    let connect = |server: &super::Listener, guest: bool| {
        let url = format!("http://127.0.0.1:{}", server.port());
        let code = if guest {
            server.issue_guest_code()
        } else {
            server.issue_pairing_code(Access {
                operate: true,
                ..Default::default()
            })
        }
        .unwrap();
        let client = Client::from_connection(Connection::pair(&url, &code).unwrap());
        let Event::Config(config) = client.next() else {
            panic!("missing config")
        };
        assert_eq!(config.threads.portable_copy, !guest);
        assert_eq!(config.threads.topic_snooze, !guest);
        let Event::Shell(shell) = client.next() else {
            panic!("missing projects")
        };
        (client, config.environment_id, shell)
    };
    let imported = {
        let server = target.listen(true);
        let (reader, environment, _) = connect(&server, true);
        assert_eq!(send(&reader, &environment), Err(Error::PermissionDenied));
        let (client, environment, shell) = connect(&server, false);
        assert!(shell.threads.is_empty());
        assert_eq!(send(&client, "stale"), Err(Error::EnvironmentChanged));
        let id = send(&client, &environment).unwrap();
        assert_ne!(id, original);
        assert_eq!(send(&client, &environment).unwrap(), id);
        client.send(Command::Open(id.clone()));
        let detail = client.until_reply("fixture answer");
        assert_eq!(detail.messages.len(), 2);
        assert_eq!(detail.messages[0].text, "fixture prompt");
        id
    };
    assert_eq!(
        handle.read(|thread| thread.record().draft.clone()),
        "private draft"
    );
    target.engine.shutdown();
    target.engine = Engine::new(Some(Worker::start(
        target._dir.path().canonicalize().unwrap().join("profile"),
    )));
    target.engine.set_spaces(vec![target.shown.clone()]);
    target
        .engine
        .load(&target.shown.root, Default::default())
        .unwrap();
    let server = target.listen(true);
    let (client, environment, shell) = connect(&server, false);
    assert_eq!(shell.threads.len(), 1);
    assert_eq!(shell.threads[0].id, imported);
    assert_eq!(send(&client, &environment).unwrap(), imported);
    let thread = target.engine.thread(&imported).unwrap();
    let _ = thread.opened().recv_blocking();
    thread.read(|thread| {
        assert!(thread.supervised());
        assert!(!thread.at_work());
        assert!(!thread.shares_history());
        assert!(thread.record().draft.is_empty());
        assert!(thread.record().sources[&0].session.is_none());
        assert!(thread.handoff().unwrap().contains("fixture prompt"));
    });
}
