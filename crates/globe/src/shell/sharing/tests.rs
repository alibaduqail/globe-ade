use super::{Origin, Panel};
use crate::shell::tests::{click, setup};
use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext, px, size};

#[gpui::test]
fn each_destination_stays_reachable_in_the_shortest_settings_window(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(crate::placement::LEAST);
    w.update(|window, cx| {
        shell.update(cx, |s, cx| s.open_panel(Panel::LocalServer, window, cx));
    });
    w.run_until_parked();
    let sidebar = w.debug_bounds("sidebar").expect("settings navigation");
    for id in ["appearance", "local-server", "phone", "shortcuts"] {
        let item = w.debug_bounds(id).expect("settings item");
        assert!(
            item.top() >= sidebar.top() && item.bottom() <= sidebar.bottom(),
            "{id} clipped"
        );
    }
    click(w, "shortcuts");
    assert!(shell.read_with(w, |s, _| s.panel == Some(Panel::Shortcuts)));
}

#[gpui::test]
fn each_switch_grants_only_its_own_access_until_settings_close(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    // Tall enough to press every switch without scrolling.
    w.simulate_resize(size(px(720.), px(1600.)));
    let open = |w: &mut VisualTestContext| {
        w.update(|window, cx| {
            shell.update(cx, |s, cx| s.open_panel(Panel::LocalServer, window, cx));
        });
        w.run_until_parked();
    };
    let grants = |w: &VisualTestContext| {
        shell.read_with(w, |s, _| {
            let access = s.share_draft().unwrap().access();
            [
                access.operate,
                access.changes,
                access.files,
                access.edit_files,
                access.terminal,
            ]
        })
    };
    open(w);
    assert_eq!(grants(w), [false; 5]);
    assert!(shell.read_with(w, |s, _| s.share_draft().unwrap().extras.is_empty()));
    click(w, "local-server-edit-issues");
    let access = shell.read_with(w, |s, _| s.share_draft().unwrap().access());
    assert!(access.issues && access.edit_issues);
    assert_eq!(
        access.scopes(),
        ["orchestration:read", "issues:read", "issues:write"]
    );
    assert_eq!(grants(w), [false; 5]);
    click(w, "local-server-edit-issues");
    let access = shell.read_with(w, |s, _| s.share_draft().unwrap().access());
    assert_eq!(access.scopes(), ["orchestration:read", "issues:read"]);
    click(w, "local-server-edit-issues");
    click(w, "local-server-issues");
    assert!(shell.read_with(w, |s, _| s.share_draft().unwrap().extras.is_empty()));
    click(w, "local-server-issues");
    let access = shell.read_with(w, |s, _| s.share_draft().unwrap().access());
    assert_eq!(access.scopes(), ["orchestration:read", "issues:read"]);
    assert_eq!(grants(w), [false; 5]);
    click(w, "local-server-issues");
    assert!(shell.read_with(w, |s, _| s.share_draft().unwrap().extras.is_empty()));
    for (selector, is_git) in [
        ("local-server-git", true),
        ("local-server-tailscale", false),
    ] {
        click(w, selector);
        let grant = shell.read_with(w, |s, _| s.share_draft().unwrap());
        assert_eq!(grant.access().git_write, is_git);
        assert_eq!(grant.extras.contains(&super::Permission::Tailnet), !is_git);
        assert_eq!(grants(w), [false; 5]);
        click(w, selector);
        assert!(shell.read_with(w, |s, _| s.share_draft().unwrap().extras.is_empty()));
    }
    for (selector, expected) in [
        ("local-server-operate", [true, false, false, false, false]),
        ("local-server-changes", [false, true, false, false, false]),
        ("local-server-files", [false, false, true, false, false]),
        ("local-server-terminal", [false, false, false, false, true]),
    ] {
        click(w, selector);
        assert_eq!(grants(w), expected);
        click(w, selector);
        assert_eq!(grants(w), [false; 5]);
    }
    click(w, "local-server-edit-files");
    assert_eq!(grants(w), [false, false, true, true, false]);
    click(w, "local-server-edit-files");
    assert_eq!(grants(w), [false, false, true, false, false]);
    click(w, "local-server-edit-files");
    click(w, "local-server-files");
    assert_eq!(grants(w), [false; 5]);
    click(w, "local-server-terminal");
    click(w, "local-server-edit-issues");
    click(w, "done");
    open(w);
    assert_eq!(grants(w), [false; 5]);
    assert!(shell.read_with(w, |s, _| s.share_draft().unwrap().extras.is_empty()));
    assert!(w.debug_bounds("local-server-token").is_none());
}

#[gpui::test]
fn switching_projects_discards_access_and_a_pending_press(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    let other = tempfile::tempdir().unwrap();
    w.simulate_resize(size(px(900.), px(760.)));
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.open_folders(vec![other.path().to_owned()], window, cx);
            s.open_panel(Panel::LocalServer, window, cx);
        });
    });
    w.run_until_parked();
    w.simulate_keystrokes("pagedown");
    w.run_until_parked();
    click(w, "local-server-files");
    let point = w.debug_bounds("local-server-terminal").unwrap().center();
    w.simulate_mouse_down(point, MouseButton::Left, Modifiers::default());
    w.update(|window, cx| {
        shell.update(cx, |s, cx| s.switch(0, window, cx));
    });
    w.run_until_parked();
    w.simulate_mouse_up(point, MouseButton::Left, Modifiers::default());
    let access = shell.read_with(w, |s, _| s.share_draft().unwrap().access());
    assert!(!access.terminal && !access.files);
    for origin in [Origin::Welcome, Origin::Scratch] {
        shell.update(w, |s, cx| {
            s.spaces[s.active].origin = origin;
            cx.notify();
        });
        w.run_until_parked();
        assert!(w.debug_bounds("local-server-start").is_none());
    }
}

#[gpui::test]
fn a_custom_frontend_needs_agreement_grants_nothing_and_can_be_undone(cx: &mut TestAppContext) {
    let (shell, w) = setup(cx);
    w.simulate_resize(size(px(900.), px(1600.)));
    let open = |w: &mut VisualTestContext| {
        w.update(|window, cx| {
            shell.update(cx, |s, cx| s.open_panel(Panel::LocalServer, window, cx));
        });
        w.run_until_parked();
    };
    let frontend = |w: &VisualTestContext| {
        shell.read_with(w, |s, _| {
            let grant = s.share_draft().unwrap();
            assert_eq!(grant.access().scopes(), ["orchestration:read"]);
            grant.frontend
        })
    };
    let pick = |w: &mut VisualTestContext, folder: &std::path::Path| {
        click(w, "local-server-frontend-choose");
        assert!(w.did_prompt_for_paths());
        let folder = folder.to_owned();
        w.simulate_path_prompt_response(|_| Some(vec![folder]));
        w.run_until_parked();
    };
    let build = tempfile::tempdir().unwrap();
    open(w);
    assert_eq!(frontend(w), None);

    std::fs::write(build.path().join("index.html"), "app").unwrap();
    pick(w, build.path());
    assert!(w.debug_bounds("local-server-frontend-trust").is_none());

    std::fs::create_dir(build.path().join("assets")).unwrap();
    pick(w, build.path());
    assert_eq!(frontend(w), None, "picking a folder is not an agreement");
    click(w, "local-server-frontend-cancel");
    w.run_until_parked();
    assert!(w.debug_bounds("local-server-frontend-trust").is_none());

    // A web page can't edit issues, whichever the owner turns on first.
    pick(w, build.path());
    click(w, "local-server-edit-issues");
    w.run_until_parked();
    click(w, "local-server-frontend-trust");
    w.run_until_parked();
    assert!(shell.read_with(w, |s, _| s.share_draft().unwrap().frontend.is_none()));
    click(w, "local-server-issues");
    w.run_until_parked();
    click(w, "local-server-frontend-trust");
    w.run_until_parked();
    let real = build.path().canonicalize().unwrap();
    assert_eq!(frontend(w), Some(real.clone()));
    click(w, "local-server-edit-issues");
    w.run_until_parked();
    assert_eq!(frontend(w), Some(real.clone()));

    // The choice outlives Settings, and a folder that waits for review does not.
    click(w, "local-server-frontend-choose");
    w.run_until_parked();
    click(w, "done");
    let late = real.clone();
    w.simulate_path_prompt_response(|_| Some(vec![late]));
    w.run_until_parked();
    open(w);
    assert!(w.debug_bounds("local-server-frontend-trust").is_none());
    assert_eq!(frontend(w), Some(real));

    click(w, "local-server-frontend-restore");
    w.run_until_parked();
    assert_eq!(frontend(w), None);
    assert!(w.debug_bounds("local-server-frontend-restore").is_none());

    // Another project starts without it.
    pick(w, build.path());
    click(w, "local-server-frontend-trust");
    w.run_until_parked();
    let other = tempfile::tempdir().unwrap();
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.open_folders(vec![other.path().to_owned()], window, cx);
            s.open_panel(Panel::LocalServer, window, cx);
        });
    });
    w.run_until_parked();
    assert_eq!(frontend(w), None);
}

mod suggestions {
    use super::super::{State, suggestions::Suggestions};
    use crate::shell::{
        Panel,
        host::tests::{Served, until},
        tests::click,
    };
    use async_tungstenite::tungstenite::{Message, WebSocket, client, client::IntoClientRequest};
    use globe_host::service::SuggestionState;
    use gpui::{TestAppContext, VisualTestContext, px, size};
    use serde_json::{Value, json};
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpStream,
        time::Duration,
    };

    fn text(w: &mut VisualTestContext) -> String {
        w.read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default()
    }

    fn settle(w: &mut VisualTestContext, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
        until(w, |w| {
            w.executor().advance_clock(Duration::from_millis(500));
            done(w)
        });
    }

    fn post(address: &str, path: &str, body: &str) -> Value {
        let authority = address.strip_prefix("http://").unwrap();
        let mut stream = TcpStream::connect(authority).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(15)))
            .unwrap();
        write!(
            stream,
            "POST {path} HTTP/1.1\r\nHost: {authority}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        while reader.read_line(&mut line).unwrap() > 0 && line != "\r\n" {
            line.clear();
        }
        let mut json = String::new();
        reader.read_to_string(&mut json).unwrap();
        serde_json::from_str(&json).unwrap()
    }

    fn guest(address: &str, code: &str) -> WebSocket<TcpStream> {
        let form = format!(
            "grant_type=urn:ietf:params:oauth:grant-type:token-exchange&subject_token_type=urn:t3:params:oauth:token-type:environment-bootstrap&requested_token_type=urn:ietf:params:oauth:token-type:access_token&subject_token={code}"
        );
        let grant = post(address, "/oauth/token", &form);
        assert_eq!(grant["scope"], "orchestration:read");
        let bearer = grant["access_token"].as_str().unwrap();
        let authority = address.strip_prefix("http://").unwrap();
        let tcp = TcpStream::connect(authority).unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
        let mut request = format!("ws://{authority}/ws?orchestrationProtocol=2")
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert("authorization", format!("Bearer {bearer}").parse().unwrap());
        client(request, tcp).unwrap().0
    }

    fn propose(ws: &mut WebSocket<TcpStream>, thread: &str, id: &str, text: &str) -> Value {
        let payload = json!({"threadId":thread,"proposalId":id,"text":text});
        let frame = json!({"_tag":"Request","id":id,"tag":"orbit.guest.propose","payload":payload});
        ws.send(Message::text(frame.to_string())).unwrap();
        loop {
            let reply: Value = serde_json::from_slice(&ws.read().unwrap().into_data()).unwrap();
            if reply["requestId"] == id {
                return reply["exit"]["value"]["proposal"].clone();
            }
        }
    }

    fn listed(shell: &gpui::Entity<crate::shell::Shell>, w: &VisualTestContext) -> Suggestions {
        shell.read_with(w, |s, _| Suggestions::copy_of(&s.sharing.suggestions))
    }

    #[gpui::test]
    fn the_owner_sends_or_declines_each_suggestion_a_guest_queued(cx: &mut TestAppContext) {
        let served = Served::new();
        let data = served.engine.archive().unwrap().root().to_owned();
        // One-shot owner commands require the same private profile as a real host.
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
        let host_lock = std::fs::File::create(data.join("lock")).unwrap();
        host_lock.try_lock().unwrap();
        globe_host::serve_window_for_test(&served.engine);
        // Load this chat through the same project listing as the first window.
        let project = data.join("project").canonicalize().unwrap();
        let mut record = globe_engine::history::Record::new(project.clone());
        record.title = "Guest chat".into();
        record
            .session
            .import_exchange("Earlier prompt".into(), "Earlier answer".into());
        record.sources.insert(0, Default::default());
        served
            .engine
            .archive()
            .unwrap()
            .save(&record, Vec::new())
            .recv_blocking()
            .unwrap()
            .unwrap();
        let thread = record.id;
        let (shell, w) = served.open(cx);
        w.simulate_resize(size(px(1200.), px(1600.)));
        until(w, |_| {
            served
                .engine
                .service_ready(&globe_engine::engine::space_id(&project))
        });
        let chat = |s: &crate::shell::Shell, cx: &gpui::App| {
            let threads = &s.spaces[s.active].threads;
            let found = threads.iter().find(|chat| chat.read(cx).id() == thread);
            found.map(|chat| chat.entity_id())
        };
        until(w, |w| shell.read_with(w, |s, cx| chat(s, cx).is_some()));
        let id = shell.read_with(w, |s, cx| chat(s, cx)).unwrap();
        w.update(|window, cx| shell.update(cx, |s, cx| s.select_thread(id, window, cx)));
        w.update(|window, cx| {
            shell.update(cx, |s, cx| s.open_panel(Panel::LocalServer, window, cx));
        });
        settle(w, |w| w.debug_bounds("local-server-start").is_some());
        click(w, "local-server-start");
        settle(w, |w| w.debug_bounds("local-server-address").is_some());
        click(w, "local-server-address");
        let address = text(w);
        click(w, "local-server-suggest");
        settle(w, |w| text(w).contains("#token="));
        let link = text(w);
        let code = link.split_once("#token=").unwrap().1.to_owned();
        let mut ws = guest(&address, &code);
        let send = "Please run the Linux tests.";
        let refuse = "Delete the build folder.";
        assert_eq!(propose(&mut ws, &thread, "send", send)["state"], "pending");
        assert_eq!(
            propose(&mut ws, &thread, "drop", refuse)["state"],
            "pending"
        );

        let globe_host::service::AuthResult::Suggestions(queued) =
            globe_host::service::manage_auth(
                &data,
                "test",
                globe_host::service::AuthAction::Suggestions,
            )
            .unwrap()
        else {
            panic!("The owner must receive the list of suggestions");
        };
        assert_eq!(queued.len(), 2);
        settle(w, |w| listed(&shell, w).pending() == 2);
        assert!(shell.read_with(w, |s, _| matches!(s.sharing.state, State::Serving { .. })));
        let button = |prefix: &str, body: &str| -> &'static str {
            let list = listed(&shell, w);
            let id = list.id_of(body).unwrap();
            Box::leak(format!("local-server-{prefix}-{id}").into_boxed_str())
        };
        let decline = button("decline", refuse);
        let accept = button("send", send);
        click(w, decline);
        settle(w, |w| {
            listed(&shell, w).state_of(refuse) == Some(SuggestionState::Declined)
        });
        click(w, accept);
        settle(w, |w| {
            !matches!(
                listed(&shell, w).state_of(send),
                Some(SuggestionState::Pending) | None
            )
        });
        assert_ne!(
            listed(&shell, w).state_of(send),
            Some(SuggestionState::Declined)
        );

        click(w, "local-server-stop");
        settle(w, |w| w.debug_bounds("local-server-start").is_some());
        assert_eq!(listed(&shell, w).pending(), 0);
        settle(w, |_| ws.read().is_err());
    }
}
