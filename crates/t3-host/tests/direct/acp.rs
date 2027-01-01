use super::*;
use globe_engine::models::LocalAgent;
use serde_json::json;

fn configure(f: &Fixture, shared: bool) {
    let mut catalog = f.engine.models();
    let agent = |name: &str, executable: &str, shared: bool| -> LocalAgent {
        serde_json::from_value(json!({
            "name":name, "executable":f._dir.path().join(executable),
            "arguments":["host-only-argument"], "models":["small","hidden","large"],
            "hidden":["hidden"], "shared":shared
        }))
        .unwrap()
    };
    catalog.set_local_agents(vec![
        agent("Shared assistant", "agent", shared),
        agent("Private assistant", "agent", false),
        agent("Unavailable assistant", "missing", true),
    ]);
    f.engine.set_models(catalog);
}

fn running_agent() -> Fixture {
    let f = Fixture::with_builtin_stub(false);
    globe_testing::script(
        &f._dir.path().join("agent"),
        r#"#!/bin/sh
set -eu
test "$#" = 1 && test "$1" = host-only-argument
receive() {
  IFS= read -r request
  printf '%s\n' "$request" >> frames
}
receive
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1,"agentCapabilities":{"promptCapabilities":{"image":true}}}}'
receive
echo '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"probe","models":{"currentModelId":"small","availableModels":[{"modelId":"small"},{"modelId":"large"}]}}}'
receive
echo '{"jsonrpc":"2.0","id":2,"result":{}}'
for turn in 3 4; do
  receive
  case "$request" in *"Ask first"*)
    echo '{"jsonrpc":"2.0","id":23,"method":"session/request_permission","params":{"sessionId":"probe","toolCall":{"toolCallId":"step","title":"Inspect","rawInput":{"secret":"not for the client"},"content":[{"type":"content","content":{"type":"text","text":"Read sample.txt"}}]},"options":[{"optionId":"persist","kind":"allow_always","name":"Always"},{"optionId":"one","kind":"allow_once","name":"Once"},{"optionId":"no","kind":"reject_once","name":"Reject"}]}}'
    receive
    ;;
  esac
  printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"probe","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"reply %s"}}}}\n' "$turn"
  printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$turn"
done
receive
"#,
    );
    configure(&f, true);
    f
}

fn requested(client: &Client) -> ModelSelection {
    let Event::Config(config) = client.next() else {
        panic!("missing config")
    };
    let provider = config
        .providers
        .iter()
        .find(|p| p.driver == "acpRegistry" && p.installed)
        .unwrap();
    assert!(matches!(client.next(), Event::Shell(_)));
    ModelSelection::new(&provider.instance_id, "large")
}

fn launch(project: &Space, selection: ModelSelection) -> Command {
    Command::Launch {
        project_id: project.id(),
        title: "Trusted agent".into(),
        model_selection: selection,
        workspace: Workspace::Root,
        text: "First".into(),
        images: Vec::new(),
        plan: false,
    }
}

#[test]
fn paired_acp_plan_negotiates_the_native_mode_and_keeps_supervised_followups() {
    let f = Fixture::with_builtin_stub(false);
    let executable = f._dir.path().join("agent");
    globe_testing::script(
        &executable,
        r#"#!/bin/sh
set -eu
receive() {
  IFS= read -r request
  printf '%s\n' "$request" >> frames
}
receive
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1}}'
receive
echo '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"s","models":{"currentModelId":"small","availableModels":[{"modelId":"small"},{"modelId":"large"}]},"modes":{"currentModeId":"build","availableModes":[{"id":"build","name":"Build"},{"id":"https://agentclientprotocol.com/protocol/session-modes#plan","name":"Plan"}]}}}'
receive
echo '{"jsonrpc":"2.0","id":2,"result":{}}'
receive
echo '{"jsonrpc":"2.0","id":3,"result":{}}'
for turn in 4 5; do
  receive
  printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"proposal %s"}}}}\n' "$turn"
  printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$turn"
done
receive
"#,
    );
    let discovery = async_io::block_on(globe_core::runtime::acp::check(
        &executable,
        &[],
        None,
        globe_core::runtime::acp::Check::Models,
    ))
    .unwrap()
    .models
    .unwrap();
    assert!(discovery.plan);
    let mut agent = LocalAgent::new("Planner".into(), executable, vec![], discovery.ids).unwrap();
    agent.set_plan_support(discovery.plan);
    agent.set_shared(true);
    let mut catalog = f.engine.models();
    catalog.set_local_agents(vec![agent]);
    f.engine.set_models(catalog);
    let listener = f.listen(true);
    let writer = Client::new(&listener, &token());
    let Event::Config(config) = writer.next() else {
        panic!("missing config")
    };
    let provider = config
        .providers
        .iter()
        .find(|p| p.driver == "acpRegistry")
        .unwrap();
    let selection = ModelSelection::new(&provider.instance_id, "large");
    assert!(selection.can_plan(&config.providers));
    assert!(matches!(writer.next(), Event::Shell(_)));
    let mut command = launch(&f.shown, selection);
    if let Command::Launch { plan, .. } = &mut command {
        *plan = true;
    }
    writer.send(command);
    let thread = writer.wait_for("completed ACP plan", |event| match event {
        Event::Shell(shell) => shell.threads.into_iter().find(|t| t.status == "completed"),
        _ => None,
    });
    assert_eq!(thread.interaction_mode, "plan");
    assert_eq!(thread.runtime_mode, "approval-required");
    writer.send(Command::Open(thread.id.clone()));
    writer.until_reply("proposal 4");
    writer.send(Command::Send {
        thread,
        images: vec![],
        model_selection: None,
        text: "Refine the plan".into(),
        steer: None,
    });
    writer.until_reply("proposal 5");
    let frames: Vec<serde_json::Value> = fs::read_to_string(f.shown.root.join("frames"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(frames[2]["method"], "session/set_model");
    assert_eq!(frames[3]["method"], "session/set_mode");
    assert_eq!(
        frames[3]["params"],
        json!({"sessionId":"s", "modeId":"https://agentclientprotocol.com/protocol/session-modes#plan"})
    );
    assert_eq!(frames[4]["params"]["prompt"][0]["text"], "First");
    assert_eq!(frames[5]["params"]["prompt"][0]["text"], "Refine the plan");
}

#[test]
fn an_operator_can_answer_a_live_acp_permission_only_for_that_action() {
    use t3_client::Decision;
    for (decision, expected) in [(Decision::Accept, "one"), (Decision::Decline, "no")] {
        let f = running_agent();
        let listener = f.listen(true);
        let writer = Client::new(&listener, &token());
        let mut command = launch(&f.shown, requested(&writer));
        if let Command::Launch { text, .. } = &mut command {
            *text = "Ask first".into();
        }
        writer.send(command);
        let row = writer.wait_for("live ACP request", |event| match event {
            Event::Shell(shell) => shell.threads.into_iter().find(|t| t.status == "waiting"),
            _ => None,
        });
        let detail = |client: &Client| {
            client.send(Command::Open(row.id.clone()));
            client.wait_for("ACP detail", |event| match event {
                Event::Thread(thread) if thread.id == row.id => Some(thread),
                _ => None,
            })
        };
        let request = detail(&writer)
            .approvals
            .pop()
            .expect("an operator sees the request");
        assert!(request.prompt.contains("Read sample.txt"));
        assert!(!request.prompt.contains("not for the client"));
        let options: Vec<_> = request.options.iter().map(|o| o.decision).collect();
        assert_eq!(options, [Decision::Accept, Decision::Decline]);
        let read = f.listen(false);
        let reader = Client::new(&read, &token());
        reader.start(false);
        assert!(detail(&reader).approvals.is_empty());
        writer.send(Command::Respond {
            thread_id: row.id.clone(),
            request_id: request.id,
            decision,
        });
        writer.until_reply("reply 3");
        let frames = fs::read_to_string(f.shown.root.join("frames")).unwrap();
        let response: serde_json::Value =
            serde_json::from_str(frames.lines().last().unwrap()).unwrap();
        assert_eq!(response["id"], 23);
        assert_eq!(response["result"]["outcome"]["optionId"], expected);
    }
}

#[test]
fn paired_acp_sends_a_picture_launch_and_private_document_followup() {
    let f = running_agent();
    let listener = f.listen(true);
    let writer = Client::new(&listener, &token());
    let mut initial = launch(&f.shown, requested(&writer));
    if let Command::Launch { text, images, .. } = &mut initial {
        text.clear();
        images.push(images::picture("drawing.png"));
    }
    writer.send(initial);
    let thread = writer.wait_for("completed picture turn", |event| match event {
        Event::Shell(shell) => shell.threads.into_iter().find(|t| t.status == "completed"),
        _ => None,
    });
    writer.send(Command::Open(thread.id.clone()));
    writer.until_reply("reply 3");
    writer.send(Command::Send {
        thread: thread.clone(),
        images: vec![t3_client::UploadImage::file("notes.txt", b"private notes".to_vec()).unwrap()],
        model_selection: None,
        text: "Compare".into(),
        steer: None,
    });
    let view = writer.until_reply("reply 4");
    let sent: Vec<_> = view.messages.iter().filter(|m| m.role == "user").collect();
    assert_eq!(sent[0].attachments[0].name, "drawing.png");
    assert_eq!(sent[1].attachments[0].name, "notes.txt");
    assert_eq!(sent[1].text, "Compare");
    let frames: Vec<serde_json::Value> = fs::read_to_string(f.shown.root.join("frames"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        frames[3]["params"]["prompt"],
        json!([{"type":"image","mimeType":"image/png","data":images::PNG}])
    );
    let prompt = frames[4]["params"]["prompt"][0]["text"].as_str().unwrap();
    assert!(prompt.starts_with("Compare") && prompt.contains("notes.txt"));
    assert!(!prompt.contains("private notes"));
    let owner = f.engine.thread(&thread.id).unwrap();
    let folder = owner.read(|thread| thread.pictures_folder().unwrap());
    let record = owner.record();
    let file = &record.session.turns()[1].pictures[0];
    assert!(prompt.contains(&file.file));
    assert_eq!(file.document_bytes(&folder).unwrap(), b"private notes");
    assert!(!folder.starts_with(&f.shown.root));
}

#[test]
fn the_host_selects_an_advertised_model_and_keeps_it_for_follow_ups() {
    let f = running_agent();
    let listener = f.listen(true);
    let writer = Client::new(&listener, &token());
    let choice = requested(&writer);
    writer.send(launch(&f.shown, choice.clone()));
    let thread = writer.wait_for("completed ACP turn", |event| match event {
        Event::Shell(shell) => shell.threads.into_iter().find(|t| t.status == "completed"),
        _ => None,
    });
    assert_eq!(thread.model_selection.instance_id, choice.instance_id);
    assert_eq!(thread.model_selection.model, "large");
    writer.send(Command::Open(thread.id.clone()));
    writer.until_reply("reply 3");
    writer.send(Command::Send {
        images: Vec::new(),
        steer: None,
        thread,
        model_selection: None,
        text: "Second".into(),
    });
    writer.until_reply("reply 4");
    let frames: Vec<serde_json::Value> = fs::read_to_string(f.shown.root.join("frames"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(frames[1]["params"]["cwd"], json!(f.shown.root));
    assert_eq!(frames[2]["method"], "session/set_model");
    assert_eq!(frames[2]["params"]["modelId"], "large");
    assert_eq!(frames[3]["params"]["prompt"][0]["text"], "First");
    assert_eq!(frames[4]["params"]["prompt"][0]["text"], "Second");
    assert!(!f.hidden.root.join("frames").exists());
    let reader_listener = f.listen(false);
    let reader = Client::new(&reader_listener, &token());
    let reader_shell = reader.start(false);
    assert_eq!(
        reader_shell.threads[0].model_selection.instance_id,
        "orbitExternal"
    );
    assert_eq!(reader_shell.threads[0].model_selection.model, "external");
    configure(&f, false);
    let reconnected = Client::new(&listener, &token());
    let shell = reconnected.start(true);
    assert_eq!(
        shell.threads[0].model_selection.instance_id,
        "orbitExternal"
    );
    reconnected.send(Command::Open(shell.threads[0].id.clone()));
    reconnected.until_reply("reply 4");
    reconnected.send(Command::Send {
        images: Vec::new(),
        steer: None,
        thread: shell.threads[0].clone(),
        model_selection: Some(choice),
        text: "Revoked".into(),
    });
    assert!(matches!(reconnected.next(), Event::Error(Error::Rejected)));
    assert_eq!(
        fs::read_to_string(f.shown.root.join("frames"))
            .unwrap()
            .lines()
            .count(),
        5
    );
}

#[test]
fn client_input_cannot_choose_a_program_project_or_undisclosed_model() {
    let f = running_agent();
    let listener = f.listen(true);
    let writer = Client::new(&listener, &token());
    let selected = requested(&writer);
    let reader_listener = f.listen(false);
    let reader = Client::new(&reader_listener, &token());
    reader.start(false);
    reader.send(launch(&f.shown, selected.clone()));
    assert!(matches!(
        reader.next(),
        Event::Error(Error::PermissionDenied)
    ));

    let other_listener = f.listen(true);
    let other = Client::new(&other_listener, &token());
    let other_choice = requested(&other);
    assert_ne!(other_choice.instance_id, selected.instance_id);
    for choice in [
        other_choice,
        ModelSelection::new(&selected.instance_id, "default"),
        ModelSelection::new(&selected.instance_id, "unlisted"),
        ModelSelection::new("/bin/false", "large"),
        serde_json::from_value(json!({
            "instanceId":selected.instance_id, "model":"large",
            "options":{"command":"/bin/false","arguments":["remote-option"]}
        }))
        .unwrap(),
    ] {
        writer.send(launch(&f.shown, choice));
        assert!(matches!(writer.next(), Event::Error(Error::Rejected)));
    }
    writer.send(launch(&f.hidden, selected.clone()));
    assert!(matches!(writer.next(), Event::Error(Error::InvalidCommand)));
    let mut plan = launch(&f.shown, selected);
    if let Command::Launch { plan, .. } = &mut plan {
        *plan = true;
    }
    writer.send(plan);
    assert!(matches!(
        writer.next(),
        Event::Error(Error::Rejected | Error::PermissionDenied)
    ));
    assert!(!f.shown.root.join("frames").exists());
    assert!(!f.hidden.root.join("frames").exists());
    assert!(f.engine.project_threads(&f.shown).is_empty());
}

#[test]
fn only_operators_see_opted_in_agents_and_listing_never_starts_them() {
    let f = Fixture::with_builtin_stub(false);
    let started = f._dir.path().join("unexpected");
    globe_testing::script(
        &f._dir.path().join("agent"),
        &format!("#!/bin/sh\ntouch '{}'\n", started.display()),
    );
    configure(&f, true);
    for operate in [false, true] {
        let listener = f.listen(operate);
        let client = Client::new(&listener, &token());
        let Event::Config(config) = client.next() else {
            panic!("missing config")
        };
        let acp: Vec<_> = config
            .providers
            .iter()
            .filter(|p| p.driver == "acpRegistry")
            .collect();
        if !operate {
            assert!(acp.is_empty());
            continue;
        }
        assert_eq!(acp.len(), 2);
        let ready = acp[0];
        assert_eq!(ready.display_name.as_deref(), Some("Shared assistant"));
        assert!(ready.enabled && ready.installed);
        assert_eq!(ready.status, "ready");
        assert_eq!(ready.auth.as_ref().unwrap().status, "unknown");
        assert_eq!(ready.availability.as_deref(), Some("available"));
        assert!(ready.message.is_none());
        assert!(!ready.instance_id.contains("agent") && !ready.instance_id.contains("host-only"));
        assert_eq!(
            ready.models.iter().map(|m| &*m.slug).collect::<Vec<_>>(),
            ["small", "large"]
        );
        assert!(ready.models[0].is_default && !ready.models[1].is_default);
        assert_eq!(acp[1].status, "error");
        assert!(!acp[1].installed);
        assert_eq!(acp[1].availability.as_deref(), Some("unavailable"));
        assert!(
            acp[1]
                .message
                .as_deref()
                .is_some_and(|m| m.contains("executable") && !m.contains("host-only"))
        );
    }
    assert!(!started.exists());
}
