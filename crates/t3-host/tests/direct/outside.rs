use super::*;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use globe_engine::engine::cli::workflows::{Action, Snapshot, WebhookRequest};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;

const JSON: &str = "application/json";
const FORM: &str = "application/x-www-form-urlencoded";
const CALLBACK: &str = "http://127.0.0.1:58942/return";

fn form(items: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(items.iter().copied())
        .finish()
}

struct Response {
    status: u16,
    head: String,
    data: String,
}

impl Response {
    fn json(&self) -> Value {
        serde_json::from_str(&self.data).unwrap()
    }
    fn header(&self, prefix: &str) -> &str {
        self.head
            .lines()
            .find_map(|h| h.strip_prefix(prefix))
            .unwrap()
    }
}

fn http(listener: &Listener, path: &str, headers: &str, entity: Option<(&str, &str)>) -> Response {
    let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, listener.port())).unwrap();
    socket.set_read_timeout(Some(WAIT)).unwrap();
    let method = if entity.is_some() { "POST" } else { "GET" };
    let (mime, body) = entity.unwrap_or((JSON, ""));
    write!(socket,"{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{headers}Content-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",listener.port(),body.len()).unwrap();
    let mut response = String::new();
    socket.read_to_string(&mut response).unwrap();
    let (head, data) = response.split_once("\r\n\r\n").unwrap();
    assert!(head.contains("Cache-Control: no-store"));
    Response {
        status: head.split_whitespace().nth(1).unwrap().parse().unwrap(),
        head: head.to_owned(),
        data: data.to_owned(),
    }
}

#[derive(Clone, Copy)]
enum Invitation {
    ContextMerge,
    ContextTransfers,
    WorkflowAuthor,
    InteractiveWidgets,
    Supervised(uuid::Uuid),
    Patches(uuid::Uuid),
}

fn login(listener: &Listener, operate: bool, source: Option<Invitation>) -> String {
    let origin = listener.origin();
    let resource = format!("{origin}/mcp");
    let interactive = matches!(source, Some(Invitation::InteractiveWidgets));
    let author = matches!(source, Some(Invitation::WorkflowAuthor));
    let transfers = matches!(source, Some(Invitation::ContextTransfers));
    let merge = matches!(source, Some(Invitation::ContextMerge));
    let pairing = match source {
        Some(Invitation::ContextMerge) => listener.issue_context_merge_code().unwrap(),
        Some(Invitation::ContextTransfers) => listener.issue_context_transfers_code().unwrap(),
        Some(Invitation::WorkflowAuthor) => listener.issue_workflow_author_code().unwrap(),
        Some(Invitation::InteractiveWidgets) => listener.issue_interactive_widgets_code().unwrap(),
        Some(Invitation::Supervised(id)) => listener.issue_receive_code(id).unwrap(),
        Some(Invitation::Patches(id)) => listener.issue_receive_patches_code(id).unwrap(),
        None => listener.issue_agent_code(operate).unwrap(),
    };
    let app=json!({"client_name":"<img src=x>","redirect_uris":[CALLBACK],"token_endpoint_auth_method":"none"}).to_string();
    let reg = http(listener, "/oauth/mcp/register", "", Some((JSON, &app)));
    assert_eq!(reg.status, 201);
    let client = reg.json()["client_id"].as_str().unwrap().to_owned();
    let verifier = token();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(&verifier));
    let scope = if operate {
        "orchestration:read orchestration:operate"
    } else {
        "orchestration:read"
    };
    let params = form(&[
        ("client_id", &client),
        ("redirect_uri", CALLBACK),
        ("response_type", "code"),
        ("resource", &resource),
        ("state", "one + two"),
        ("code_challenge_method", "S256"),
        ("code_challenge", &challenge),
        ("scope", scope),
    ]);
    let page = http(
        listener,
        &format!("/oauth/mcp/authorize?{params}"),
        "",
        None,
    );
    assert_eq!(page.status, 200);
    assert!(page.data.contains("even when agent history sharing is off"));
    assert!(
        page.data
            .contains("saved theme colors and sidebar row layout")
    );
    assert_eq!(
        page.data.contains("delete Home Screen widgets"),
        operate
            && (source.is_none() || interactive || author || transfers || merge)
            && listener.environment_id().is_some()
    );
    assert_eq!(
        page.data.contains("start saved workflows"),
        operate
            && (source.is_none() || interactive || author || transfers || merge)
            && listener.environment_id().is_some()
    );
    assert!(
        page.head.contains("frame-ancestors 'none'")
            && !page.data.contains("<img src=x>")
            && !page.data.contains(&pairing)
    );
    assert_eq!(
        page.data.contains(r#"value="interactive-widgets""#),
        interactive
    );
    let patches = matches!(source, Some(Invitation::Patches(_)));
    assert_eq!(page.data.contains("value=\"receive-patches\""), patches);
    assert_eq!(page.data.contains("Supervised access"), operate && !patches);
    assert_eq!(page.data.contains(r#"value="workflow-author""#), author);
    assert_eq!(
        page.data.contains(r#"value="context-transfers""#),
        transfers
    );
    assert_eq!(page.data.contains(r#"value="context-merge""#), merge);
    let choice = if merge {
        assert!(!page.data.contains(r#"value="operate""#));
        "context-merge"
    } else if transfers {
        assert!(!page.data.contains(r#"value="operate""#));
        "context-transfers"
    } else if author {
        assert!(!page.data.contains(r#"value="operate""#));
        "workflow-author"
    } else if interactive {
        assert!(page.data.contains("threads it starts with this grant"));
        assert!(page.data.contains("only when you tap"));
        assert!(!page.data.contains(r#"value="operate""#));
        "interactive-widgets"
    } else if let Some(Invitation::Supervised(source) | Invitation::Patches(source)) = source {
        assert!(page.data.contains(&format!("orbit-{source}")));
        assert!(page.data.contains("idle conversation copies"));
        assert!(page.data.contains("unsent draft"));
        assert_eq!(page.data.contains("value=\"receive\""), !patches);
        assert!(!page.data.contains("value=\"operate\""));
        if patches {
            assert!(page.data.contains("unified diff"));
            "receive-patches"
        } else {
            "receive"
        }
    } else {
        assert!(!page.data.contains("value=\"receive\""));
        if operate { "operate" } else { "read" }
    };
    let id = page
        .data
        .split_once("name=\"request\" value=\"")
        .unwrap()
        .1
        .split_once('"')
        .unwrap()
        .0;
    let approve = form(&[
        ("invitation", &pairing),
        ("request", id),
        ("choice", choice),
    ]);
    let rejected = http(
        listener,
        "/oauth/mcp/approve",
        "Origin: https://outside.invalid\r\n",
        Some((FORM, &approve)),
    );
    assert_eq!(rejected.status, 403);
    let origin_header = format!("Origin: {origin}\r\n");
    let result = http(
        listener,
        "/oauth/mcp/approve",
        &origin_header,
        Some((FORM, &approve)),
    );
    assert_eq!(result.status, 303);
    let redirect = Url::parse(result.header("Location: ")).unwrap();
    let callback: std::collections::HashMap<_, _> = redirect.query_pairs().into_owned().collect();
    assert_eq!(callback["state"], "one + two");
    assert!(!redirect.as_str().contains(&pairing));
    assert_eq!(
        http(
            listener,
            "/oauth/mcp/approve",
            &origin_header,
            Some((FORM, &approve))
        )
        .status,
        400
    );
    let body = form(&[
        ("client_id", &client),
        ("code", &callback["code"]),
        ("redirect_uri", CALLBACK),
        ("resource", &resource),
        ("grant_type", "authorization_code"),
        ("code_verifier", &verifier),
    ]);
    let result = http(listener, "/oauth/mcp/token", "", Some((FORM, &body)));
    assert_eq!(result.status, 200);
    assert_eq!(result.json()["scope"], scope);
    assert_eq!(
        http(listener, "/oauth/mcp/token", "", Some((FORM, &body))).status,
        400
    );
    format!(
        "Authorization: Bearer {}\r\n",
        result.json()["access_token"].as_str().unwrap()
    )
}

fn managed(f: &Fixture, operate: bool) -> Listener {
    Listener::start_on(
        f.engine.clone(),
        Options {
            project_id: f.shown.id(),
            access: Access {
                operate,
                ..Default::default()
            },
            token_digest: token_digest(&token()).unwrap(),
        },
        t3_host::Endpoint::Local.prepare().unwrap(),
    )
    .unwrap()
}

fn handoff(listener: &Listener, f: &Fixture, source: uuid::Uuid) -> Value {
    json!({
        "environmentId":listener.environment_id().unwrap(), "projectId":f.shown.id(), "title":"From the lab",
        "source":{"environmentId":format!("orbit-{source}"),"threadId":uuid::Uuid::new_v4(),"handoffId":uuid::Uuid::new_v4()},
        "messages":[
            {"role":"user","text":"Ready?","createdAt":"2026-01-03T01:00:00Z"},
            {"role":"assistant","text":"Yes.","createdAt":"2026-01-03T01:01:00Z"}
        ]
    })
}

#[test]
fn receiving_requires_a_managed_operator_and_review_of_a_different_orbit_environment() {
    let f = Fixture::new();
    let source = uuid::Uuid::new_v4();
    assert!(f.listen(true).issue_receive_code(source).is_err());
    assert!(managed(&f, false).issue_receive_code(source).is_err());
    let listener = managed(&f, true);
    let id = listener.environment_id().unwrap();
    let own = id.strip_prefix("orbit-").unwrap().parse().unwrap();
    assert!(listener.issue_receive_code(own).is_err());
    assert!(listener.issue_receive_code(uuid::Uuid::nil()).is_err());
    let credential = login(&listener, true, Some(Invitation::Supervised(source)));
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
    let list = |header| http(&listener, "/mcp", header, Some((JSON, body)));
    let offered = list(&credential);
    assert_eq!(offered.status, 200);
    assert!(offered.data.contains("t3_thread_import"));
    assert!(offered.data.contains("continuationPrompt"));
    assert!(offered.data.contains("t3_thread_launch"));
    let ordinary = login(&listener, true, None);
    assert!(!list(&ordinary).data.contains("t3_thread_import"));
    let input = handoff(&listener, &f, source);
    let send = |auth: &str, args: &Value| {
        let body=json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"t3_thread_import","arguments":args}}).to_string();
        http(&listener, "/mcp", auth, Some((JSON, &body)))
    };
    assert_eq!(send(&ordinary, &input).json()["result"]["isError"], true);
    let mut other = input.clone();
    other["source"]["environmentId"] = json!(format!("orbit-{}", uuid::Uuid::new_v4()));
    assert_eq!(send(&credential, &other).json()["result"]["isError"], true);
    let result = send(&credential, &input).json();
    let copy = &result["result"]["structuredContent"];
    assert_eq!(copy["created"], true, "{result}");
    assert_eq!(copy.get("runId"), Some(&Value::Null));
    let retry = send(&credential, &input).json();
    let receipt = &retry["result"]["structuredContent"];
    assert_eq!(receipt["threadId"], copy["threadId"]);
    assert_eq!(receipt["created"], false);
    let mut draft = input.clone();
    draft["continuationPrompt"] = json!("Review the lab notes.");
    assert_eq!(send(&credential, &draft).json()["result"]["isError"], true);
    draft["source"]["handoffId"] = json!(uuid::Uuid::new_v4());
    assert_eq!(send(&ordinary, &draft).json()["result"]["isError"], true);
    let result = send(&credential, &draft).json();
    let imported = &result["result"]["structuredContent"];
    assert_eq!(imported["created"], true);
    assert_eq!(imported.get("runId"), Some(&Value::Null));
    let thread = f
        .engine
        .thread(imported["threadId"].as_str().unwrap())
        .unwrap();
    assert_eq!(thread.record().draft, "Review the lab notes.");
    listener.revoke_agents().unwrap();
    assert_eq!(send(&credential, &input).status, 401);
    assert_eq!(list(&credential).status, 401);
}

#[test]
fn receiving_patches_allows_imports_without_supervised_turns() {
    let f = Fixture::new();
    let source = uuid::Uuid::new_v4();
    assert!(
        managed(&f, false)
            .issue_receive_patches_code(source)
            .is_err()
    );
    let listener = managed(&f, true);
    let auth = login(&listener, true, Some(Invitation::Patches(source)));
    let list = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
    let tools = http(&listener, "/mcp", &auth, Some((JSON, list))).json();
    let offered = |name: &str| {
        tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == name)
    };
    assert!(offered("t3_thread_read"));
    assert!(offered("t3_thread_import"));
    assert!(!offered("t3_thread_launch"));
    assert!(!offered("t3_thread_send"));
    let launch = json!({"projectId": f.shown.id(), "title": "Unauthorized launch"});
    let denied = tool_call(&listener, &auth, "t3_thread_launch", &launch).json();
    assert_eq!(denied["result"]["isError"], true);
    let mut draft = handoff(&listener, &f, source);
    let diff =
        "diff --git a/notes b/notes\n--- a/notes\n+++ b/notes\n@@ -1 +1 @@\n-hello\n+hello there\n";
    draft["gitPatch"] = json!({"base":"123456abcdef","diff":diff});
    let send = || tool_call(&listener, &auth, "t3_thread_import", &draft);
    let answer = send().json();
    let result = &answer["result"]["structuredContent"];
    assert_eq!(result["created"], true, "{answer}");
    assert_eq!(result.get("runId"), Some(&Value::Null));
    let id = result["threadId"].as_str().unwrap();
    let thread = f.engine.thread(id).unwrap();
    assert!(thread.record().draft.ends_with(diff));
    assert!(!f.shown.root.join("notes").exists());
    assert_eq!(
        send().json()["result"]["structuredContent"]["created"],
        false
    );
    listener.revoke_agents().unwrap();
    assert_eq!(send().status, 401);
    assert_eq!(
        http(&listener, "/mcp", &auth, Some((JSON, list))).status,
        401
    );
}

pub(super) fn managed_workflows(f: &Fixture) -> impl Fn(Action) -> Box<Snapshot> + '_ {
    use globe_core::policy::Policy;
    use globe_engine::engine::cli::{Command as LocalCommand, Reply};
    let file = f._dir.path().join("policy.json");
    fs::write(&file, json!({"schemaVersion":1,"organization":"Test","limits":{"maxRuntimeMode":"approval-required"}}).to_string()).unwrap();
    f.engine
        .enable_workflows_with_policy(&Policy::check_file(&file).unwrap());
    move |action| {
        let (client, server) = std::os::unix::net::UnixStream::pair().unwrap();
        thread::scope(|scope| {
            scope.spawn(|| f.engine.serve(server, "test").unwrap());
            let Reply::Workflows(snapshot) = LocalCommand::Workflows(Box::new(action))
                .request(client, "test".into())
                .unwrap()
            else {
                panic!("workflow reply")
            };
            snapshot
        })
    }
}

#[test]
fn outside_workflow_drafts_need_consent_and_belong_to_one_grant() {
    let f = Fixture::new();
    let _local = managed_workflows(&f);
    let listener = managed(&f, true);
    let ordinary = login(&listener, true, None);
    let alice = login(&listener, true, Some(Invitation::WorkflowAuthor));
    let bob = login(&listener, true, Some(Invitation::WorkflowAuthor));
    let tool = "t3_workflow";
    for (auth, author) in [(&ordinary, false), (&alice, true)] {
        let list = http(
            &listener,
            "/mcp",
            auth,
            Some((JSON, r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#)),
        )
        .json();
        let fields = &list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == tool)
            .unwrap()["inputSchema"]["properties"];
        for action in ["define", "get", "delete", "startDraft"] {
            assert_eq!(
                fields["action"]["enum"]
                    .as_array()
                    .unwrap()
                    .contains(&json!(action)),
                author
            );
        }
        for key in ["version", "source", "clientRequestId"] {
            assert_eq!(fields.get(key).is_some(), author);
        }
    }
    let call =
        |auth: &str, args: &Value| tool_call(&listener, auth, tool, args).json()["result"].clone();
    let define = json!({"action":"define","clientRequestId":"write-1","source":
        json!({"name":"tiny","version":1,"steps":[{"kind":"step","name":"done","value":"ready"}]}).to_string()});
    let get = json!({"action":"get","workflow":"tiny","version":1});
    let start =
        json!({"action":"startDraft","workflow":"tiny","version":1,"clientRequestId":"run-1"});
    let delete = json!({"action":"delete","workflow":"tiny","version":1});
    assert_eq!(call(&ordinary, &define)["isError"], true);
    let created = call(&alice, &define);
    assert_eq!(
        created["structuredContent"]["definition"]["name"], "tiny",
        "{created}"
    );
    assert_eq!(call(&alice, &define), created);
    for other in [&ordinary, &bob] {
        for action in [&get, &start, &delete] {
            assert_eq!(call(other, action)["isError"], true);
        }
    }
    assert_eq!(
        call(&alice, &get)["structuredContent"]["definition"]["version"],
        1
    );
    let run = call(&alice, &start);
    assert_eq!(run["structuredContent"]["run"]["result"], "ready", "{run}");
    assert_eq!(call(&alice, &start), run);
    let normal = json!({"action":"start","workflow":"tiny","idempotencyKey":"normal-1"});
    assert_eq!(call(&alice, &normal)["isError"], true);
    assert_eq!(call(&alice, &delete)["structuredContent"]["deleted"], true);
    assert_eq!(call(&alice, &get)["isError"], true);
    assert_eq!(call(&alice, &start), run);
    let mut fresh = start;
    fresh["clientRequestId"] = json!("run-2");
    assert_eq!(call(&alice, &fresh)["isError"], true);
}

#[test]
fn outside_workflow_start_is_a_managed_project_run_and_retries_follow_it() {
    let f = Fixture::new();
    let local = managed_workflows(&f);
    local(Action::Define {
        source: r#"T3.workflow("checks", {version:1, payload:Schema.Struct({note:Schema.String})},
          Effect.fn(function*(input) {
            const ack = yield* T3.wait("ack", {returns:Schema.Boolean});
            if (Option.isSome(ack)) return input.note;
            return yield* T3.stop("no confirmation");
          }));"#
            .into(),
    });
    let listener = managed(&f, true);
    let reader = login(&listener, false, None);
    let operator = login(&listener, true, None);
    let tool = "t3_workflow";
    let start = json!({"action":"start","workflow":"checks","idempotencyKey":"private-key",
                       "input":{"note":"private data"}});
    for (auth, write) in [(&reader, false), (&operator, true)] {
        let list = http(
            &listener,
            "/mcp",
            auth,
            Some((JSON, r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#)),
        )
        .json();
        let fields = &list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["name"] == tool)
            .unwrap()["inputSchema"]["properties"];
        assert_eq!(
            fields["action"]["enum"]
                .as_array()
                .unwrap()
                .contains(&json!("start")),
            write
        );
        for key in ["workflow", "input", "idempotencyKey"] {
            assert_eq!(fields.get(key).is_some(), write);
        }
    }
    let call = |auth: &str, args: &Value| {
        let reply = tool_call(&listener, auth, tool, args);
        assert!(!reply.data.contains("private"));
        reply.json()["result"].clone()
    };
    assert_eq!(call(&reader, &start)["isError"], true);
    let mut mismatch = start.clone();
    mismatch["input"]["note"] = json!(false);
    assert_eq!(call(&operator, &mismatch)["isError"], true);
    let started = call(&operator, &start)["structuredContent"].clone();
    let id = started["run"]["runId"].as_str().unwrap();
    assert_eq!(started["run"]["status"], "waiting");
    assert_eq!(started["steps"][0]["name"], "ack");
    assert_eq!(call(&operator, &start)["structuredContent"], started);
    mismatch["input"]["note"] = json!("changed");
    assert_eq!(call(&operator, &mismatch)["isError"], true);
    let read = json!({"action":"read","runId":id});
    assert_eq!(call(&reader, &read)["structuredContent"], started);
    let signal = json!({"action":"signal","runId":id,"wait":"ack","value":true});
    assert_eq!(
        call(&operator, &signal)["structuredContent"]["delivery"],
        "delivered"
    );
    let done = call(&operator, &start)["structuredContent"].clone();
    assert_eq!(done["run"]["runId"], id);
    assert_eq!(done["run"]["status"], "completed");
    assert_eq!(done["run"]["result"], Value::Null);
    let history = local(Action::List);
    assert_eq!(history.runs.len(), 1);
    assert_eq!(history.runs[0].project, Some(f.shown.id()));
    assert_eq!(history.runs[0].result, Some(json!("private data")));
    listener.revoke_agents().unwrap();
    assert_eq!(tool_call(&listener, &operator, tool, &start).status, 401);
}

#[test]
fn outside_workflow_start_refuses_other_grants_and_delayed_effects() {
    let f = Fixture::new();
    let local = managed_workflows(&f);
    local(Action::Define {
        source: r#"{"name":"safe","version":1,"steps":[{"kind":"wait","name":"ready"}]}"#.into(),
    });
    let listener = managed(&f, true);
    let operator = login(&listener, true, None);
    let receiver = login(
        &listener,
        true,
        Some(Invitation::Supervised(uuid::Uuid::new_v4())),
    );
    let unmanaged = f.listen(true);
    let other = login(&unmanaged, true, None);
    let start = json!({"action":"start","workflow":"safe","idempotencyKey":"once"});
    let refused = |host: &Listener, auth: &str, args: &Value| {
        let result = tool_call(host, auth, "t3_workflow", args).json();
        assert_eq!(result["result"]["isError"], true, "{args}");
    };
    refused(&listener, &receiver, &start);
    refused(&unmanaged, &other, &start);
    for extra in [
        json!({"projectId":f.hidden.id()}),
        json!({"environmentId":"elsewhere"}),
        json!({"source":"inline"}),
        json!({"version":1}),
        json!({"runId":uuid::Uuid::new_v4().to_string()}),
        json!({"idempotencyKey":" trigger:hook:spoof"}),
        json!({"idempotencyKey":"invoke:child"}),
        json!({"idempotencyKey":"  "}),
        json!({"input":"x".repeat(65536)}),
    ] {
        let mut invalid = start.clone();
        invalid
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        refused(&listener, &operator, &invalid);
    }
    refused(
        &listener,
        &operator,
        &json!({"action":"start","workflow":"safe"}),
    );
    for step in [
        json!({"kind":"agent","name":"run","provider":"claude","brief":"Inspect"}),
        json!({"kind":"ask","name":"confirm","title":"Continue?","choices":["Yes","No"]}),
        json!({"kind":"store","name":"read","key":"owner"}),
        json!({"kind":"invoke","name":"child","workflow":"safe","version":1}),
        json!({"kind":"wait","name":"listen","channel":"events"}),
    ] {
        let name = step["name"].as_str().unwrap();
        local(Action::Define {
            source: json!({"name":name,"version":1,"steps":[
                {"kind":"wait","name":"ready"}, {"kind":"sleep","name":"pause","seconds":30},step
            ]})
            .to_string(),
        });
        refused(
            &listener,
            &operator,
            &json!({"action":"start","workflow":name,"idempotencyKey":"once"}),
        );
    }
    local(Action::CreateHook {
        workflow: "safe".into(),
        version: None,
        project: f.shown.id(),
        name: "push".into(),
    });
    refused(&listener, &operator, &start);
    assert!(local(Action::List).runs.is_empty());
}

#[test]
fn outside_workflow_controls_are_scoped_to_a_managed_host_and_exact_wait() {
    let f = Fixture::new();
    let local = managed_workflows(&f);
    local(Action::Define {
        source: r#"const {workflow, wait, stop, WebhookRequest} = T3;
        workflow("checks", {version:1, payload:WebhookRequest},
          Effect.fn(function*(event) {
            const build = yield* wait("ci", {returns: Schema.NullOr(Schema.Boolean)});
            if (Option.isNone(build)) return yield* stop("no delivery");
            const ack = yield* wait("ack", {returns: Schema.String});
            if (Option.isSome(ack)) return {received: build.value, message: ack.value};
            return yield* stop("no confirmation");
          }));"#
            .into(),
    });
    let seed = |space: &Space| {
        let hook = local(Action::CreateHook {
            workflow: "checks".into(),
            version: None,
            project: space.id(),
            name: "push".into(),
        })
        .hooks
        .remove(0);
        let path = local(Action::Hooks {
            id: Some(hook.id.clone()),
        })
        .hooks
        .remove(0)
        .path
        .unwrap();
        f.engine
            .deliver_webhook(
                &space.id(),
                &hook.id,
                path.expose().rsplit('/').next().unwrap(),
                WebhookRequest {
                    method: "POST".into(),
                    query: String::new(),
                    body: "private body".into(),
                    headers: Default::default(),
                },
            )
            .unwrap()
    };
    let run = seed(&f.shown);
    let other = seed(&f.hidden);
    let listener = f.listen(true);
    let read = login(&listener, false, None);
    let operator = login(&listener, true, None);
    let tool = "t3_workflow";
    for (auth, write) in [(&read, false), (&operator, true)] {
        let list = http(
            &listener,
            "/mcp",
            auth,
            Some((JSON, r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#)),
        )
        .json();
        let entry = list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["name"] == tool)
            .unwrap();
        assert_eq!(entry["annotations"]["readOnlyHint"], !write);
        assert_eq!(entry["annotations"]["destructiveHint"], write);
        assert_eq!(
            entry["inputSchema"]["properties"].get("signalId").is_some(),
            write
        );
    }
    let call = |auth: &str, args: Value| {
        let body = json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":tool,"arguments":args}}).to_string();
        let reply = http(&listener, "/mcp", auth, Some((JSON, &body)));
        assert!(!reply.data.contains("private"));
        assert!(!reply.data.contains(&other));
        reply
    };
    let signal = json!({"action":"signal","runId":run,"wait":"ci","value":null,"signalId":"ci-1"});
    let cancel = json!({"action":"cancel","runId":run,"reason":"private reason"});
    for args in [signal.clone(), cancel.clone()] {
        assert_eq!(call(&read, args).json()["result"]["isError"], true);
    }
    for args in [
        json!({"action":"cancel","runId":other}),
        json!({"action":"signal","runId":other,"wait":"ci","value":true}),
        json!({"action":"signal","runId":run,"wait":"ci"}),
        json!({"action":"signal","runId":run,"wait":"ci","value":"wrong type","signalId":"ci-1"}),
        json!({"action":"signal","runId":run,"wait":" ci ","value":true}),
        json!({"action":"signal","runId":run,"wait":"ci","value":true,"signalId":null}),
        json!({"action":"signal","workflow":"checks","channel":"ci","value":true}),
        json!({"action":"signal","runId":run,"wait":"ci","channel":"ci","value":true}),
        json!({"action":"start","workflow":"checks","idempotencyKey":"start"}),
    ] {
        assert_eq!(call(&operator, args).json()["result"]["isError"], true);
    }
    let invoke = |args| call(&operator, args).json()["result"]["structuredContent"].clone();
    assert_eq!(invoke(signal.clone()), json!({"delivery":"delivered"}));
    assert_eq!(
        invoke(signal),
        json!({"delivery":"delivered","alreadyDelivered":true})
    );
    let next = invoke(json!({"action":"read","runId":run}));
    assert_eq!(next["run"]["runId"], run);
    assert_eq!(next["steps"][1]["name"], "ack");
    let cancelled = invoke(cancel.clone());
    assert_eq!(cancelled["run"]["runId"], run);
    assert_eq!(cancelled["run"]["status"], "cancelled");
    assert_eq!(invoke(cancel.clone()), cancelled);
    let history = local(Action::List);
    assert_eq!(history.runs.len(), 2);
    assert_eq!(
        history
            .runs
            .iter()
            .find(|r| r.run_id == other)
            .unwrap()
            .revision,
        1
    );
    listener.revoke_agents().unwrap();
    assert_eq!(call(&operator, cancel).status, 401);
}

fn tool_call(listener: &Listener, auth: &str, name: &str, args: &Value) -> Response {
    let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}}).to_string();
    http(listener, "/mcp", auth, Some((JSON, &body)))
}

#[test]
fn outside_context_forks_keep_one_owner_and_retry_without_starting_a_turn() {
    outside_context(Invitation::ContextTransfers);
}

#[test]
fn outside_merge_back_stages_text_only_once_for_the_next_explicit_message() {
    outside_context(Invitation::ContextMerge);
}

fn outside_context(permission: Invitation) {
    let merge = matches!(permission, Invitation::ContextMerge);
    let f = Fixture::new();
    let listener = managed(&f, true);
    let sign_in = || login(&listener, true, Some(permission));
    let owner = sign_in();
    let other = sign_in();
    let ordinary = login(&listener, true, None);
    let tool = "t3_thread_transfer";
    for (auth, visible) in [(&owner, true), (&ordinary, false)] {
        let info = tool_call(&listener, auth, "t3_environment_read", &json!({})).json();
        let access = &info["result"]["structuredContent"]["contextTransfers"];
        let merge_scope = &info["result"]["structuredContent"]["contextMerge"];
        if visible && merge {
            assert_eq!(merge_scope, &json!({"projectId":f.shown.id()}));
        } else {
            assert!(merge_scope.is_null());
        }
        if visible {
            assert_eq!(access, &json!({"projectId":f.shown.id()}));
        } else {
            assert!(access.is_null());
        }
        let list = http(
            &listener,
            "/mcp",
            auth,
            Some((JSON, r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#)),
        )
        .json();
        assert_eq!(
            list["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["name"] == tool),
            visible
        );
    }
    let invoke = |name, args: &Value| {
        let result = tool_call(&listener, &owner, name, args).json()["result"].clone();
        assert_ne!(result["isError"], true, "{result}");
        result["structuredContent"].clone()
    };
    let request = json!({"projectId":f.shown.id(),"title":"Check","message":"Review these notes",
        "workspaceStrategy":{"type":"root"},"clientRequestId":"launch"});
    let launch = invoke("t3_thread_launch", &request);
    let source = &launch["threadId"];
    let wait = |thread: &Value| {
        let done = invoke(
            "t3_thread_wait",
            &json!({"threadId":thread,"timeoutMs":10000}),
        );
        assert_eq!(done["status"], "completed", "{done}");
        done["runId"].clone()
    };
    wait(source);
    let fork = json!({"action":"fork","threadId":source,"title":"Check copy","sourcePoint":{"type":"latest_stable"},"clientRequestId":"fork-1"});
    let status = json!({"action":"status","threadId":source});
    let denied = |auth: &str, args: &Value| {
        let result = tool_call(&listener, auth, tool, args).json();
        assert_eq!(result["result"]["isError"], true, "{result}");
    };
    for auth in [&ordinary, &other] {
        denied(auth, &fork);
        denied(auth, &status);
    }
    let receipt = invoke(tool, &fork);
    let target = &receipt["targetThreadId"];
    assert_ne!(target, source);
    let desktop = f.engine.thread(source.as_str().unwrap()).unwrap();
    let share = |enabled| {
        desktop
            .desk(globe_engine::thread::Action::SetHistory { index: 0, enabled })
            .unwrap();
    };
    share(false);
    assert_eq!(invoke("t3_thread_launch", &request), launch);
    denied(&owner, &fork);
    denied(&owner, &status);
    denied(&owner, &json!({"action":"status","threadId":target}));
    share(true);
    assert_eq!(invoke(tool, &fork), receipt);
    let mut changed = fork.clone();
    changed["title"] = json!("Changed");
    denied(&owner, &changed);
    let items = invoke(tool, &status);
    let transfers = items["transfers"].as_array().unwrap();
    assert_eq!(transfers.len(), 1);
    assert_eq!(transfers[0]["sourceThreadId"], *source);
    assert_eq!(transfers[0]["targetThreadId"], *target);
    assert_eq!(transfers[0]["status"], "resolved_portable");
    let child = json!({"action":"status","threadId":target});
    denied(&other, &child);
    assert_eq!(invoke(tool, &child)["transfers"], items["transfers"]);
    assert_eq!(f.engine.working(), 0);
    invoke(
        "t3_thread_send",
        &json!({"threadId":target,"message":"Continue"}),
    );
    let run = wait(target);
    assert_eq!(invoke(tool, &fork), receipt);
    let back = json!({"action":"merge_back","threadId":target,"targetThreadId":source,
        "sourcePoint":{"type":"run","runId":run},"clientRequestId":"back-1"});
    denied(&other, &back);
    if !merge {
        denied(&owner, &back);
        return;
    }
    let queued = invoke(tool, &back);
    assert_eq!(queued["targetThreadId"], *source);
    assert!(queued["sequence"].as_u64().is_some_and(|v| v > 0));
    assert_eq!(invoke(tool, &back), queued);
    let check = |state| {
        let items = invoke(tool, &status);
        assert_eq!(items, invoke(tool, &child));
        let rows = items["transfers"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        let staged = rows
            .iter()
            .find(|t| t["sourceThreadId"] == *target)
            .unwrap();
        assert_eq!(staged["targetThreadId"], *source);
        assert_eq!(staged["sourcePoint"], back["sourcePoint"]);
        assert_eq!(staged["status"], state);
    };
    check("pending");
    assert_eq!(f.engine.working(), 0);
    invoke(
        "t3_thread_send",
        &json!({"threadId":source,"message":"Read the follow-up"}),
    );
    wait(source);
    check("consumed");
    assert_eq!(invoke(tool, &back), queued);
}

#[test]
fn outside_interactive_widgets_need_a_managed_invitation_and_separate_consent() {
    let f = Fixture::new();
    assert!(f.listen(true).issue_interactive_widgets_code().is_err());
    assert!(managed(&f, false).issue_interactive_widgets_code().is_err());
    let listener = managed(&f, true);
    let operator = login(&listener, true, None);
    let interactive = login(&listener, true, Some(Invitation::InteractiveWidgets));
    for (auth, allowed) in [(&operator, false), (&interactive, true)] {
        let catalog = http(
            &listener,
            "/mcp",
            auth,
            Some((JSON, r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#)),
        )
        .json();
        let tools = catalog["result"]["tools"].as_array().unwrap();
        let set = tools.iter().find(|t| t["name"] == "t3_widget_set").unwrap();
        let alternatives = set["inputSchema"]["properties"]["elements"]["items"]["anyOf"]
            .as_array()
            .unwrap();
        for kind in ["row", "button"] {
            assert_eq!(
                alternatives
                    .iter()
                    .any(|e| e["properties"]["type"]["const"] == kind),
                allowed
            );
        }
        assert_eq!(set.to_string().contains("runTask"), allowed);
        assert!(!tools.iter().any(|t| t["name"] == "run_scheduled_task_now"));
    }
}

#[test]
fn outside_interactive_widget_edits_belong_to_the_launching_grant_and_exact_thread() {
    let f = Fixture::new();
    let other = f.seed(&f.shown, "Desktop");
    let listener = managed(&f, true);
    let sign_in = || login(&listener, true, Some(Invitation::InteractiveWidgets));
    let owner = sign_in();
    let stranger = sign_in();
    let ordinary = login(&listener, true, None);
    let invoke = |name: &str, args: &Value| {
        let response = tool_call(&listener, &owner, name, args).json();
        assert_ne!(response["result"]["isError"], true, "{response}");
        response["result"]["structuredContent"].clone()
    };
    let reject = |auth: &str, name: &str, args: &Value| {
        let response = tool_call(&listener, auth, name, args).json();
        assert_eq!(response["result"]["isError"], true, "{response}");
        assert!(!response.to_string().contains("private_token"));
    };
    let launch = invoke(
        "t3_thread_launch",
        &json!({"projectId":f.shown.id(),
        "title":"Release","message":"Review the release","clientRequestId":"launch"}),
    );
    let id = &launch["threadId"];
    let wait = |id: &Value| {
        let done = invoke("t3_thread_wait", &json!({"threadId":id,"timeoutMs":10000}));
        assert_eq!(done["status"], "completed", "{done}");
    };
    wait(id);
    let set = "t3_widget_set";
    let delete = "t3_widget_delete";
    let create = json!({"threadId":id,"title":"Release","clientRequestId":"create","elements":[
        {"type":"button","label":"Review","action":{"type":"prompt","text":"Check release notes"}},
        {"type":"row","items":[{"type":"text","text":"Read"},
            {"type":"button","label":"Docs","action":{"type":"url","url":"https://example.org/docs"}}]},
        {"type":"counter","label":"Reviews","value":1}
    ]});
    reject(&ordinary, set, &create);
    reject(&stranger, set, &create);
    let mut invalid = create.clone();
    invalid["threadId"] = json!(other);
    reject(&owner, set, &invalid);
    let first = invoke(set, &create);
    let widget = &first["widget"];
    assert_eq!(widget["elements"], create["elements"]);
    assert_eq!(widget["threadId"], *id);
    let list = || invoke("t3_widget_list", &json!({}))["widgets"].clone();
    assert_eq!(list(), json!([widget]));
    for (index, action) in [
        json!({"type":"prompt","text":"Check","threadId":other}),
        json!({"type":"url","url":"https://example.org/?token=private_token"}),
        json!({"type":"prompt","text":"Authorization: Bearer private_token"}),
        json!({"type":"runTask","scheduledTaskId":"not-a-uuid"}),
    ]
    .into_iter()
    .enumerate()
    {
        let mut bad = create.clone();
        bad["elements"][1]["items"][1]["action"] = action;
        bad["clientRequestId"] = json!(format!("invalid-{index}"));
        reject(&owner, set, &bad);
    }
    let mut conflict = create.clone();
    conflict["elements"][0]["action"]["text"] = json!("A different prompt");
    reject(&owner, set, &conflict);
    let taps = json!({"id":widget["id"],"items":[],"counters":[{"element":2,"label":"Reviews","value":3}]});
    let edited = f.engine.edit_home_widget(&f.shown.id(), taps).unwrap();
    assert_eq!(edited["applied"], 1);
    let mut replace = json!({"clientRequestId":"stale","threadId":id,"id":widget["id"],
        "expectedUpdatedAt":widget["updatedAt"],"title":"Links","elements":[create["elements"][1]]});
    reject(&owner, set, &replace);
    assert_eq!(list()[0]["elements"][2]["value"], 3);
    replace["expectedUpdatedAt"] = edited["updatedAt"].clone();
    replace["clientRequestId"] = json!("replace");
    reject(&stranger, set, &replace);
    let mut downgrade = replace.clone();
    downgrade["elements"] = json!([{"type":"text","text":"No buttons"}]);
    reject(&ordinary, set, &downgrade);
    let changed = invoke(set, &replace);
    let updated = &changed["widget"];
    assert_eq!(updated["id"], widget["id"]);
    assert_eq!(updated["elements"], replace["elements"]);
    let mut remove = json!({"threadId":id,"clientRequestId":"delete","id":widget["id"],
        "expectedUpdatedAt":updated["updatedAt"]});
    reject(&stranger, delete, &remove);
    reject(&ordinary, delete, &remove);

    let idle = invoke(
        "t3_thread_launch",
        &json!({"projectId":f.shown.id(),"title":"Later"}),
    );
    let mut second = create.clone();
    second["clientRequestId"] = json!("second");
    second["threadId"] = idle["threadId"].clone();
    reject(&owner, set, &second);
    invoke(
        "t3_thread_send",
        &json!({"threadId":idle["threadId"],"message":"Start now"}),
    );
    wait(&idle["threadId"]);
    remove["threadId"] = idle["threadId"].clone();
    reject(&owner, delete, &remove);
    remove["threadId"] = id.clone();
    remove["clientRequestId"] = json!("remove");
    assert_eq!(invoke(delete, &remove), json!({"id":widget["id"]}));
    assert_eq!(invoke(delete, &remove), json!({"id":widget["id"]}));
    assert_eq!(invoke(set, &create), first);
    assert_eq!(invoke(set, &replace), changed);
    assert_eq!(list(), json!([]));
    let saved = invoke(set, &second);
    assert_eq!(saved["widget"]["threadId"], idle["threadId"]);
    assert_eq!(
        fs::read_to_string(f.shown.root.join("deliveries")).unwrap(),
        "1\n1\n"
    );
    f.engine
        .thread(id.as_str().unwrap())
        .unwrap()
        .desk_with(|thread| {
            thread.record_mut().interaction = globe_core::runtime::InteractionMode::Plan;
        });
    reject(&owner, set, &create);
    listener.revoke_agents().unwrap();
    assert_eq!(tool_call(&listener, &owner, set, &second).status, 401);
}

#[test]
fn outside_interactive_widget_task_buttons_only_reference_saved_tasks_and_never_run_them() {
    use globe_engine::engine::cli::schedules::{Destination, Schedule, Spec, State, Task};

    let f = Fixture::new();
    let listener = managed(&f, true);
    let auth = login(&listener, true, Some(Invitation::InteractiveWidgets));
    let call =
        |name: &str, args: &Value| tool_call(&listener, &auth, name, args).json()["result"].clone();
    let launched = call(
        "t3_thread_launch",
        &json!({"projectId":f.shown.id(),
        "title":"Checks","message":"Review tests"}),
    );
    let thread = launched["structuredContent"]["threadId"].as_str().unwrap();
    assert!(
        !f.engine
            .thread(thread)
            .unwrap()
            .read(|t| t.shares_history())
    );
    let done = call(
        "t3_thread_wait",
        &json!({"threadId":thread,"timeoutMs":10000}),
    );
    assert_eq!(done["structuredContent"]["status"], "completed", "{done}");
    let task = |project: String, destination| Task {
        id: uuid::Uuid::new_v4().to_string(),
        created_ms: Some(1_700_000_000_123),
        revision: 1,
        spec: Spec {
            title: "Tests".into(),
            prompt: "Private task instructions".into(),
            project,
            model: Default::default(),
            destination,
            schedule: Schedule::Interval { minutes: 45 },
        },
        history: Vec::new(),
        state: State::Paused,
    };
    let root = Destination::New {
        worktree: false,
        plan: false,
    };
    let allowed = task(f.shown.id(), root.clone());
    let own = task(
        f.shown.id(),
        Destination::Thread {
            thread: thread.to_owned(),
        },
    );
    let mut hidden = task(f.hidden.id(), root);
    hidden.state = State::Active {
        next_ms: 1_700_000_000_123,
    };
    let other = task(
        f.shown.id(),
        Destination::Thread {
            thread: f.seed(&f.shown, "Other"),
        },
    );
    let worktree = task(
        f.shown.id(),
        Destination::New {
            worktree: true,
            plan: false,
        },
    );
    let file = f._dir.path().join("profile/scheduled-tasks.json");
    let saved = serde_json::to_vec(&[&allowed, &own, &hidden, &other, &worktree]).unwrap();
    globe_engine::saved_file::prepare(file.parent().unwrap(), |out| out.write_all(&saved))
        .unwrap()
        .persist_noclobber(&file)
        .unwrap();
    let button = |task: &str| {
        json!({"type":"button","label":"Test",
        "action":{"type":"runTask","scheduledTaskId":task}})
    };
    let create = |task: &str| {
        json!({"threadId":thread,"clientRequestId":task,"title":"Tests",
        "elements":[button(&own.id),{"type":"row","items":[button(task)]}]})
    };
    for id in [
        &hidden.id,
        &other.id,
        &worktree.id,
        &uuid::Uuid::new_v4().to_string(),
    ] {
        let response = call("t3_widget_set", &create(id));
        assert_eq!(response["isError"], true, "{response}");
    }
    let args = create(&allowed.id);
    let result = call("t3_widget_set", &args);
    assert_eq!(
        result["structuredContent"]["widget"]["elements"], args["elements"],
        "{result}"
    );
    assert!(!result.to_string().contains("Private task instructions"));
    assert_eq!(call("t3_widget_set", &args), result);
    assert_eq!(
        call("run_scheduled_task_now", &json!({"id":allowed.id}))["isError"],
        true
    );
    assert_eq!(fs::read(&file).unwrap(), saved);
    assert_eq!(
        fs::read_to_string(f.shown.root.join("deliveries")).unwrap(),
        "1\n"
    );
    assert!(!f.engine.poll_schedules());
}

#[test]
fn outside_widget_changes_preserve_owner_phone_edits_and_grant_receipts() {
    let f = Fixture::new();
    let writer = f.seed(&f.shown, "Build");
    let listener = managed(&f, true);
    let operator = login(&listener, true, None);
    let reader = login(&listener, false, None);
    let call = |auth: &str, name: &str, args: &Value| tool_call(&listener, auth, name, args);
    let invoke = |name: &str, args: &Value| {
        let response = call(&operator, name, args).json();
        assert_ne!(response["result"]["isError"], true, "{response}");
        response["result"]["structuredContent"].clone()
    };
    let list = || {
        call(&reader, "t3_widget_list", &json!({})).json()["result"]["structuredContent"]["widgets"]
            .clone()
    };
    let set = "t3_widget_set";
    let create = json!({"threadId":writer,"clientRequestId":"create","title":"Builds",
        "elements":[{"type":"counter","label":"Passed","value":2}]});
    let first = invoke(set, &create);
    let widget = &first["widget"];
    assert_eq!(widget["threadId"], writer);
    assert_eq!(widget["elements"], create["elements"]);
    assert_eq!(invoke(set, &create), first);
    assert_eq!(list(), json!([widget]));
    let mut conflict = create.clone();
    conflict["title"] = json!("Other");
    assert_eq!(
        call(&operator, set, &conflict).json()["result"]["isError"],
        true
    );

    let id = &widget["id"];
    let taps = json!({"id":id,"items":[],"counters":[{"element":0,"label":"Passed","value":7}]});
    assert_eq!(
        f.engine.edit_home_widget(&f.shown.id(), taps).unwrap()["applied"],
        1
    );
    let latest = list()[0].clone();
    assert_eq!(latest["elements"][0]["value"], 7);
    let mut replace = json!({"threadId":writer,"id":id,"clientRequestId":"stale",
        "expectedUpdatedAt":widget["updatedAt"],"title":"Tests","elements":latest["elements"]});
    assert_eq!(
        call(&operator, set, &replace).json()["result"]["isError"],
        true
    );
    assert_eq!(list(), json!([latest]));
    replace["clientRequestId"] = json!("replace");
    replace["expectedUpdatedAt"] = latest["updatedAt"].clone();
    let changed = invoke(set, &replace);
    let updated = &changed["widget"];
    assert_eq!(updated["id"], *id);
    assert_eq!(updated["threadId"], writer);
    assert_eq!(updated["createdAt"], widget["createdAt"]);
    assert_ne!(updated["updatedAt"], latest["updatedAt"]);
    assert_eq!(updated["title"], "Tests");
    assert_eq!(list(), json!([updated]));

    let delete = "t3_widget_delete";
    let mut remove = json!({"threadId":writer,"id":id,"clientRequestId":"stale-delete",
        "expectedUpdatedAt":latest["updatedAt"]});
    assert_eq!(
        call(&operator, delete, &remove).json()["result"]["isError"],
        true
    );
    remove["clientRequestId"] = json!("delete");
    remove["expectedUpdatedAt"] = updated["updatedAt"].clone();
    assert_eq!(list(), json!([updated]));
    assert_eq!(invoke(delete, &remove), json!({"id":id}));
    assert_eq!(invoke(delete, &remove), json!({"id":id}));
    assert_eq!(invoke(set, &create), first);
    assert_eq!(invoke(set, &replace), changed);
    assert_eq!(list(), json!([]));
    f.engine.thread(&writer).unwrap().desk_with(|t| {
        t.record_mut().interaction = globe_core::runtime::InteractionMode::Plan;
    });
    assert_eq!(
        call(&operator, set, &create).json()["result"]["isError"],
        true
    );
    listener.revoke_agents().unwrap();
    assert_eq!(call(&operator, set, &create).status, 401);
}

#[test]
fn outside_widget_writes_require_managed_operator_visible_owner_and_safe_content() {
    use globe_core::runtime::{InteractionMode, Permissions};

    let f = Fixture::new();
    let writer = f.seed(&f.shown, "Build");
    let other = f.seed(&f.shown, "Other");
    let foreign = f.seed(&f.hidden, "Private");
    let widget = f
        .engine
        .set_home_widget(
            &f.shown.id(),
            &writer,
            json!({"title":"Build","elements":[{"type":"text","text":"Running"}]}),
        )
        .unwrap();
    let set = "t3_widget_set";
    let delete = "t3_widget_delete";
    let create = json!({"threadId":writer,"clientRequestId":"create","title":"Tests",
        "elements":[{"type":"gauge","label":"Passing","value":0.5}]});
    let remove = json!({"threadId":writer,"clientRequestId":"remove","id":widget["id"],
        "expectedUpdatedAt":widget["updatedAt"]});
    let listener = managed(&f, true);
    let unmanaged = f.listen(true);
    let operator = login(&listener, true, None);
    let read = login(&listener, false, None);
    let linked = login(
        &listener,
        true,
        Some(Invitation::Supervised(uuid::Uuid::new_v4())),
    );
    let local = login(&unmanaged, true, None);
    for (host, auth, permitted) in [
        (&listener, &operator, true),
        (&listener, &read, false),
        (&listener, &linked, false),
        (&unmanaged, &local, false),
    ] {
        let catalog = http(
            host,
            "/mcp",
            auth,
            Some((JSON, r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#)),
        )
        .json();
        let tools = catalog["result"]["tools"].as_array().unwrap();
        assert!(tools.iter().any(|t| t["name"] == "t3_widget_list"));
        for (name, args) in [(set, &create), (delete, &remove)] {
            let tool = tools.iter().find(|t| t["name"] == name);
            assert_eq!(tool.is_some(), permitted);
            if let Some(tool) = tool {
                assert_eq!(tool["annotations"]["readOnlyHint"], false);
                assert!(!tool.to_string().contains("runTask"));
            } else {
                assert_eq!(
                    tool_call(host, auth, name, args).json()["result"]["isError"],
                    true
                );
            }
        }
    }
    let reject = |name: &str, args: &Value| {
        let response = tool_call(&listener, &operator, name, args);
        assert_eq!(response.json()["result"]["isError"], true);
        assert!(!response.data.contains("abc_123"));
    };
    let mut unkeyed = create.clone();
    unkeyed.as_object_mut().unwrap().remove("clientRequestId");
    reject(set, &unkeyed);
    let mut unversioned = remove.clone();
    unversioned
        .as_object_mut()
        .unwrap()
        .remove("expectedUpdatedAt");
    reject(delete, &unversioned);
    for (index, mut invalid) in [
        json!({"environmentId":"other"}),
        json!({"threadId":other,"id":widget["id"],"expectedUpdatedAt":widget["updatedAt"]}),
        json!({"threadId":foreign}),
        json!({"id":widget["id"]}),
        json!({"expectedUpdatedAt":widget["updatedAt"]}),
        json!({"title":"Build /api/hooks/local/abc_123"}),
        json!({"elements":[{"type":"text","text":"Authorization: Bearer abc_123"}]}),
        json!({"elements":[{"type":"button","label":"Send","action":{"type":"prompt","text":"Go"}}]}),
        json!({"elements":[{"type":"row","items":[{"type":"button","label":"Link","action":{"type":"url","url":"https://example.org"}}]}]}),
        json!({"elements":[{"type":"list","items":[{"text":"Go","action":{"type":"runTask"}}]}]}),
    ].into_iter().enumerate() {
        let mut args = create.clone();
        args.as_object_mut().unwrap().append(invalid.as_object_mut().unwrap());
        args["clientRequestId"] = json!(format!("bad-{index}"));
        reject(set, &args);
    }
    let mut wrong_owner = remove.clone();
    wrong_owner["threadId"] = json!(other);
    wrong_owner["clientRequestId"] = json!("wrong-owner");
    reject(delete, &wrong_owner);
    let button = f.engine.set_home_widget(&f.shown.id(), &writer,
        json!({"title":"Ask","elements":[{"type":"button","label":"Ask","action":{"type":"prompt","text":"Check"}}]})).unwrap();
    reject(
        delete,
        &json!({"threadId":writer,"clientRequestId":"button","id":button["id"],
        "expectedUpdatedAt":button["updatedAt"]}),
    );
    let owner = f.engine.thread(&writer).unwrap();
    owner.desk_with(|t| t.record_mut().permissions = Permissions::Bypass);
    reject(set, &create);
    let mut plan = remove.clone();
    plan["clientRequestId"] = json!("plan");
    owner.desk_with(|t| {
        t.record_mut().permissions = Permissions::Manual;
        t.record_mut().interaction = InteractionMode::Plan;
    });
    reject(delete, &plan);
    assert_eq!(
        f.engine.home_widgets(&f.shown.id()).unwrap()["widgets"],
        json!([button, widget])
    );
}

#[test]
fn outside_theme_read_returns_only_saved_palette_tokens_and_sidebar_rows() {
    let f = Fixture::new();
    let profile = f._dir.path().join("profile");
    let path = profile.join("appearance.json");
    let rows = json!({
        "top":["title:wrap","spacer","time"],
        "middle":["projectName","branch:compact"],
        "hidden":["projectIcon","environment","agents","terminals","subagents","pullRequest","issues"]
    });
    let saved = json!({
        "mode":"system","light":"Grove","dark":"/private/secret",
        "text_font":"private font","code_font":"private font","sidebarRowLayout":rows,
        "custom":[{
            "id":"private-id","name":"/private/secret","appearance":"dark",
            "colors":{"canvas":"#123","accent":"#aabbcc","sidebar":"#234567",
                      "syntax":{"keyword":"#cde","other":"private syntax"},"other":"private token"},
            "alternate":{"canvas":"#fefefe"},
            "css":"private css","background":"private path"
        }],
        "credentials":"private credentials"
    });
    fs::create_dir_all(&profile).unwrap();
    use std::os::unix::fs::PermissionsExt;
    rustix::fs::chmod(&profile, rustix::fs::Mode::RWXU).unwrap();
    let mut file = tempfile::NamedTempFile::new_in(&profile).unwrap();
    write!(file, "{saved}").unwrap();
    file.persist(&path).unwrap();
    let listener = f.listen(true);
    let query = |auth: &str, name: &str, args: Value| {
        let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}}).to_string();
        let response = http(&listener, "/mcp", auth, Some((JSON, &body)));
        assert!(!response.data.contains("private"), "{}", response.data);
        response
    };
    let tool = "t3_theme_read";
    let read = login(&listener, false, None);
    let supervised = login(&listener, true, None);
    for grant in [&read, &supervised] {
        let summary = query(grant, tool, json!({})).json();
        let view = &summary["result"]["structuredContent"];
        assert_eq!(view["appearance"], "system");
        assert_eq!(view["current"], "");
        assert_eq!(view["resolvedAppearance"], Value::Null);
        assert_eq!(
            view["selection"],
            json!({"light":"grove","dark":"custom-1"})
        );
        assert_eq!(view["sidebarRowLayout"], rows);
        assert_eq!(view["usesDefaultSidebarRows"], false);
        assert_eq!(view["published"][0]["id"], "custom-1");
        assert!(view.get("theme").is_none() && view.get("themesDir").is_none());
        let palette = query(grant, tool, json!({"themeId":view["selection"]["dark"]})).json();
        assert_eq!(
            palette["result"]["structuredContent"]["theme"],
            json!({
                "version":1,"name":"Custom theme 1","appearance":"dark",
                "colors":{"canvas":"#112233","accent":"#aabbcc","sidebar":"#234567"},
                "variants":{"light":{"canvas":"#fefefe"}},
                "syntax":{"dark":{"keyword":{"color":"#ccddee"}}}
            })
        );
        for (name, args) in [
            (tool, json!({"themeId":"private-id"})),
            ("t3_theme_set", json!({"appearance":"light"})),
        ] {
            assert_eq!(query(grant, name, args).json()["result"]["isError"], true);
        }
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), saved.to_string());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        query(&read, tool, json!({})).json()["result"]["isError"],
        true
    );
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let mut invalid = saved.clone();
    invalid["sidebarRowLayout"]["top"][0] = json!("private label");
    fs::write(&path, invalid.to_string()).unwrap();
    assert_eq!(
        query(&read, tool, json!({})).json()["result"]["isError"],
        true
    );
    fs::write(&path, saved.to_string()).unwrap();
    let other = profile.join("private.json");
    fs::rename(&path, &other).unwrap();
    std::os::unix::fs::symlink(&other, &path).unwrap();
    assert_eq!(
        query(&read, tool, json!({})).json()["result"]["isError"],
        true
    );
    listener.revoke_agents().unwrap();
    assert_eq!(query(&read, tool, json!({})).status, 401);
}

#[test]
fn oauth_approval_and_revocation_are_limited_to_the_mcp_resource_and_selected_project() {
    let f = Fixture::new();
    let listener = f.listen(true);
    let origin = listener.origin();
    let req = |header: &str, method: &str, params: Value| {
        let body = json!({"jsonrpc":"2.0","id":10,"method":method,"params":params}).to_string();
        http(&listener, "/mcp", header, Some((JSON, &body)))
    };
    let blocked = req("", "initialize", json!({}));
    assert_eq!(blocked.status, 401);
    assert!(
        blocked
            .header("WWW-Authenticate: ")
            .contains("/.well-known/oauth-protected-resource/mcp")
    );
    let metadata = http(
        &listener,
        "/.well-known/oauth-protected-resource/mcp",
        "",
        None,
    )
    .json();
    assert_eq!(metadata["authorization_servers"], json!([origin]));
    assert_eq!(metadata["resource"], format!("{origin}/mcp"));
    assert_eq!(
        http(
            &listener,
            "/.well-known/oauth-authorization-server",
            "",
            None
        )
        .json()["code_challenge_methods_supported"],
        json!(["S256"])
    );
    let owner = format!("Authorization: Bearer {}\r\n", token());
    assert_eq!(req(&owner, "tools/list", json!({})).status, 401);
    let read = login(&listener, false, None);
    assert_eq!(
        http(&listener, "/api/auth/session", &read, None).status,
        401
    );
    let init = req(&read, "initialize", json!({"protocolVersion":"2025-06-18"}));
    assert_eq!(init.json()["result"]["protocolVersion"], "2025-06-18");
    let catalog = req(&read, "tools/list", json!({}));
    assert!(catalog.data.contains("t3_project_list") && !catalog.data.contains("t3_thread_launch"));
    let projects = req(
        &read,
        "tools/call",
        json!({"name":"t3_project_list","arguments":{}}),
    );
    assert_eq!(
        projects.json()["result"]["structuredContent"]["projects"][0]["id"],
        f.shown.id()
    );
    assert!(!projects.data.contains(&f.hidden.id()));
    let create_widget = |space: &super::Space, title: &str| {
        f.engine
            .set_home_widget(
                &space.id(),
                &f.seed(space, title),
                json!({"title":title, "elements":[{"type":"text","text":"3 open","style":"metric"}]}),
            )
            .unwrap()
    };
    let visible = create_widget(&f.shown, "Release");
    create_widget(&f.hidden, "Private");
    let widgets = |args| {
        req(
            &read,
            "tools/call",
            json!({"name":"t3_widget_list", "arguments":args}),
        )
    };
    let listed = widgets(json!({}));
    assert_eq!(
        listed.json()["result"]["structuredContent"]["widgets"],
        json!([visible])
    );
    assert!(!listed.data.contains("Private"));
    let title = "Build /api/hooks/local/abc_123";
    assert!(
        f.engine
            .set_home_widget(
                &f.shown.id(),
                &f.seed(&f.shown, "Build"),
                json!({"title":title, "elements":[{"type":"text","text":"3 open","style":"metric"}]}),
            )
            .is_err()
    );
    // Older profiles allowed webhook paths in widget titles.
    let build = create_widget(&f.shown, "Build");
    let file = f
        ._dir
        .path()
        .join(format!("profile/home-widgets-{}.json", f.shown.id()));
    let mut saved: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    let previous = saved["widgets"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|w| w["id"] == build["id"])
        .unwrap();
    previous["title"] = json!(title);
    let bytes = serde_json::to_vec(&saved).unwrap();
    std::fs::write(&file, &bytes).unwrap();
    let page = widgets(json!({"limit":1}));
    let content = &page.json()["result"]["structuredContent"];
    assert_eq!(content["nextCursor"], 1);
    assert_eq!(content["widgets"][0]["title"], "Private widget");
    assert!(!page.data.contains("abc_123"));
    assert_eq!(std::fs::read(file).unwrap(), bytes);
    assert_eq!(
        widgets(json!({"cursor":1})).json()["result"]["structuredContent"]["widgets"],
        json!([visible])
    );
    for name in ["t3_widget_set", "t3_widget_delete"] {
        let denied = req(
            &read,
            "tools/call",
            json!({"name":name,"arguments":{"id":visible["id"]}}),
        );
        assert_eq!(denied.json()["result"]["isError"], true);
    }
    assert_eq!(
        widgets(json!({"projectId":f.hidden.id()})).json()["result"]["isError"],
        true
    );
    let launch = req(
        &read,
        "tools/call",
        json!({"name":"t3_thread_launch","arguments":{}}),
    );
    assert_eq!(launch.json()["result"]["isError"], true);
    let supervised = login(&listener, true, None);
    assert!(
        req(&supervised, "tools/list", json!({}))
            .data
            .contains("t3_thread_launch")
    );
    let notification = json!({"jsonrpc":"2.0","method":"notifications/initialized"}).to_string();
    assert_eq!(
        http(&listener, "/mcp", &supervised, Some((JSON, &notification))).status,
        202
    );
    listener.revoke_agents().unwrap();
    for credential in [&read, &supervised] {
        assert_eq!(req(credential, "tools/list", json!({})).status, 401);
    }
    assert_eq!(
        http(&listener, "/api/auth/session", &owner, None).status,
        200
    );
    assert!(f.listen(false).issue_agent_code(true).is_err());
}

#[path = "outside/attachments.rs"]
mod attachments;
