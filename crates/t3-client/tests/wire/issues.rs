use super::{Client, Server, Socket, TOKEN, environment, request, send, success};
use globe_core::git::issues::remote::{Edit, Reply, Request};
use serde_json::json;
use std::{sync::Arc, thread};
use t3_client::{Command, Connection, Error, Event};
use uuid::Uuid;

const FEATURES: &str = "project-issues-v1, project-issue-edits-v1";
const REVIEW: &str = "6adbbc48-ff7a-4806-aa27-d8de1beb9383";

fn open(server: &Server, features: &str) -> Socket {
    server.descriptor();
    let socket = server.session_with_features(
        json!({"authenticated":true, "permissions":["orchestration:read"]}),
        features,
    );
    Server::configure(socket, environment()).0
}

fn change(client: &Client, request: Request) -> Result<Arc<Reply>, Error> {
    let request_id = Uuid::new_v4();
    client.command(Command::IssueChange {
        request_id,
        request,
    });
    let Event::IssueChange {
        request_id: id,
        result,
    } = client.next()
    else {
        panic!("expected issue change response")
    };
    assert_eq!(id, request_id);
    result
}

fn create() -> Edit {
    Edit::Create {
        title: "Lost draft".into(),
        body: "After reconnect".into(),
    }
}

fn review(project: &str) -> Request {
    Request::Review {
        project_id: project.into(),
        change: create(),
    }
}

fn publish(id: &str) -> Request {
    Request::Publish {
        project_id: "p".into(),
        review_id: id.into(),
    }
}

#[test]
fn edits_need_both_session_features() {
    for (features, read) in [
        ("", false),
        ("project-issue-edits-v1", false),
        ("project-issues-v1", true),
    ] {
        let server = Server::listen();
        let host = server.endpoint();
        let peer = thread::spawn(move || {
            let mut socket = open(&server, features);
            assert_eq!(request(&mut socket)["_tag"], "Interrupt");
        });
        let client = Client::new(Connection::connect(&host, TOKEN).expect("connect"));
        let Event::Config(config) = client.next() else {
            panic!("expected config")
        };
        assert_eq!(config.can_read_issues, read);
        assert!(!config.can_edit_issues);
        assert!(matches!(client.next(), Event::Shell(_)));
        assert_eq!(change(&client, review("p")), Err(Error::PermissionDenied));
        assert_eq!(
            change(&client, publish(REVIEW)),
            Err(Error::PermissionDenied)
        );
        drop(client);
        peer.join().expect("server");
    }
}

#[test]
fn review_must_match_the_edit_and_publish_sends_only_the_review_reference() {
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        let mut socket = open(&server, FEATURES);
        for edit in [
            Edit::Create {
                title: "Different".into(),
                body: String::new(),
            },
            create(),
        ] {
            let frame = request(&mut socket);
            assert_eq!(frame["tag"], "orbit.issues.change");
            assert_eq!(frame["payload"]["projectId"], "p");
            assert_eq!(frame["payload"], json!(review("p")));
            let reply = Reply::Review {
                review_id: REVIEW.into(),
                repository: "github.com/acme/demo".into(),
                viewer: "alex".into(),
                current_title: None,
                change: edit,
            };
            success(&mut socket, &frame["id"], json!(reply));
        }
        let frame = request(&mut socket);
        assert_eq!(frame["tag"], "orbit.issues.change");
        assert_eq!(frame["payload"], json!(publish(REVIEW)));
        success(
            &mut socket,
            &frame["id"],
            json!(Reply::Published { number: 7 }),
        );
        assert_eq!(request(&mut socket)["_tag"], "Interrupt");
    });
    let client = Client::new(Connection::connect(&host, TOKEN).expect("connect"));
    let Event::Config(config) = client.next() else {
        panic!("expected config")
    };
    assert!(config.can_edit_issues);
    assert!(!config.can_operate);
    assert!(matches!(client.next(), Event::Shell(_)));
    assert_eq!(change(&client, review("other")), Err(Error::StaleSelection));
    assert_eq!(change(&client, publish("")), Err(Error::InvalidCommand));
    assert_eq!(change(&client, review("p")), Err(Error::Protocol));
    let reply = change(&client, review("p")).expect("review");
    let Reply::Review {
        review_id,
        change: edit,
        ..
    } = reply.as_ref()
    else {
        panic!("expected review");
    };
    assert_eq!(*edit, create());
    assert_eq!(review_id, REVIEW);
    assert_eq!(
        *change(&client, publish(review_id)).expect("publish"),
        Reply::Published { number: 7 }
    );
    drop(client);
    peer.join().expect("server");
}

#[test]
fn publish_distinguishes_refusals_from_unconfirmed_delivery_without_resending() {
    let failure = |error| json!({"_tag":"Failure","cause":[{"_tag":"Fail","error":error}]});
    let cases = [
        (
            failure(json!({"_tag":"EnvironmentAuthorizationError"})),
            Error::PermissionDenied,
        ),
        (
            failure(json!({"_tag":"OrbitIssuesError","message":"Invalid request."})),
            Error::Rejected,
        ),
        (
            failure(
                json!({"_tag":"OrbitIssuesError","message":"Delivery is uncertain. Check the thread before retrying."}),
            ),
            Error::Uncertain,
        ),
        (
            failure(json!({"_tag":"OrbitIssuesError","orbitFailure":"unknown"})),
            Error::Uncertain,
        ),
        (
            failure(json!({"_tag":"OrbitIssuesError","status":"unknown"})),
            Error::Uncertain,
        ),
        (json!({"_tag":"Failure","cause":[]}), Error::Uncertain),
        (
            json!({"_tag":"Failure","cause":[{"_tag":"Die"}]}),
            Error::Uncertain,
        ),
        (json!({"_tag":"Success","value":null}), Error::Uncertain),
        (
            json!({"_tag":"Success","value":Reply::Published { number: 0 }}),
            Error::Uncertain,
        ),
    ];
    let ids = cases.each_ref().map(|_| Uuid::new_v4());
    let expected = cases.each_ref().map(|(_, error)| *error);
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        let mut socket = open(&server, FEATURES);
        for (id, (exit, _)) in ids.into_iter().zip(cases) {
            let frame = request(&mut socket);
            assert_eq!(frame["payload"], json!(publish(&id.to_string())));
            send(
                &mut socket,
                json!({"_tag":"Exit","requestId":frame["id"],"exit":exit}),
            );
        }
        assert_eq!(request(&mut socket)["_tag"], "Interrupt");
    });
    let client = Client::new(Connection::connect(&host, TOKEN).expect("connect"));
    client.connected(false);
    for (id, error) in ids.into_iter().zip(expected) {
        assert_eq!(change(&client, publish(&id.to_string())), Err(error));
    }
    drop(client);
    peer.join().expect("server");
}

#[test]
fn reconnect_never_replays_a_publish_without_a_receipt() {
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        let mut socket = open(&server, FEATURES);
        assert_eq!(request(&mut socket)["payload"], json!(publish(REVIEW)));
        drop(socket);
        let mut socket = open(&server, FEATURES);
        let next = request(&mut socket);
        assert_eq!(next["tag"], "server.getConfig");
        success(
            &mut socket,
            &next["id"],
            json!({"environment":environment(),"providers":[]}),
        );
        assert_eq!(request(&mut socket)["_tag"], "Interrupt");
    });
    let client = Client::new(Connection::connect(&host, TOKEN).expect("connect"));
    client.connected(false);
    let publish = Command::IssueChange {
        request_id: Uuid::new_v4(),
        request: publish(REVIEW),
    };
    client.command(publish.clone());
    assert!(matches!(client.next(), Event::Disconnected(Error::Closed)));
    assert_eq!(client.connection.send(publish), Err(Error::Closed));
    let recovery = client.connection.take_recovery().expect("recovery");
    let second = Client::new(recovery.reconnect().expect("reconnect"));
    second.connected(false);
    second.command(Command::RefreshModels);
    assert!(matches!(second.next(), Event::Models(Ok(_))));
    drop(second);
    peer.join().expect("server");
}
