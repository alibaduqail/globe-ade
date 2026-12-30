use super::*;

fn status() -> Value {
    json!({"isRepo":true,"hasPrimaryRemote":true,"isDefaultRef":false,"refName":"main","headSha":"abc123",
        "hasWorkingTreeChanges":true,"workingTree":{"rootPath":"/fixture","files":[
            {"path":"notes.md","insertions":4,"deletions":1},
            {"path":"working.txt","insertions":2,"deletions":0}
        ],"filesDigest":"v1","insertions":6,"deletions":1},
        "hasUpstream":true,"aheadCount":1,"behindCount":0,"pr":null})
}

fn listen(server: Server, write: bool) -> Socket {
    let mut descriptor = environment();
    descriptor["capabilities"]["vcsBranchStatus"] = json!(true);
    server.http(
        "GET /.well-known/t3/environment",
        "200 OK",
        descriptor.clone(),
    );
    let scopes = if write {
        json!(["orchestration:read", "source-control:write"])
    } else {
        json!([
            "orchestration:read",
            "orchestration:operate",
            "filesystem:read"
        ])
    };
    let socket=server.session(json!({"authenticated":true,"permissions":scopes,"scopes":["orchestration:read","orchestration:operate"]}));
    let (mut socket, _) = Server::configure(socket, descriptor);
    let open = request(&mut socket);
    chunk(&mut socket, &open["id"], json!([thread_snapshot()]));
    socket
}

fn check_status(socket: &mut Socket, data: Value) {
    let read = request(socket);
    assert_eq!(read["tag"], "vcs.refreshStatus");
    assert_eq!(read["payload"], json!({"cwd":"/fixture"}));
    success(socket, &read["id"], data);
}

fn connect(host: &str, write: bool) -> (Client, t3_client::Checkout) {
    let client = Client::new(Connection::connect(host, TOKEN).expect("Git fixture connection"));
    let Event::Config(config) = client.next() else {
        panic!("expected config")
    };
    assert!(config.can_read_git);
    assert_eq!(config.can_write_git, write);
    assert_eq!(config.can_operate, !write);
    let Event::Shell(shell) = client.next() else {
        panic!("expected shell")
    };
    client.command(Command::Open("t".into()));
    assert!(matches!(client.next(), Event::Thread(_)));
    (client, shell.checkout("t").expect("Git fixture checkout"))
}

#[test]
fn guest_git_visibility_uses_session_permissions_and_the_authenticated_descriptor() {
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        for (files, advertised, authenticated) in [
            (false, true, true),
            (true, true, false),
            (true, false, true),
        ] {
            let mut descriptor = environment();
            descriptor["capabilities"]["vcsBranchStatus"] = json!(advertised);
            server.http(
                "GET /.well-known/t3/environment",
                "200 OK",
                descriptor.clone(),
            );
            let mut permissions = vec!["orchestration:read"];
            if files {
                permissions.push("filesystem:read");
            }
            let socket = server.session(json!({"authenticated":true,"permissions":permissions,
                "scopes":["orchestration:read","filesystem:read","source-control:write"]}));
            descriptor["capabilities"]["vcsBranchStatus"] = json!(authenticated);
            let (mut socket, _) = Server::configure(socket, descriptor);
            let open = request(&mut socket);
            chunk(&mut socket, &open["id"], json!([thread_snapshot()]));
            if files && authenticated {
                check_status(&mut socket, status());
            }
            assert_eq!(request(&mut socket)["_tag"], "Interrupt");
        }
    });
    for allowed in [false, false, true] {
        let client =
            Client::new(Connection::connect(&host, TOKEN).expect("connect to test server"));
        let Event::Config(config) = client.next() else {
            panic!("config")
        };
        assert_eq!(config.can_read_git, allowed);
        assert!(!config.can_write_git);
        let Event::Shell(shell) = client.next() else {
            panic!("shell")
        };
        client.command(Command::Open("t".into()));
        assert!(matches!(client.next(), Event::Thread(_)));
        let checkout = shell.checkout("t").expect("selected checkout");
        client.command(Command::GitStatus(checkout.clone()));
        if allowed {
            assert!(matches!(
                client.next(),
                Event::GitStatus { result: Ok(_), .. }
            ));
        } else {
            assert!(matches!(
                client.next(),
                Event::GitStatus {
                    result: Err(Error::Unsupported),
                    ..
                }
            ));
            client.command(Command::ListRefs(t3_client::RefQuery {
                checkout,
                query: String::new(),
                cursor: 0,
            }));
            assert!(matches!(
                client.next(),
                Event::Refs {
                    result: Err(Error::Unsupported),
                    ..
                }
            ));
        }
        client.command(Command::Close);
    }
    peer.join().expect("test peer");
}

#[test]
fn git_status_stays_on_the_selected_checkout_and_operate_does_not_grant_commit() {
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        let mut socket = listen(server, false);
        check_status(&mut socket, status());
        let end = request(&mut socket);
        assert_eq!(end["_tag"], "Interrupt");
    });
    let (client, checkout) = connect(&host, false);
    let mut foreign = checkout.clone();
    foreign.cwd = "/someone/else".into();
    client.command(Command::GitStatus(foreign));
    assert!(matches!(
        client.next(),
        Event::GitStatus {
            result: Err(Error::StaleSelection),
            ..
        }
    ));
    client.command(Command::GitStatus(checkout.clone()));
    let Event::GitStatus {
        checkout: seen,
        result: Ok(report),
    } = client.next()
    else {
        panic!("status")
    };
    assert_eq!(seen, checkout);
    assert_eq!(report.files()[0].path, "notes.md");
    assert_eq!(report.branch(), Some("main"));
    client.command(Command::Commit {
        status: report,
        paths: vec!["notes.md".into()],
        message: "Notes".into(),
    });
    assert!(matches!(
        client.next(),
        Event::Committed {
            result: Err(Error::PermissionDenied),
            ..
        }
    ));
    client.command(Command::Close);
    peer.join().expect("test peer");
}

#[test]
fn removing_and_restoring_a_tracked_folder_invalidates_an_in_flight_commit_review() {
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        let mut descriptor = environment();
        descriptor["capabilities"]["vcsBranchStatus"] = json!(true);
        server.http(
            "GET /.well-known/t3/environment",
            "200 OK",
            descriptor.clone(),
        );
        let socket = server.session(json!({"authenticated":true,"permissions":["orchestration:read","source-control:write"]}));
        let (mut socket, shell) = Server::configure(socket, descriptor);
        let open = request(&mut socket);
        chunk(&mut socket, &open["id"], json!([thread_snapshot()]));
        let mut project = shell_snapshot()["snapshot"]["projects"][0].clone();
        let removed = project.clone();
        project["trackedFolders"] = json!([{"name":"Second", "path":"/second"}]);
        chunk(
            &mut socket,
            &shell,
            json!([{"kind":"project.updated","sequence":101,"project":project}]),
        );
        let mut reply = status();
        reply["workingTree"]["rootPath"] = json!("/second");
        reply["refName"] = json!("independent");
        for repeat in [false, true] {
            let read = request(&mut socket);
            assert_eq!(read["tag"], "vcs.refreshStatus");
            assert_eq!(read["payload"], json!({"cwd":"/second"}));
            if repeat {
                chunk(
                    &mut socket,
                    &shell,
                    json!([
                        {"kind":"project.updated","sequence":102,"project":removed},
                        {"kind":"project.updated","sequence":103,"project":project}
                    ]),
                );
            }
            success(&mut socket, &read["id"], reply.clone());
        }
        assert_eq!(request(&mut socket)["_tag"], "Interrupt");
    });
    let (client, _) = connect(&host, true);
    let Event::Shell(view) = client.next() else {
        panic!("project update")
    };
    let checkouts = view.git_checkouts("t");
    assert_eq!(checkouts.len(), 2);
    client.command(Command::GitStatus(checkouts[1].clone()));
    let Event::GitStatus {
        result: Ok(status), ..
    } = client.next()
    else {
        panic!("second checkout")
    };
    assert!(status.can_commit());
    client.command(Command::Commit {
        status,
        paths: vec!["notes.md".into()],
        message: "On the second branch".into(),
    });
    assert!(matches!(client.next(), Event::Shell(_)));
    assert!(matches!(
        client.next(),
        Event::Committed {
            result: Err(Error::StaleSelection),
            ..
        }
    ));
    client.command(Command::Close);
    peer.join().expect("test peer");
}

#[test]
fn branch_pages_stay_on_the_selected_checkout_and_require_a_forward_cursor() {
    use t3_client::RefQuery;
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        let mut socket = listen(server, false);
        for cursor in [0, 1] {
            let read = request(&mut socket);
            assert_eq!(read["tag"], "vcs.listRefs");
            assert_eq!(
                read["payload"],
                json!({
                    "cwd":"/fixture","query":"fix","refKind":"all","includeMatchingRemoteRefs":true,
                    "cursor":cursor,"limit":100
                })
            );
            success(
                &mut socket,
                &read["id"],
                json!({
                    "isRepo":true,"hasPrimaryRemote":true,"isAtRepositoryRoot":true,
                    "refs":[{"name":"fix","current":true,"isDefault":false,"worktreePath":"/fixture",
                             "upstreamRef":"refs/remotes/origin/fix"}],
                    "totalCount":2,"nextCursor":1
                }),
            );
        }
        assert_eq!(request(&mut socket)["_tag"], "Interrupt");
    });
    let (client, checkout) = connect(&host, false);
    let mut query = RefQuery {
        checkout,
        query: "fix".into(),
        cursor: 0,
    };
    let mut foreign = query.clone();
    foreign.checkout.cwd = "/other".into();
    client.command(Command::ListRefs(foreign));
    assert!(matches!(
        client.next(),
        Event::Refs {
            result: Err(Error::StaleSelection),
            ..
        }
    ));
    client.command(Command::ListRefs(query.clone()));
    let Event::Refs {
        request,
        result: Ok(page),
    } = client.next()
    else {
        panic!("branch page")
    };
    assert_eq!(request, query);
    assert_eq!(page.refs[0].name, "fix");
    assert!(page.refs[0].current);
    assert_eq!(page.total_count, 2);
    query.cursor = page.next_cursor.expect("next page");
    client.command(Command::ListRefs(query));
    assert!(matches!(
        client.next(),
        Event::Refs {
            result: Err(Error::Protocol),
            ..
        }
    ));
    client.command(Command::Close);
    peer.join().expect("test peer");
}

#[test]
fn commit_rechecks_the_branch_and_selected_paths_and_acks_streamed_progress_once() {
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        let mut socket = listen(server, true);
        let mut outside = status();
        outside["workingTree"]["rootPath"] = json!("/different-worktree");
        check_status(&mut socket, outside);
        check_status(&mut socket, status());
        let mut moved = status();
        moved["refName"] = json!("other");
        check_status(&mut socket, moved);
        check_status(&mut socket, status());
        check_status(&mut socket, status());
        let commit = request(&mut socket);
        assert_eq!(commit["tag"], "git.runStackedAction");
        let id = &commit["payload"]["actionId"];
        assert!(
            id.as_str()
                .is_some_and(|value| uuid::Uuid::parse_str(value).is_ok())
        );
        assert_eq!(
            commit["payload"],
            json!({
                "actionId":id,"cwd":"/fixture","action":"commit","commitMessage":"Save notes",
                "expectedBranch":"main","filePaths":["notes.md"],"threadId":"t","projectId":"p"
            })
        );
        let mut update = json!({"actionId":id,"cwd":"/fixture","action":"commit","kind":"action_started","phases":["commit"]});
        chunk(&mut socket, &commit["id"], json!([update]));
        update["kind"] = json!("action_finished");
        update["result"] = json!({"action":"commit","commit":{"status":"created","commitSha":"ab12cd34","subject":"Save notes"},
            "branch":{"status":"skipped_not_requested"},"push":{"status":"skipped_not_requested"},"pr":{"status":"skipped_not_requested"}});
        chunk(&mut socket, &commit["id"], json!([update]));
        success(&mut socket, &commit["id"], Value::Null);
        assert_eq!(request(&mut socket)["_tag"], "Interrupt");
    });
    let (client, checkout) = connect(&host, true);
    let read = || {
        client.command(Command::GitStatus(checkout.clone()));
        let Event::GitStatus { result: Ok(s), .. } = client.next() else {
            panic!("status")
        };
        s
    };
    let outside = read();
    assert!(!outside.can_commit());
    client.command(Command::Commit {
        status: outside,
        paths: vec!["notes.md".into()],
        message: "Save notes".into(),
    });
    assert!(matches!(
        client.next(),
        Event::Committed {
            result: Err(Error::InvalidCommand),
            ..
        }
    ));
    let report = read();
    for path in ["not-selected", "../outside", ""] {
        client.command(Command::Commit {
            status: report.clone(),
            paths: vec![path.into()],
            message: "Save notes".into(),
        });
        assert!(matches!(
            client.next(),
            Event::Committed {
                result: Err(Error::InvalidCommand),
                ..
            }
        ));
    }
    let ask = |status| {
        client.command(Command::Commit {
            status,
            paths: vec!["notes.md".into()],
            message: "Save notes".into(),
        })
    };
    ask(report);
    assert!(matches!(
        client.next(),
        Event::Committed {
            result: Err(Error::StaleSelection),
            ..
        }
    ));
    let ready = read();
    ask(ready.clone());
    assert!(matches!(
        client.next(),
        Event::Committed {
            result: Ok(t3_client::CommitOutcome::Created { .. }),
            ..
        }
    ));
    ask(ready);
    assert!(matches!(
        client.next(),
        Event::Committed {
            result: Err(Error::StaleSelection),
            ..
        }
    ));
    client.command(Command::Close);
    peer.join().expect("test peer");
}
