use super::{Access, Client, Connection, Fixture, Listener, WAIT, token};
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpStream},
};

const WEB: &str = "Origin: https://app.t3.codes\r\n";
const FORM: &str = "Content-Type: application/x-www-form-urlencoded\r\n";
const UPGRADE: &str = "Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n";

#[test]
fn only_explicitly_shared_repositories_reach_clients_with_git_access() {
    use globe_core::{git::Workspace, runtime::repositories::Approval};
    use serde_json::json;
    use std::{fs, process::Command};

    let fixture = Fixture::new();
    let project = &fixture.shown.root;
    let extra = &fixture.hidden.root;
    assert!(
        Command::new("/usr/bin/git")
            .current_dir(extra)
            .args(["init", "--quiet", "--template=", "-b", "side"])
            .status()
            .unwrap()
            .success()
    );
    let pin = Approval::new(project, &Workspace::repository(extra).unwrap()).unwrap();
    let profile = fixture.engine.archive().unwrap().root().join("spaces.json");
    let id = uuid::Uuid::new_v4().to_string();
    let share = json!({"approval":pin, "id":id, "write":true});
    let save = |grants: Value| {
        fs::write(
            &profile,
            json!({"projects":[{"root":project,"profile":{
                "trackedRepositories":[extra], "agentRepositories":[pin],
                "sharedRepositories":grants
            }}]})
            .to_string(),
        )
        .unwrap();
        globe_testing::make_private(&profile);
    };
    let folders = |server: &Listener| {
        let auth = format!("Authorization: Bearer {}\r\n", token());
        let (status, body) = request(server, "GET /api/projects", &auth, "");
        assert_eq!(status, 200);
        body["projects"][0]["trackedFolders"].clone()
    };
    save(json!([]));
    let writer = fixture.grant(Access {
        git_write: true,
        ..Default::default()
    });
    assert!(folders(&writer).is_null());
    save(json!([share]));
    let listed = folders(&writer);
    assert_eq!(listed[0]["path"], json!(extra));
    assert_eq!(listed[0]["orbitRepositoryId"], id);
    assert_eq!(listed[0]["orbitGitWrite"], true);
    assert!(folders(&fixture.listen(true)).is_null());
    let reader = fixture.grant(Access {
        files: true,
        ..Default::default()
    });
    assert_eq!(folders(&reader)[0]["orbitGitWrite"], false);
    save(json!([share, share]));
    assert!(folders(&writer).is_null());
    save(json!([share]));
    fs::rename(extra.join(".git"), extra.join("old")).unwrap();
    fs::create_dir(extra.join(".git")).unwrap();
    assert!(folders(&writer).is_null());
}

#[test]
fn saved_routes_recognize_only_reshares_of_the_same_project_and_profile() {
    let fixture = Fixture::new();
    let start = |engine, project_id| {
        Listener::start_on(
            engine,
            super::Options {
                project_id,
                access: Access::default(),
                token_digest: super::token_digest(&token()).unwrap(),
            },
            t3_host::Endpoint::Local.prepare().unwrap(),
        )
        .unwrap()
    };
    let id = |listener: &Listener| {
        let (status, descriptor) = request(listener, "GET /.well-known/t3/environment", "", "");
        assert_eq!(status, 200);
        descriptor["environmentId"].as_str().unwrap().to_owned()
    };
    let listener = start(fixture.engine.clone(), fixture.shown.id());
    let original = id(&listener);
    let code = listener.issue_pairing_code(Access::default()).unwrap();
    drop(listener);
    let shared_again = start(fixture.engine.clone(), fixture.shown.id());
    assert_eq!(id(&shared_again), original);
    assert_ne!(
        id(&start(fixture.engine.clone(), fixture.hidden.id())),
        original
    );
    assert_ne!(id(&fixture.listen(false)), original);
    let another = Fixture::new();
    another.engine.set_spaces(vec![fixture.shown.clone()]);
    assert_ne!(
        id(&start(another.engine.clone(), fixture.shown.id())),
        original
    );
    assert_eq!(
        request(
            &shared_again,
            "POST /oauth/token",
            FORM,
            &exchange_form(&code)
        )
        .0,
        401
    );
}

fn exchange_form(code: &str) -> String {
    format!(
        "grant_type=urn:ietf:params:oauth:grant-type:token-exchange&subject_token_type=urn:t3:params:oauth:token-type:environment-bootstrap&requested_token_type=urn:ietf:params:oauth:token-type:access_token&subject_token={code}"
    )
}

#[test]
fn direct_logout_revokes_only_the_temporary_bearer_and_all_its_tickets() {
    let f = Fixture::new();
    let server = f.listen(true);
    let alice = server.issue_session(Access::default(), 60).unwrap();
    let bob = server.issue_session(Access::default(), 60).unwrap();
    let auth = |secret: &str| format!("Authorization: Bearer {secret}\r\n");
    let logout = |secret: &str| request(&server, "POST /api/auth/logout", &auth(secret), "");
    let (status, ticket) = request(
        &server,
        "POST /api/auth/websocket-ticket/rpc",
        &auth(&alice.token),
        "",
    );
    assert_eq!(status, 200);
    assert_eq!(logout(&token()).0, 403);
    assert_eq!(
        logout(&alice.token),
        (200, serde_json::json!({"authenticated":false}))
    );
    assert_eq!(logout(&alice.token).0, 401);
    let endpoint = format!(
        "GET /ws?wsTicket={}&orchestrationProtocol=2",
        ticket["ticket"].as_str().unwrap()
    );
    assert_eq!(request(&server, &endpoint, UPGRADE, "").0, 401);
    for secret in [&token(), &bob.token] {
        assert_eq!(
            request(&server, "GET /api/auth/session", &auth(secret), "").1["authenticated"],
            true
        );
    }
}

#[test]
fn a_guest_gets_only_fifteen_minutes_of_conversation_reads() {
    let fixture = Fixture::new();
    let server = fixture.grant(Access {
        operate: true,
        changes: true,
        workflows: true,
        mcp_apps: true,
        issues: true,
        edit_issues: false,
        files: true,
        edit_files: true,
        terminal: true,
        git_write: true,
    });
    let code = server.issue_guest_code().unwrap();
    let form = exchange_form(&code);
    let exchange = |body: &str| request(&server, "POST /oauth/token", FORM, body);
    assert_eq!(exchange(&format!("{form}&subject_token={code}")).0, 400);
    assert_eq!(exchange(&format!("{form}&client_label=%xy")).0, 400);
    let (status, denial) = exchange(&format!("{form}&scope=terminal%3Aoperate"));
    assert_eq!(status, 400);
    assert_eq!(denial["reason"], "scope_not_granted");
    let (status, denial) = exchange(&format!("{form}&scope=source-control%3Awrite"));
    assert_eq!(status, 400);
    assert_eq!(denial["reason"], "scope_not_granted");
    let (status, grant) = exchange(&format!(
        "{form}&scope=orchestration%3Aread+orchestration%3Aoperate+terminal%3Aread+terminal%3Aoperate+access%3Awrite+filesystem%3Aread+filesystem%3Awrite+source-control%3Awrite"
    ));
    assert_eq!(status, 200);
    assert_eq!(grant["expires_in"], 900);
    assert_eq!(grant["scope"], "orchestration:read");
    assert_eq!(exchange(&form).0, 401);
    let bearer = grant["access_token"].as_str().unwrap();
    let auth = format!("Authorization: Bearer {bearer}\r\n");
    let (status, session) = request(&server, "GET /api/auth/session", &auth, "");
    assert_eq!(status, 200);
    assert_eq!(
        session["permissions"],
        serde_json::json!(["orchestration:read"])
    );
    assert_eq!(
        request(&fixture.listen(true), "GET /api/auth/session", &auth, "").0,
        401
    );
    assert!(Client::new(&server, bearer).start(false).threads.is_empty());
}
#[test]
fn a_controller_can_pair_a_reader_without_delegating_its_write_access() {
    let fixture = Fixture::new();
    let reader = Access::default();
    let writer = Access {
        operate: true,
        ..reader
    };
    let mut listener = fixture.listen(true);
    let url = format!("http://127.0.0.1:{}", listener.port());
    let old = listener.issue_pairing_code(writer).unwrap();
    let code = listener.issue_pairing_code(reader).unwrap();
    assert_ne!(code, old);
    let pair = |secret: &str| Client::from_connection(Connection::pair(&url, secret).unwrap());
    let denied = |client: Client| {
        assert!(matches!(
            client.next(),
            super::Event::Disconnected(super::Error::Authentication)
        ));
    };
    denied(pair(&old));
    denied(pair(&token()));
    denied(Client::new(&listener, &code));
    let client = pair(&format!("{url}/pair#token={code}"));
    assert!(client.start(false).threads.is_empty());
    denied(pair(&code));
    assert!(
        Client::new(&listener, &token())
            .start(true)
            .threads
            .is_empty()
    );
    assert!(fixture.listen(false).issue_pairing_code(writer).is_err());
    listener.close();
    assert!(listener.issue_pairing_code(reader).is_err());
}

fn request(listener: &Listener, target: &str, headers: &str, body: &str) -> (u16, Value) {
    let port = listener.port();
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    write!(
        stream,
        "{target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{headers}Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let status = line.split_whitespace().nth(1).unwrap().parse().unwrap();
    if status == 101 {
        return (status, Value::Null);
    }
    loop {
        line.clear();
        if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
            break;
        }
        assert!(!line.to_ascii_lowercase().starts_with("set-cookie:"));
    }
    let mut json = String::new();
    reader.read_to_string(&mut json).unwrap();
    assert!(!json.contains(&token()));
    (
        status,
        if json.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&json).unwrap()
        },
    )
}

#[test]
fn rpc_tickets_are_single_use_and_bound_to_the_issuing_lease_and_origin() {
    let fixture = Fixture::new();
    let server = fixture.listen(false);
    let other = fixture.listen(true);
    let auth = format!("Authorization: Bearer {}\r\n", token());
    let issue = "POST /api/auth/websocket-ticket/rpc";
    assert_eq!(request(&server, issue, WEB, "").0, 401);
    assert_eq!(
        request(&server, "POST /api/auth/websocket-ticket/media", &auth, "").0,
        404
    );
    let (status, body) = request(&server, issue, &format!("{WEB}{auth}"), "");
    assert_eq!(status, 200);
    let ticket = body["ticket"].as_str().unwrap();
    let target = format!("GET /ws?wsTicket={ticket}&orchestrationProtocol=2");
    let headers = format!("{WEB}{UPGRADE}");
    assert_eq!(request(&other, &target, &headers, "").0, 401);
    assert_eq!(request(&server, &target, UPGRADE, "").0, 401);
    assert_eq!(
        request(
            &server,
            &target,
            &format!("Origin: t3code://app\r\n{UPGRADE}"),
            ""
        )
        .0,
        401
    );
    assert_eq!(
        request(&server, &target, &format!("{headers}{auth}"), "").0,
        400
    );
    assert_eq!(request(&server, &target, WEB, "").0, 400);
    assert_eq!(request(&server, &target, &headers, "").0, 101);
    assert_eq!(request(&server, &target, &headers, "").0, 401);
    let as_ticket = format!("GET /ws?orchestrationProtocol=2&wsTicket={}", token());
    assert_eq!(request(&server, &as_ticket, UPGRADE, "").0, 401);
}

#[test]
fn connected_issues_require_their_own_grant_and_never_reach_guests() {
    use super::{Command, Error, Event};
    use globe_core::git::issues::browse::{Query, Request};
    let fixture = Fixture::new();
    let access = Access {
        issues: true,
        ..Default::default()
    };
    let unrelated = fixture.grant(Access {
        operate: true,
        files: true,
        git_write: true,
        ..Default::default()
    });
    assert!(unrelated.issue_pairing_code(access).is_err());
    assert!(unrelated.issue_session(access, 60).is_err());
    let server = fixture.grant(access);
    let url = format!("http://127.0.0.1:{}", server.port());
    let paired = |code: &str| Client::from_connection(Connection::pair(&url, code).unwrap());
    let check = |client: Client, allowed: bool| {
        let Event::Config(config) = client.next() else {
            panic!("missing config")
        };
        assert_eq!(config.can_read_issues, allowed);
        assert!(!config.can_edit_issues);
        let Event::Shell(_) = client.next() else {
            panic!("missing project")
        };
        if !allowed {
            let request_id = uuid::Uuid::new_v4();
            client.send(Command::Issues {
                request_id,
                query: Query {
                    project_id: fixture.shown.id(),
                    page: 1,
                    request: Request::Read { number: 7 },
                },
            });
            assert!(matches!(client.next(), Event::Issues {
                request_id: id, result: Err(Error::PermissionDenied)
            } if id == request_id));
        }
    };
    let writer = Access {
        edit_issues: true,
        ..Default::default()
    };
    assert!(server.issue_pairing_code(writer).is_err());
    let writable = fixture.grant(writer);
    let write_url = format!("http://127.0.0.1:{}", writable.port());
    let edit_client = Client::from_connection(
        Connection::pair(&write_url, &writable.issue_pairing_code(writer).unwrap()).unwrap(),
    );
    assert!(
        matches!(edit_client.next(), Event::Config(config) if config.can_read_issues && config.can_edit_issues)
    );
    assert!(matches!(edit_client.next(), Event::Shell(_)));
    let id = uuid::Uuid::new_v4();
    edit_client.send(Command::IssueChange {
        request_id: id,
        request: globe_core::git::issues::remote::Request::Publish {
            project_id: fixture.shown.id(),
            review_id: uuid::Uuid::new_v4().to_string(),
        },
    });
    assert!(
        matches!(edit_client.next(), Event::IssueChange {request_id, result: Err(_)} if request_id == id)
    );
    check(Client::new(&unrelated, &token()), false);
    check(paired(&server.issue_pairing_code(access).unwrap()), true);
    check(
        paired(&server.issue_pairing_code(Access::default()).unwrap()),
        false,
    );
    check(paired(&server.issue_guest_code().unwrap()), false);

    let code = server.issue_pairing_code(access).unwrap();
    let (status, narrowed) = request(
        &server,
        "POST /oauth/token",
        FORM,
        &format!("{}&scope=orchestration%3Aread", exchange_form(&code)),
    );
    assert_eq!(status, 200);
    check(
        Client::new(&server, narrowed["access_token"].as_str().unwrap()),
        false,
    );
}
