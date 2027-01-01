//! Exercise both ACP transports over real pipes, without a provider account.
//! For the optional T3 replay tests, set T3_NODE to the Node executable and
//! T3_REPLAY_AGENT to apps/server/scripts/dev-replay-agent.ts in a T3 checkout.
//! Use absolute paths and run cargo test -p globe-core --test acp -- --ignored.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

use async_channel::Receiver;
use async_io::{Timer, block_on};
use futures_lite::future::FutureExt;
use globe_core::git::Workspace;
use globe_core::runtime::{
    Bridge, InteractionMode, Order, Permissions, Runtime, Settings, Update, acp, start_acp,
};
use globe_core::session::{
    Ask, BlockState, Command, Decision, Diagnostics, Event, ItemContent, Outcome, Picture, Session,
    SessionId, ToolInput, TurnState,
};
use serde_json::{Value, json};
use tempfile::tempdir;

#[path = "acp/forms.rs"]
mod forms;
#[path = "acp/v2.rs"]
mod v2;

#[test]
fn suggestions_are_session_scoped_text_only_replaceable_and_never_replayed() {
    let dir = tempdir().unwrap();
    let mut session = Session::new();
    let (runtime, updates) = scripted(
        dir.path(),
        &session,
        None,
        Settings {
            prompt_suggestions: true,
            ..Settings::default()
        },
        r#"
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1}}'
recv
echo '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"s"}}'
recv
echo '{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}'
recv
cat <<'JSON'
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"else","update":{"sessionUpdate":"prompt_suggestions_update","suggestions":[]}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","_meta":{"isReplay":true},"update":{"sessionUpdate":"prompt_suggestions_update","suggestions":[]}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"prompt_suggestions_update","suggestions":[{"prompt":[{"type":"image"}]},{"prompt":[{"type":"text","text":"Show "},{"type":"text","text":"changes"}]}]}}}
{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"prompt_suggestions_update","suggestions":[]}}}
JSON
"#,
    );
    turn(&updates, &mut session, |_| {});
    runtime
        .send(Order {
            suggestions: globe_core::runtime::suggestions::Access::local(dir.path()),
            ..Command::Prompt("go".into()).into()
        })
        .unwrap();
    let mut seen = Vec::new();
    loop {
        match next(&updates) {
            Update::Suggestion(s) => seen.push(s),
            Update::Error(error) => panic!("{error}"),
            Update::Event(Event::ProcessExited { .. }) => break,
            _ => {}
        }
    }
    assert_eq!(seen, [Some("Show changes".to_owned()), None]);
    assert_eq!(
        received(dir.path())[0]["params"]["clientCapabilities"]["session"]["promptSuggestions"],
        json!({})
    );
}

fn scripted(
    dir: &Path,
    session: &Session,
    resume: Option<SessionId>,
    settings: Settings,
    body: &str,
) -> (Runtime, Receiver<Update>) {
    let check_args = r#"[ "$#" = 2 ] && [ "$1" = 'a b' ] && [ "$2" = '$(exit 1); *' ] || exit 32"#;
    scripted_command(
        dir,
        session,
        resume,
        settings,
        &["a b", "$(exit 1); *"],
        &format!("{check_args}\n{body}"),
    )
}

fn scripted_command(
    dir: &Path,
    session: &Session,
    resume: Option<SessionId>,
    settings: Settings,
    args: &[&str],
    body: &str,
) -> (Runtime, Receiver<Update>) {
    let agent = dir.join("local agent");
    let script = r#"#!/bin/sh
set -eu
: > received
recv() { IFS= read -r msg; printf '%s\n' "$msg" >> received; }
recv
"#;
    globe_testing::script(&agent, &format!("{script}{body}"));
    let pair = start_acp(
        agent,
        args.iter().map(|arg| (*arg).to_owned()).collect(),
        Workspace::Project(dir.into()).check().expect("checked cwd"),
        session,
        resume,
        settings,
        Box::new(|_| Ok(())),
    );
    pair.0
        .send(Command::Prompt("hello\nworld".into()))
        .expect("queue prompt");
    pair
}

fn received(dir: &Path) -> Vec<Value> {
    fs::read_to_string(dir.join("received"))
        .expect("agent received messages")
        .lines()
        .map(|line| serde_json::from_str(line).expect("valid JSON-RPC"))
        .collect()
}

fn next(updates: &Receiver<Update>) -> Update {
    block_on(updates.recv().or(async {
        Timer::after(Duration::from_secs(30)).await;
        panic!("ACP did not send an update");
    }))
    .expect("worker stopped before the turn finished")
}

fn turn(updates: &Receiver<Update>, session: &mut Session, mut on_event: impl FnMut(&Event)) {
    loop {
        match next(updates) {
            Update::Error(message) => panic!("{message}"),
            Update::Event(event) => {
                assert!(!matches!(event, Event::ProcessExited { .. }), "{event:?}");
                let finished = matches!(event, Event::TurnFinished { .. });
                on_event(&event);
                session.apply(event);
                if finished {
                    assert!(session.requests().is_empty());
                    assert_eq!(session.diagnostics(), Diagnostics::default());
                    return;
                }
            }
            _ => {}
        }
    }
}

fn model(id: &str) -> Settings {
    Settings {
        model: Some(id.into()),
        ..Settings::default()
    }
}

const KIRO_ARGS: &[&str] = &["acp", "--agent-engine=v3", "--auth-method=cli"];

#[test]
fn provider_commands_and_skills_belong_to_the_live_session_and_can_be_withdrawn() {
    let dir = tempdir().unwrap();
    let mut session = Session::new();
    let (runtime, updates) = scripted(
        dir.path(),
        &session,
        None,
        Settings::default(),
        r#"
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1}}'
recv
cat <<'JSON'
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"review","description":"Review this diff","input":{"hint":"branch"}},{"name":"Review"},{"name":"$explain","description":"Explain it"},{"name":"topic","_meta":{"cognition.ai/category":"Skills"}},{"name":"bad\ninput"}]}}}
{"jsonrpc":"2.0","id":1,"result":{"sessionId":"s"}}
JSON
recv
cat <<'JSON'
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"another","update":{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"foreign"}]}}}
{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}
JSON
recv
cat <<'JSON'
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"available_commands_update","availableCommands":[]}}}
{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}
JSON
"#,
    );
    turn(&updates, &mut session, |_| {});
    let commands = runtime.acp_commands().unwrap();
    assert_eq!(commands.slash.len(), 1);
    assert_eq!(commands.slash[0].name, "review");
    assert_eq!(commands.slash[0].hint, "branch");
    assert_eq!(
        commands
            .skills
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        ["explain", "topic"]
    );
    runtime.send(Command::Prompt("again".into())).unwrap();
    turn(&updates, &mut session, |_| {});
    let commands = runtime.acp_commands().unwrap();
    assert!(commands.slash.is_empty() && commands.skills.is_empty());
}

#[test]
#[allow(
    clippy::disallowed_methods,
    reason = "Temporary ACP configuration fixture"
)]
fn configured_agent_tools_respect_acp_http_capabilities_and_requested_env_only() {
    for (http, project) in [(true, "unapproved"), (false, "trusted"), (true, "trusted")] {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join(globe_core::runtime::servers::FILE), r#"{
            "mcpServers":{
                "local":{"command":"/bin/echo","args":["literal *"],"env":{"EXAMPLE":"${HOME}"}},
                "remote":{"url":"https://example.com/mcp","headers":{"Authorization":"Bearer ${env:HOME}"}}
            },
            "projectSettingsOverrides":{"trusted":{"allowAcpServers":true}}
        }"#).unwrap();
        let settings = Settings {
            tools: Some(std::sync::Arc::new(
                globe_core::runtime::servers::Config::read(dir.path())
                    .unwrap()
                    .effective(Some(project)),
            )),
            ..Settings::default()
        };
        let hello = json!({"id":0,"jsonrpc":"2.0","result":{"protocolVersion":1,"agentCapabilities":{"mcpCapabilities":{"http":http}}}});
        let mut session = Session::new();
        let (_runtime, updates) = scripted(
            dir.path(),
            &session,
            None,
            settings,
            &format!(
                r#"
echo '{hello}'
recv
echo '{{"jsonrpc":"2.0","id":1,"result":{{"sessionId":"s"}}}}'
recv
echo '{{"jsonrpc":"2.0","id":2,"result":{{"stopReason":"end_turn"}}}}'
"#
            ),
        );
        turn(&updates, &mut session, |_| {});
        let frames = received(dir.path());
        let servers = frames[1]["params"]["mcpServers"].as_array().unwrap();
        if project != "trusted" {
            assert!(servers.is_empty());
            continue;
        }
        let home = std::env::var("HOME").unwrap();
        assert_eq!(servers.len(), if http { 2 } else { 1 });
        assert_eq!(servers[0]["name"], "local");
        assert_eq!(servers[0]["args"][0], "literal *");
        assert_eq!(servers[0]["env"], json!([{"name":"EXAMPLE","value":home}]));
        if http {
            assert_eq!(
                servers[1],
                json!({"type":"http","name":"remote","url":"https://example.com/mcp","headers":[{"name":"Authorization","value":format!("Bearer {home}")}]})
            );
        }
    }
}

#[test]
fn signed_in_tools_use_a_private_stdio_route_only_when_acp_lacks_http() {
    use globe_core::runtime::servers::Config;

    for (http, approved) in [(false, false), (false, true), (true, true)] {
        let dir = tempdir().unwrap();
        let grant = "00000000-0000-4000-8000-000000000123";
        let config: Config = serde_json::from_value(json!({
            "projectSettingsOverrides":{"office":{"allowAcpServers":approved,"mcpServers":{
                "inbox":{"url":"https://private.example/mcp","oauthGrant":grant}
            }}}
        }))
        .unwrap();
        config.validate().unwrap();
        let mut tools = config.for_session("office", dir.path()).unwrap();
        let key = "11223344556649779800000000000000";
        tools.bind_gateway(
            23456,
            std::collections::BTreeMap::from([("inbox".into(), key.into())]),
        );
        let settings = Settings {
            bridge: Some(Bridge {
                command: "/Applications/Globe ADE.app/Contents/MacOS/Globe".into(),
                args: vec!["mcp".into(), "--thread".into(), "private-thread".into()],
                env: vec![("GLOBE_SESSION".into(), "private-session".into())],
            }),
            tools: Some(std::sync::Arc::new(tools)),
            ..Settings::default()
        };
        assert!(!format!("{settings:?}").contains(key));
        let hello = json!({"id":0,"jsonrpc":"2.0","result":{"protocolVersion":1,"agentCapabilities":{"mcpCapabilities":{"http":http}}}});
        let mut session = Session::new();
        let (_runtime, updates) = scripted(
            dir.path(),
            &session,
            None,
            settings,
            &format!(
                r#"
echo '{hello}'
recv
echo '{{"jsonrpc":"2.0","id":1,"result":{{"sessionId":"s"}}}}'
recv
echo '{{"jsonrpc":"2.0","id":2,"result":{{"stopReason":"end_turn"}}}}'
"#
            ),
        );
        turn(&updates, &mut session, |_| {});
        let frames = received(dir.path());
        let servers = frames[1]["params"]["mcpServers"].as_array().unwrap();
        let entry = servers.iter().find(|item| item["name"] == "inbox");
        if !approved {
            assert!(entry.is_none());
            continue;
        }
        let entry = entry.expect("signed-in server missing");
        for hidden in [
            "private.example",
            grant,
            "private-session",
            "private-thread",
        ] {
            assert!(!entry.to_string().contains(hidden));
        }
        if http {
            assert_eq!(entry["url"], "http://127.0.0.1:23456/mcp/inbox");
            assert!(entry.get("command").is_none());
        } else {
            assert_eq!(
                entry,
                &json!({
                    "name":"inbox","command":"/Applications/Globe ADE.app/Contents/MacOS/Globe",
                    "args":["mcp","--gateway-stdio"],
                    "env":[{"name":"GLOBE_MCP_PORT","value":"23456"},{"name":"GLOBE_MCP_ROUTE","value":key}]
                })
            );
        }
    }
}

#[test]
fn an_approved_stdio_bridge_is_session_scoped_and_never_echoed_in_errors() {
    for method in ["session/new", "session/load"] {
        let dir = tempdir().unwrap();
        let session = Session::new();
        let settings = Settings {
            bridge: Some(Bridge {
                command: "/Applications/Globe ADE.app/Contents/MacOS/Globe".into(),
                args: vec!["bridge".into(), "argument with spaces".into()],
                env: vec![("SESSION".into(), "private-value".into())],
            }),
            ..Settings::default()
        };
        let (_runtime, updates) = scripted(
            dir.path(),
            &session,
            (method == "session/load").then(|| SessionId::new("existing")),
            settings,
            r#"
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}'
recv
echo '{"jsonrpc":"2.0","id":1,"error":{"code":-32602,"message":"bad params with SESSION private-value"}}'
"#,
        );
        loop {
            match next(&updates) {
                Update::Event(Event::ProcessStarted | Event::ResumeFailed) => {}
                Update::Error(message) => {
                    assert!(!message.contains("private-value"));
                    assert!(message.contains(method));
                    break;
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        let frames = received(dir.path());
        assert!(!frames[0].to_string().contains("private-value"));
        assert_eq!(frames[1]["method"], method);
        assert_eq!(
            frames[1]["params"]["mcpServers"],
            json!([{
                "name":"globe","command":"/Applications/Globe ADE.app/Contents/MacOS/Globe",
                "args":["bridge", "argument with spaces"],
                "env":[{"name":"SESSION","value":"private-value"}]
            }])
        );
    }
}

#[test]
fn discovery_reads_only_offered_models_and_declines_requests_without_prompting() {
    let dir = tempdir().unwrap();
    let program = dir.path().join("installed agent");
    for (response, expected, partial) in [
        (
            json!({"sessionId":"s","configOptions":[
                {"type":"select","id":"access","category":"mode","options":[{"value":"all"}]},
                {"type":"select","id":"engine","category":"model","currentValue":"a","options":[
                    {"group":"vendor","options":[{"value":"b"},{"value":"a"}]},
                    {"value":"a"},{"value":"other/reasoning"},{"value":"injected\nmodel"}]}
            ],"models":{"availableModels":[{"modelId":"legacy"}]}}),
            vec!["a", "b", "other/reasoning"],
            true,
        ),
        (
            json!({"sessionId":"s","models":{"currentModelId":"fast","availableModels":[
                {"modelId":"slow"},{"modelId":"fast"}]}}),
            vec!["fast", "slow"],
            false,
        ),
        (json!({"sessionId":"s"}), vec![], false),
    ] {
        globe_testing::script(
            &program,
            &format!(
                r#"#!/bin/sh
set -eu
[ "$#" = 2 ] && [ "$1" = '--acp' ] && [ "$2" = '--stdio' ] || exit 1
log="$(dirname "$0")/received"
: > "$log"
recv() {{ IFS= read -r msg; printf '%s\n' "$msg" >> "$log"; }}
recv
echo '{{"jsonrpc":"2.0","id":0,"result":{{"protocolVersion":1}}}}'
recv
echo '{{"jsonrpc":"2.0","id":"access","method":"session/request_permission","params":{{}}}}'
recv
echo '{{"jsonrpc":"2.0","id":"form","method":"elicitation/create","params":{{}}}}'
recv
printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{response}}}'
recv
"#
            ),
        );
        let models = block_on(acp::check(
            &program,
            &["--acp".into(), "--stdio".into()],
            None,
            acp::Check::Models,
        ))
        .unwrap()
        .models
        .unwrap();
        assert_eq!(models.ids, expected);
        assert_eq!(models.partial, partial);
        let frames = received(dir.path());
        assert_eq!(frames.len(), 4);
        assert_eq!(frames[0]["method"], "initialize");
        assert_eq!(frames[1]["method"], "session/new");
        let cwd = Path::new(frames[1]["params"]["cwd"].as_str().unwrap());
        assert!(cwd.is_absolute() && !cwd.exists());
        assert_eq!(frames[1]["params"]["mcpServers"], json!([]));
        assert_eq!(frames[2]["result"]["outcome"]["outcome"], "cancelled");
        assert_eq!(frames[3]["result"]["action"], "cancel");
    }
}

#[test]
fn sign_in_only_uses_the_selected_agent_method_after_rechecking_the_command() {
    let dir = tempdir().unwrap();
    let program = dir.path().join("assistant");
    let setup = |id: &str, body: &str| {
        let hello = json!({"jsonrpc":"2.0","id":0,"result":{
            "protocolVersion":1, "agentInfo":{"name":"example","version":"1.2.3"},
            "agentCapabilities":{"auth":{"status":{}},"loadSession":true,"promptCapabilities":{"image":true}},
            "authMethods":[
                {"type":"terminal","id":"terminal","name":"Terminal","args":["login"]},
                {"type":"agent","id":id,"name":"Browser"},
                {"id":"bad","name":"x\ny"}
            ]
        }});
        globe_testing::script(
            &program,
            &format!(
                r#"#!/bin/sh
set -eu
log="$(dirname "$0")/received"
: > "$log"
recv() {{ IFS= read -r msg; printf '%s\n' "$msg" >> "$log"; }}
recv
printf '%s\n' '{hello}'
{body}
recv
"#
            ),
        );
    };
    let check = |request| block_on(acp::check(&program, &[], None, request));
    setup(
        "web",
        r#"
recv
echo '{"jsonrpc":"2.0","id":1,"result":{"state":"unauthenticated","accounts":[{"email":"private@example.test"}]}}'
"#,
    );
    let report = check(acp::Check::Status).unwrap();
    assert!(report.images && report.resume);
    assert_eq!(report.auth, acp::Auth::SignedOut);
    assert_eq!(report.methods.len(), 1);
    assert_eq!(report.methods[0].name(), "Browser");
    assert_eq!(received(dir.path())[1]["method"], "auth/status");
    let method = report.methods[0].clone();
    setup("different", "");
    assert!(check(acp::Check::SignIn(method.clone())).is_err());
    assert_eq!(received(dir.path()).len(), 1);
    setup(
        "web",
        r#"
recv
echo '{"jsonrpc":"2.0","id":1,"result":{}}'
recv
echo '{"jsonrpc":"2.0","id":2,"result":{"state":"authenticated"}}'
"#,
    );
    let report = check(acp::Check::SignIn(method)).unwrap();
    assert_eq!(report.auth, acp::Auth::SignedIn);
    let frames = received(dir.path());
    assert_eq!(frames.len(), 3);
    assert_eq!(frames[1]["method"], "authenticate");
    assert_eq!(frames[1]["params"], json!({"methodId":"web"}));
    assert_eq!(frames[2]["method"], "auth/status");
    setup(
        "web",
        r#"
recv
echo '{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"private diagnostics"}}'
"#,
    );
    let report = check(acp::Check::Models).unwrap();
    assert_eq!(report.auth, acp::Auth::SignedOut);
    assert!(report.models.is_none());
    assert_eq!(received(dir.path()).len(), 2);
}

#[test]
fn kiro_selects_a_late_model_then_confirms_supervision_before_the_first_prompt() {
    // Reduced from T3's kiro_supervised_transcript.ndjson. Kiro first
    // advertises the written model while the Autopilot write is in flight.
    let dir = tempdir().expect("project");
    let mut session = Session::new();
    let (runtime, updates) = scripted_command(
        dir.path(),
        &session,
        None,
        model("chosen"),
        KIRO_ARGS,
        r#"
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1}}'
recv
echo '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"s","configOptions":[{"type":"select","id":"autopilot","currentValue":"on","options":[{"value":"on"},{"value":"off"}]}]}}'
recv
echo '{"jsonrpc":"2.0","id":2,"result":{"configOptions":[{"type":"select","id":"autopilot","currentValue":"on","options":[{"value":"on"},{"value":"off"}]}]}}'
recv
cat <<'JSON'
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"elsewhere","update":{"sessionUpdate":"config_option_update","configOptions":[{"type":"select","id":"model","currentValue":"other"}]}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"config_option_update","configOptions":[{"type":"select","id":"model","category":"model","currentValue":"chosen"},{"type":"select","id":"autopilot","currentValue":"on"}]}}}
{"jsonrpc":"2.0","id":3,"result":{"configOptions":[{"type":"select","id":"model","category":"model","currentValue":"chosen"},{"type":"select","id":"autopilot","currentValue":"off"}]}}
JSON
recv
echo '{"jsonrpc":"2.0","id":4,"result":{"stopReason":"end_turn"}}'
recv
echo '{"jsonrpc":"2.0","id":5,"result":{"stopReason":"end_turn"}}'
"#,
    );
    turn(&updates, &mut session, |_| {});
    runtime
        .send(Command::Prompt("again".into()))
        .expect("prompt");
    turn(&updates, &mut session, |_| {});
    let frames = received(dir.path());
    assert_eq!(frames[1]["method"], "session/new");
    for (frame, key, value) in [
        (&frames[2], "model", "chosen"),
        (&frames[3], "autopilot", "off"),
    ] {
        assert_eq!(frame["method"], "session/set_config_option");
        assert_eq!(
            frame["params"],
            json!({"sessionId":"s","configId":key,"value":value})
        );
    }
    assert_eq!(frames[4]["method"], "session/prompt");
    assert_eq!(frames[5]["method"], "session/prompt");
    assert_eq!(session.info().expect("session").model, "chosen");
}

#[test]
fn kiro_reasserts_supervision_on_load_even_if_already_off() {
    let dir = tempdir().expect("project");
    let mut session = Session::new();
    let (_runtime, updates) = scripted_command(
        dir.path(),
        &session,
        Some(SessionId::new("saved")),
        Settings::default(),
        KIRO_ARGS,
        r#"
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}'
recv
echo '{"jsonrpc":"2.0","id":1,"result":{"configOptions":[{"type":"select","id":"autopilot","currentValue":"off","options":[{"value":"on"},{"value":"off"}]}]}}'
recv
echo '{"jsonrpc":"2.0","id":2,"result":{"configOptions":[{"type":"select","id":"model","currentValue":"restored"},{"type":"select","id":"autopilot","currentValue":"off"}]}}'
recv
echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
"#,
    );
    turn(&updates, &mut session, |_| {});
    let frames = received(dir.path());
    assert_eq!(frames[1]["method"], "session/load");
    assert_eq!(frames[2]["method"], "session/set_config_option");
    assert_eq!(
        frames[2]["params"],
        json!({"sessionId":"saved","configId":"autopilot","value":"off"})
    );
    assert_eq!(frames[3]["method"], "session/prompt");
    assert_eq!(session.info().expect("session").model, "restored");
}

#[test]
fn kiro_keeps_the_prompt_unsent_if_supervision_or_the_model_is_uncertain() {
    let missing = r#"{"jsonrpc":"2.0","id":2,"result":{"configOptions":[]}}"#;
    let refused = r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32602,"message":"refused"}}"#;
    let enabled = r#"{"jsonrpc":"2.0","id":2,"result":{"configOptions":[{"type":"select","id":"autopilot","currentValue":"on"}]}}"#;
    let changed = r#"{"jsonrpc":"2.0","id":2,"result":{"configOptions":[{"type":"select","id":"autopilot","currentValue":"off"},{"type":"select","id":"model","currentValue":"other"}]}}"#;
    let late_change = r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"config_option_update","configOptions":[{"type":"select","id":"model","currentValue":"other"}]}}}
{"jsonrpc":"2.0","id":2,"result":{"configOptions":[{"type":"select","id":"autopilot","currentValue":"off"}]}}"#;
    for (response, error) in [
        (None, "Autopilot"),
        (Some(missing), "Autopilot"),
        (Some(refused), "refused"),
        (Some(enabled), "Autopilot"),
        (Some(changed), "model"),
        (Some(late_change), "model"),
    ] {
        let dir = tempdir().expect("project");
        let mut opts = vec![json!({"type":"select","id":"model","currentValue":"chosen"})];
        let mut reply = String::new();
        if let Some(response) = response {
            opts.push(json!({"type":"select","id":"autopilot","currentValue":"on","options":[{"value":"on"},{"value":"off"}]}));
            reply = format!("recv\ncat <<'JSON'\n{response}\nJSON");
        }
        let setup = json!({"jsonrpc":"2.0","id":1,"result":{"sessionId":"s","configOptions":opts}});
        let body = format!(
            r#"
echo '{{"jsonrpc":"2.0","id":0,"result":{{"protocolVersion":1}}}}'
recv
echo '{setup}'
{reply}
recv
"#
        );
        let (_runtime, updates) = scripted_command(
            dir.path(),
            &Session::new(),
            None,
            model("chosen"),
            KIRO_ARGS,
            &body,
        );
        assert!(matches!(
            next(&updates),
            Update::Event(Event::ProcessStarted)
        ));
        let Update::Error(message) = next(&updates) else {
            panic!("a rejected Kiro setup must not start a turn");
        };
        assert!(message.contains(error), "{message}");
        assert!(matches!(
            next(&updates),
            Update::Event(Event::ProcessExited { .. })
        ));
        let frames = received(dir.path());
        assert_eq!(frames.len(), if response.is_some() { 3 } else { 2 });
        assert!(
            frames
                .iter()
                .all(|frame| frame["method"] != "session/prompt")
        );
    }
}

#[test]
fn generic_acp_agents_manage_their_own_autopilot_option() {
    let dir = tempdir().expect("project");
    let mut session = Session::new();
    let (_runtime, updates) = scripted_command(
        dir.path(),
        &session,
        None,
        Settings::default(),
        &["acp"],
        r#"
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1}}'
recv
echo '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"s","configOptions":[{"type":"select","id":"autopilot","currentValue":"on","options":[{"value":"on"},{"value":"off"}]}]}}'
recv
echo '{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}'
"#,
    );
    turn(&updates, &mut session, |_| {});
    assert_eq!(received(dir.path())[2]["method"], "session/prompt");
}

#[test]
fn session_resume_reattaches_only_to_the_requested_thread_and_includes_approved_tools() {
    let dir = tempdir().unwrap();
    let mut session = Session::new();
    session.import_exchange("Earlier".into(), "Done".into());
    let settings = Settings {
        bridge: Some(Bridge {
            command: "/bin/echo".into(),
            args: vec!["mcp".into()],
            env: vec![],
        }),
        ..Settings::default()
    };
    let (_runtime, updates) = scripted(
        dir.path(),
        &session,
        Some(SessionId::new("saved")),
        settings,
        r#"
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1,"agentCapabilities":{"sessionCapabilities":{"resume":{}}}}}'
recv
echo '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"saved"}}'
recv
echo '{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}'
"#,
    );
    turn(&updates, &mut session, |_| {});
    let frames = received(dir.path());
    assert_eq!(frames[1]["method"], "session/resume");
    assert_eq!(frames[1]["params"]["sessionId"], "saved");
    assert_eq!(frames[1]["params"]["mcpServers"][0]["name"], "globe");
    assert_eq!(frames[2]["method"], "session/prompt");
    assert_eq!(session.turns().len(), 2);
}

#[test]
fn load_skips_replayed_messages_then_streams_on_the_selected_model() {
    let dir = tempdir().expect("project");
    let mut session = Session::new();
    session.import_exchange("saved".into(), "old".into());
    let (_runtime, updates) = scripted(
        dir.path(),
        &session,
        Some(SessionId::new("saved-id")),
        model("chosen"),
        r#"
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}'
recv
cat <<'JSON'
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"saved-id","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"old"}}}}
{"jsonrpc":"2.0","id":"old","method":"session/request_permission","params":{"sessionId":"saved-id","toolCall":{"toolCallId":"old"},"options":[]}}
JSON
recv
echo '{"jsonrpc":"2.0","id":1,"result":{"models":{"currentModelId":"other","availableModels":[{"modelId":"chosen","name":"Chosen"}]}}}'
recv
echo '{"jsonrpc":"2.0","id":2,"result":{}}'
recv
cat <<'JSON'
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"elsewhere","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"foreign"}}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"saved-id","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"thinking"}}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"saved-id","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"first "}}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"saved-id","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"second"}}}}
{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}
JSON
"#,
    );
    let mut deltas = Vec::new();
    turn(&updates, &mut session, |event| {
        if let Event::BlockDelta { text, .. } = event {
            deltas.push(text.to_owned());
        }
    });
    assert_eq!(deltas, ["thinking", "first ", "second"]);
    let frames = received(dir.path());
    assert!(frames.iter().all(|f| f["jsonrpc"] == "2.0"));
    assert_eq!(frames[0]["method"], "initialize");
    assert_eq!(frames[0]["params"]["protocolVersion"], 2);
    assert_eq!(
        frames[0]["params"]["clientCapabilities"],
        json!({"elicitation":{"form":{}}})
    );
    assert_eq!(frames[1]["method"], "session/load");
    assert_eq!(
        frames[1]["params"],
        json!({"sessionId":"saved-id","cwd":dir.path(),"mcpServers":[]})
    );
    assert_eq!(
        frames[2],
        json!({"jsonrpc":"2.0","id":"old","result":{"outcome":{"outcome":"cancelled"}}})
    );
    assert_eq!(frames[3]["method"], "session/set_model");
    assert_eq!(
        frames[3]["params"],
        json!({"sessionId":"saved-id","modelId":"chosen"})
    );
    assert_eq!(frames[4]["method"], "session/prompt");
    assert_eq!(
        frames[4]["params"],
        json!({"sessionId":"saved-id","prompt":[{"type":"text","text":"hello\nworld"}]})
    );
    let info = session.info().expect("native session");
    assert_eq!(info.id.as_str(), "saved-id");
    assert_eq!(info.model, "chosen");
    assert_eq!(session.turns().len(), 2);
    let current = &session.turns()[1];
    assert_eq!(current.state, TurnState::Finished(Outcome::Completed));
    assert_eq!(current.items.len(), 2);
    assert_eq!(
        current.items[0].content,
        ItemContent::Thinking("thinking".into())
    );
    assert_eq!(
        current.items[1].content,
        ItemContent::Text("first second".into())
    );
    assert!(
        current
            .items
            .iter()
            .all(|i| i.state == BlockState::Completed)
    );
}

#[test]
fn v1_shape_with_version_two_still_finishes_on_the_prompt_response() {
    let dir = tempdir().unwrap();
    let mut session = Session::new();
    let (_runtime, updates) = scripted(
        dir.path(),
        &session,
        None,
        Settings::default(),
        r#"
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":2,"agentInfo":{"name":"legacy","version":"1"},"agentCapabilities":{}}}'
recv
echo '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"s"}}'
recv
cat <<'JSON'
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"user_message","messageId":"u","content":[{"type":"text","text":"hello\nworld"}]}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"state_update","state":"idle","stopReason":"cancelled"}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"legacy reply"}}}}
{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}
JSON
"#,
    );
    turn(&updates, &mut session, |_| {});
    assert_eq!(
        session.turns()[0].state,
        TurnState::Finished(Outcome::Completed)
    );
    assert_eq!(
        session.turns()[0].items[0].content,
        ItemContent::Text("legacy reply".into())
    );
    let frames = received(dir.path());
    let init = &frames[0]["params"];
    assert_eq!(init["protocolVersion"], 2);
    assert_eq!(init["info"]["name"], "globe");
    assert_eq!(init["info"], init["clientInfo"]);
    assert_eq!(init["capabilities"], init["clientCapabilities"]);
}

fn replay(dir: &Path, session: &Session, scenario: &str) -> (Runtime, Receiver<Update>) {
    replay_with_args(dir, session, scenario, &[])
}

fn replay_with_args(
    dir: &Path,
    session: &Session,
    scenario: &str,
    args: &[&str],
) -> (Runtime, Receiver<Update>) {
    let node =
        std::env::var_os("T3_NODE").expect("Set T3_NODE to an absolute Node executable path");
    let script = std::env::var_os("T3_REPLAY_AGENT")
        .expect("Set T3_REPLAY_AGENT to the absolute path of T3's dev-replay-agent.ts");
    let script = Path::new(&script);
    assert!(script.is_absolute(), "use an absolute T3_REPLAY_AGENT path");
    let mut command = vec![script.to_str().expect("script path").to_owned()];
    command.extend(args.iter().map(|arg| (*arg).to_owned()));
    start_acp(
        node.into(),
        command,
        Workspace::Project(dir.into()).check().expect("checked cwd"),
        session,
        session.info().map(|s| s.id.clone()),
        model(scenario),
        Box::new(|_| Ok(())),
    )
}

#[test]
#[ignore = "requires T3_NODE with TypeScript support and the offline T3_REPLAY_AGENT"]
fn t3_replay_streams_twice_then_loads_the_session_and_reports_tool_output() {
    let dir = tempdir().expect("project");
    let mut session = Session::new();
    let (runtime, updates) = replay(dir.path(), &session, "multi-turn");
    for expected in [
        "first fixture turn complete",
        "second fixture turn complete",
    ] {
        runtime.send(Command::Prompt("go".into())).expect("prompt");
        let mut deltas = Vec::new();
        turn(&updates, &mut session, |event| {
            if let Event::BlockDelta { text, .. } = event {
                deltas.push(text.clone());
            }
        });
        assert!(deltas.len() > 1);
        assert_eq!(deltas.concat(), expected);
        assert_eq!(
            session.turns().last().expect("turn").state,
            TurnState::Finished(Outcome::Completed)
        );
    }
    let original = session.info().expect("session").id.clone();
    drop(runtime);
    let (runtime, updates) = replay(dir.path(), &session, "command-output");
    runtime
        .send(Command::Prompt("command".into()))
        .expect("prompt");
    turn(&updates, &mut session, |_| {});
    assert_eq!(session.info().expect("session").id, original);
    assert_eq!(session.turns().len(), 3);
    let ItemContent::ToolCall(tool) = &session.turns()[2].items[0].content else {
        panic!("missing tool")
    };
    let result = tool.result.as_ref().expect("tool result");
    assert!(!result.is_error);
    let raw: Value = serde_json::from_str(&result.output).expect("raw JSON command output");
    assert_eq!(raw["stdout"], "line 1\n行 2 🚀");
    assert_eq!(raw["requestId"], "keep-me");
}

#[test]
#[ignore = "requires T3_NODE with TypeScript support and the offline T3_REPLAY_AGENT"]
fn t3_replay_uses_real_permission_options_for_allow_deny_and_stop() {
    let dir = tempdir().expect("project");
    let mut session = Session::new();
    let (runtime, updates) = replay(dir.path(), &session, "approval");
    for action in ["allow", "deny", "stop"] {
        runtime
            .send(Command::Prompt(action.into()))
            .expect("prompt");
        let mut requests = 0;
        turn(&updates, &mut session, |event| {
            if let Event::RequestOpened {
                request,
                ask: Ask::Permission { input, grants, .. },
                ..
            } = event
            {
                requests += 1;
                assert!(
                    input["command"]
                        .as_str()
                        .is_some_and(|text| text.contains("probe"))
                );
                assert!(grants.is_empty());
                let answer = match action {
                    "allow" => Command::Answer {
                        request: request.clone(),
                        decision: Decision::Allow {
                            input: input.clone(),
                        },
                    },
                    "deny" => Command::Answer {
                        request: request.clone(),
                        decision: Decision::Deny {
                            message: String::new(),
                        },
                    },
                    _ => Command::Interrupt,
                };
                runtime.send(answer).expect("reply");
            }
        });
        assert_eq!(requests, 1);
        let current = session.turns().last().expect("turn");
        let ItemContent::ToolCall(tool) = &current.items[0].content else {
            panic!("missing tool")
        };
        assert!(matches!(&tool.input,ToolInput::Complete(input) if input["command"].is_string()));
        if action == "stop" {
            assert_eq!(current.state, TurnState::Finished(Outcome::Interrupted));
            assert!(tool.unanswered);
            assert_eq!(current.items[0].state, BlockState::Aborted);
        } else {
            assert_eq!(current.state, TurnState::Finished(Outcome::Completed));
            assert_eq!(tool.declined, action == "deny");
            assert_eq!(
                tool.result.as_ref().expect("result").is_error,
                action == "deny"
            );
            assert_eq!(current.items.len(), if action == "allow" { 2 } else { 1 });
        }
    }
    assert!(!dir.path().join(".codex-probe-write-action.txt").exists());
}

fn fresh(dir: &Path, body: &str) -> (Runtime, Receiver<Update>) {
    let exchange = r#"
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1}}'
recv
echo '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"session"}}'
recv
"#;
    scripted(
        dir,
        &Session::new(),
        None,
        Settings::default(),
        &format!("{exchange}{body}"),
    )
}

#[test]
fn choices_use_opaque_native_ids_and_expire_even_when_ids_are_reused() {
    let dir = tempdir().expect("project");
    let (runtime, updates) = fresh(
        dir.path(),
        r#"
cat <<'JSON'
{"jsonrpc":"2.0","id":17,"method":"session/request_permission","params":{"sessionId":"session","toolCall":{"toolCallId":"a","title":"Write","rawInput":{"path":"a.txt"}},"options":[{"optionId":"all","name":"Always","kind":"allow_always"},{"optionId":"one 1","name":"Yes","kind":"allow_once"},{"optionId":"no 1","name":"No","kind":"reject_once"}]}}
JSON
recv
cat <<'JSON'
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"session","update":{"sessionUpdate":"tool_call_update","toolCallId":"a","status":"completed","content":[{"type":"content","content":{"type":"text","text":"written"}}]}}}
{"jsonrpc":"2.0","id":17,"method":"session/request_permission","params":{"sessionId":"session","toolCall":{"toolCallId":"b","title":"Delete","rawInput":{"path":"b.txt"}},"options":[{"optionId":"yes","name":"Yes","kind":"allow_once"},{"optionId":"all","name":"Never","kind":"reject_always"},{"optionId":"no 2","name":"Decline","kind":"reject_once"}]}}
JSON
recv
cat <<'JSON'
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"session","update":{"sessionUpdate":"tool_call_update","toolCallId":"b","status":"failed"}}}
{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}
JSON
"#,
    );
    let mut old = None;
    let mut session = Session::new();
    turn(&updates, &mut session, |event| {
        if let Event::RequestOpened {
            request,
            ask: Ask::Permission { input, grants, .. },
            ..
        } = event
        {
            assert!(grants.is_empty());
            if let Some(previous) = old.take() {
                runtime.send(previous).expect("stale approval");
                runtime
                    .send(Command::Answer {
                        request: request.clone(),
                        decision: Decision::Deny {
                            message: String::new(),
                        },
                    })
                    .expect("decline");
            } else {
                assert_eq!(input["path"], "a.txt");
                let answer = Command::Answer {
                    request: request.clone(),
                    decision: Decision::Allow {
                        input: input.clone(),
                    },
                };
                runtime.send(answer.clone()).expect("approve");
                old = Some(answer);
            }
        }
    });
    let frames = received(dir.path());
    assert_eq!(frames[1]["method"], "session/new");
    assert_eq!(
        frames[3..],
        [
            json!({"jsonrpc":"2.0","id":17,"result":{"outcome":{"outcome":"selected","optionId":"one 1"}}}),
            json!({"jsonrpc":"2.0","id":17,"result":{"outcome":{"outcome":"selected","optionId":"no 2"}}}),
        ]
    );
    let items = &session.turns()[0].items;
    let ItemContent::ToolCall(first) = &items[0].content else {
        panic!("missing call")
    };
    assert_eq!(first.result.as_ref().expect("result").output, "written");
    let ItemContent::ToolCall(second) = &items[1].content else {
        panic!("missing call")
    };
    assert!(second.declined);
}

#[test]
fn cancel_withdraws_the_request_and_retains_the_partial_reply() {
    let dir = tempdir().expect("project");
    let (runtime, updates) = fresh(
        dir.path(),
        r#"
cat <<'JSON'
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"session","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"before"}}}}
{"jsonrpc":"2.0","id":"abc","method":"session/request_permission","params":{"sessionId":"session","toolCall":{"toolCallId":"a","title":"Write"},"options":[{"optionId":"ok","name":"Yes","kind":"allow_once"}]}}
JSON
recv
recv
echo '{"jsonrpc":"2.0","id":2,"result":{"stopReason":"cancelled"}}'
recv
echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
"#,
    );
    let mut session = Session::new();
    turn(&updates, &mut session, |event| {
        if matches!(event, Event::RequestOpened { .. }) {
            runtime.send(Command::Interrupt).expect("stop");
        }
    });
    assert_eq!(
        session.turns()[0].state,
        TurnState::Finished(Outcome::Interrupted)
    );
    assert_eq!(
        session.turns()[0].items[0].content,
        ItemContent::Text("before".into())
    );
    runtime
        .send(Command::Prompt("again".into()))
        .expect("next turn");
    turn(&updates, &mut session, |_| {});
    assert_eq!(
        session.turns()[1].state,
        TurnState::Finished(Outcome::Completed)
    );
    let frames = received(dir.path());
    assert_eq!(
        frames[3],
        json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":"session"}})
    );
    assert_eq!(
        frames[4],
        json!({"jsonrpc":"2.0","id":"abc","result":{"outcome":{"outcome":"cancelled"}}})
    );
    assert_eq!(frames[5]["method"], "session/prompt");
}

#[test]
fn unsupported_requests_never_grant_persistent_access_or_run_client_tools() {
    let dir = tempdir().expect("project");
    let (_runtime, updates) = fresh(
        dir.path(),
        r#"
cat <<'JSON'
{"jsonrpc":"2.0","id":1,"method":"terminal/create","params":{"sessionId":"session","command":"not-a-client-command"}}
{"jsonrpc":"2.0","id":2,"method":"session/request_permission","params":{"sessionId":"other","toolCall":{"toolCallId":"foreign","title":"Write"},"options":[{"optionId":"ok","kind":"allow_once","name":"Allow"}]}}
{"jsonrpc":"2.0","id":3,"method":"session/request_permission","params":{"sessionId":"session","toolCall":{"toolCallId":"all","title":"Write"},"options":[{"optionId":"all","kind":"allow_always","name":"Allow"}]}}
{"jsonrpc":"2.0","id":4,"method":"session/request_permission","params":{"sessionId":"session","toolCall":{"toolCallId":"duplicate","title":"Write"},"options":[{"optionId":"dup","kind":"allow_once","name":"Allow"},{"optionId":"dup","kind":"allow_always","name":"Always"}]}}
JSON
recv
recv
recv
recv
echo '{"jsonrpc":"2.0","id":2,"result":{"stopReason":"refusal"}}'
"#,
    );
    let mut session = Session::new();
    turn(&updates, &mut session, |event| {
        assert!(!matches!(event, Event::RequestOpened { .. }))
    });
    let frames = received(dir.path());
    assert_eq!(frames[3]["error"]["code"], -32601);
    for (index, id) in [2, 3, 4].into_iter().enumerate() {
        assert_eq!(
            frames[index + 4],
            json!({"jsonrpc":"2.0","id":id,"result":{"outcome":{"outcome":"cancelled"}}})
        );
    }
    assert!(matches!(
        session.turns()[0].state,
        TurnState::Finished(Outcome::Failed { .. })
    ));
}

#[test]
fn grouped_config_uses_its_native_key_and_reports_disjoint_usage() {
    let dir = tempdir().expect("project");
    let mut session = Session::new();
    let (_runtime, updates) = scripted(
        dir.path(),
        &session,
        None,
        model("custom-id"),
        r#"
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1}}'
recv
echo '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"s","configOptions":[{"type":"select","id":"native-setting","category":"model","currentValue":"old","options":[{"group":"models","name":"Available","options":[{"value":"custom-id","name":"Chosen"}]}]}]}}'
recv
echo '{"jsonrpc":"2.0","id":2,"result":{"configOptions":[{"type":"select","category":"model","id":"native-setting","currentValue":"custom-id","options":[]}]}}'
recv
cat <<'JSON'
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"usage_update","used":125,"size":2000}}}
{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn","usage":{"inputTokens":45,"cachedReadTokens":20,"cachedWriteTokens":10,"outputTokens":12,"thoughtTokens":3,"totalTokens":57}}}
JSON
"#,
    );
    let mut report = None;
    loop {
        match next(&updates) {
            Update::Event(event) => {
                let finished = matches!(event, Event::TurnFinished { .. });
                session.apply(event);
                if finished {
                    break;
                }
            }
            Update::Spent(spent) => report = Some(spent),
            other => panic!("unexpected {other:?}"),
        }
    }
    let report = report.expect("turn usage");
    assert_eq!(report.model, "custom-id");
    assert_eq!(report.tokens.input, 15);
    assert_eq!(report.tokens.output, 12);
    assert_eq!(report.tokens.cache_read, 20);
    assert_eq!(report.tokens.cache_write, 10);
    assert_eq!(session.context().expect("context").used, 125);
    let frames = received(dir.path());
    assert_eq!(frames[2]["method"], "session/set_config_option");
    assert_eq!(
        frames[2]["params"],
        json!({"sessionId":"s","configId":"native-setting","value":"custom-id"})
    );
}

#[test]
fn setup_failure_keeps_the_prompt_unsent_and_never_replaces_a_missing_session() {
    let unsupported = r#"echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":false}}}'"#;
    let missing = r#"
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}'
recv
echo '{"jsonrpc":"2.0","id":1,"error":{"code":-32002,"message":"missing session"}}'
"#;
    let unlisted = r#"
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1}}'
recv
echo '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"s","models":{"currentModelId":"other","availableModels":[]}}}'
"#;
    let wrong_version = r#"echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":3,"info":{"name":"future","version":"1"}}}'"#;
    let ambiguous = r#"echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":2}}'"#;
    let no_sessions = r#"echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":2,"info":{"name":"mock","version":"1"},"capabilities":{}}}'"#;
    for (body, load, expected, error) in [
        (unsupported, true, vec!["initialize"], "reload"),
        (
            missing,
            true,
            vec!["initialize", "session/load"],
            "missing session",
        ),
        (
            unlisted,
            false,
            vec!["initialize", "session/new"],
            "unavailable",
        ),
        (wrong_version, false, vec!["initialize"], "version"),
        (ambiguous, false, vec!["initialize"], "version"),
        (no_sessions, false, vec!["initialize"], "session"),
    ] {
        let dir = tempdir().expect("project");
        let session = Session::new();
        let (_runtime, updates) = scripted(
            dir.path(),
            &session,
            load.then(|| SessionId::new("restore")),
            model("requested"),
            body,
        );
        let mut failed_resume = false;
        let mut message = None;
        loop {
            match next(&updates) {
                Update::Event(Event::ProcessStarted) => {}
                Update::Event(Event::ResumeFailed) => failed_resume = true,
                Update::Error(why) => message = Some(why),
                Update::Event(Event::ProcessExited { .. }) => break,
                unexpected => panic!("a rejected setup must not start a turn: {unexpected:?}"),
            }
        }
        assert_eq!(load, failed_resume);
        let message = message.expect("startup error");
        assert!(message.contains(error), "{message}");
        let frames = received(dir.path());
        let methods = frames
            .iter()
            .map(|frame| frame["method"].as_str().expect("request"))
            .collect::<Vec<_>>();
        assert_eq!(methods, expected);
    }
}

#[test]
fn tool_and_request_close_on_prompt_error_and_the_same_agent_can_retry() {
    let dir = tempdir().expect("project");
    let (runtime, updates) = fresh(
        dir.path(),
        r#"
cat <<'JSON'
{"jsonrpc":"2.0","id":"ask","method":"session/request_permission","params":{"sessionId":"session","toolCall":{"toolCallId":"a","title":"Write"},"options":[{"optionId":"ok","name":"Yes","kind":"allow_once"}]}}
{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"provider offline"}}
JSON
recv
echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
"#,
    );
    let mut session = Session::new();
    let mut pending = None;
    turn(&updates, &mut session, |event| {
        if let Event::RequestOpened { request, .. } = event {
            pending = Some(request.clone());
        }
    });
    assert_eq!(
        session.turns()[0].state,
        TurnState::Finished(Outcome::Failed {
            errors: vec!["provider offline".into()]
        })
    );
    assert_eq!(session.turns()[0].items[0].state, BlockState::Aborted);
    runtime
        .send(Command::Answer {
            request: pending.expect("opened"),
            decision: Decision::Allow { input: json!({}) },
        })
        .expect("stale answer");
    runtime
        .send(Command::Prompt("retry".into()))
        .expect("retry");
    turn(&updates, &mut session, |_| {});
    assert_eq!(
        session.turns()[1].state,
        TurnState::Finished(Outcome::Completed)
    );
    assert_eq!(received(dir.path())[3]["method"], "session/prompt");
}

#[test]
fn a_changed_tool_cannot_use_approval_for_the_old_input() {
    let script = r#"
cat <<'JSON'
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"session","update":{"sessionUpdate":"tool_call","toolCallId":"a","title":"Write","content":[{"type":"diff","path":"first","newText":"initial proposal"}]}}}
{"jsonrpc":"2.0","id":"change","method":"session/request_permission","params":{"sessionId":"session","toolCall":{"toolCallId":"a","title":"Write","rawInput":{"path":"first"}},"options":[{"optionId":"yes","kind":"allow_once","name":"Allow"}]}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"session","update":{"sessionUpdate":"tool_call_update","toolCallId":"a",CHANGE}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"session","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"changed"}}}}
JSON
recv
echo '{"jsonrpc":"2.0","id":2,"result":{"stopReason":"cancelled"}}'
"#;
    for change in [
        r#""rawInput":{"path":"second"}"#,
        r#""content":[{"type":"diff","path":"first","newText":"different proposal"}]"#,
    ] {
        let dir = tempdir().expect("project");
        let (runtime, updates) = fresh(dir.path(), &script.replace("CHANGE", change));
        let mut session = Session::new();
        let mut answer = None;
        turn(&updates, &mut session, |event| match event {
            Event::RequestOpened {
                request,
                ask: Ask::Permission {
                    input, description, ..
                },
                ..
            } => {
                assert_eq!(input["path"], "first");
                assert!(
                    description
                        .as_deref()
                        .is_some_and(|s| s.contains("initial proposal"))
                );
                answer = Some(Command::Answer {
                    request: request.clone(),
                    decision: Decision::Allow {
                        input: input.clone(),
                    },
                });
            }
            Event::BlockDelta { .. } => runtime
                .send(answer.take().expect("displayed answer"))
                .expect("send"),
            Event::Sent(Command::Answer { .. }) => {
                panic!("reported a grant for a different operation")
            }
            _ => {}
        });
        assert_eq!(
            received(dir.path())[3],
            json!({"jsonrpc":"2.0","id":"change","result":{"outcome":{"outcome":"cancelled"}}})
        );
        let ItemContent::ToolCall(tool) = &session.turns()[0].items[0].content else {
            panic!("tool")
        };
        assert!(tool.unanswered);
    }
}

#[test]
fn pictures_go_inline_only_when_the_agent_advertises_support() {
    let outside = tempdir().expect("private picture folder");
    let mut file = tempfile::NamedTempFile::new_in(outside.path()).expect("picture");
    file.write_all(b"pict").expect("picture bytes");
    let picture = Picture {
        document: None,
        file: file
            .path()
            .file_name()
            .expect("name")
            .to_str()
            .expect("UTF-8")
            .to_owned(),
        width: 1,
        height: 1,
    };
    for enabled in [false, true] {
        let dir = tempdir().expect("project");
        let mut session = Session::new();
        let body=r#"
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1,"agentCapabilities":{"promptCapabilities":{"image":ENABLED}}}}'
recv
echo '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"session"}}'
recv
echo '{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}'
recv
echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
"#.replace("ENABLED",&enabled.to_string());
        let (runtime, updates) = scripted(dir.path(), &session, None, Settings::default(), &body);
        turn(&updates, &mut session, |_| {});
        runtime
            .send(Order {
                command: Command::Prompt("describe".into()),
                suggestions: None,
                preamble: None,
                pictures: vec![picture.clone()],
                folder: outside.path().to_owned(),
            })
            .expect("queue picture");
        if enabled {
            turn(&updates, &mut session, |_| {});
            assert_eq!(session.turns()[1].pictures, std::slice::from_ref(&picture));
            assert_eq!(
                received(dir.path())[3]["params"]["prompt"],
                json!([
                    {"type":"image","mimeType":"image/png","data":"cGljdA=="},
                    {"type":"text","text":"describe"}
                ])
            );
        } else {
            assert!(matches!(next(&updates),Update::Error(error) if error.contains("pictures")));
            assert!(matches!(
                next(&updates),
                Update::Event(Event::ProcessExited { .. })
            ));
            assert_eq!(received(dir.path()).len(), 3);
        }
    }
}

#[test]
fn plan_selects_the_offered_config_after_the_model_before_prompting() {
    let dir = tempdir().unwrap();
    let mut session = Session::new();
    let (_runtime, updates) = scripted(
        dir.path(),
        &session,
        None,
        Settings {
            interaction: InteractionMode::Plan,
            ..model("large")
        },
        r#"
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1}}'
recv
echo '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"s","configOptions":[{"type":"select","category":"model","id":"engine","currentValue":"small","options":[{"value":"large"}]}]}}'
recv
echo '{"jsonrpc":"2.0","id":2,"result":{"configOptions":[{"type":"select","category":"model","id":"engine","currentValue":"large"},{"type":"select","id":"workflow","category":"collaboration_mode","currentValue":"build","options":[{"group":"modes","options":[{"value":"build"},{"value":"architect"}]}]}]}}'
recv
echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"other","update":{"sessionUpdate":"current_mode_update","currentModeId":"build"}}}'
echo '{"jsonrpc":"2.0","id":3,"result":{"configOptions":[{"type":"select","category":"model","id":"engine","currentValue":"large"},{"type":"select","id":"workflow","category":"collaboration_mode","currentValue":"architect"}]}}'
recv
echo '{"jsonrpc":"2.0","id":4,"result":{"stopReason":"end_turn"}}'
"#,
    );
    turn(&updates, &mut session, |_| {});
    let frames = received(dir.path());
    assert_eq!(frames[2]["params"]["value"], "large");
    assert_eq!(frames[3]["method"], "session/set_config_option");
    assert_eq!(
        frames[3]["params"],
        json!({"sessionId":"s", "configId":"workflow", "value":"architect"})
    );
    assert_eq!(frames[4]["method"], "session/prompt");
    assert_eq!(session.info().unwrap().model, "large");
}

#[test]
fn plan_rejects_unsupported_refused_and_contradictory_modes_without_a_prompt() {
    let config = json!({"type":"select","category":"mode","id":"policy",
        "currentValue":"build","options":[{"value":"build"},{"value":"plan"}]});
    let setup = json!({"sessionId":"s","configOptions":[config]});
    let refused = json!({"jsonrpc":"2.0","id":2,"error":{"code":-32602,"message":"refused"}});
    let unchanged = json!({"jsonrpc":"2.0","id":2,"result":{"configOptions":[config]}});
    let legacy = json!({"sessionId":"s","modes":{"currentModeId":"build",
        "availableModes":[{"id":"plan","name":"Plan"},{"id":"build","name":"Build"}]}});
    let changed = json!({"jsonrpc":"2.0","method":"session/update","params":{
        "sessionId":"s","update":{"sessionUpdate":"current_mode_update","currentModeId":"build"}}});
    for (setup, reply, error) in [
        (json!({"sessionId":"s"}), None, "did not offer"),
        (
            json!({"sessionId":"s","modes":{"currentModeId":"build","availableModes":[{"id":"build","name":"Plan"}]}}),
            None,
            "did not offer",
        ),
        (setup.clone(), Some(refused.clone()), "refused"),
        (setup, Some(unchanged), "did not confirm"),
        (
            legacy.clone(),
            Some(json!({"jsonrpc":"2.0","id":2,"result":{"currentModeId":"build"}})),
            "did not confirm",
        ),
        (legacy.clone(), Some(refused), "refused"),
        (legacy, Some(changed), "left Plan"),
    ] {
        let dir = tempdir().unwrap();
        let count = if reply.is_some() { 3 } else { 2 };
        let response = reply
            .map(|r| format!("recv\necho '{r}'"))
            .unwrap_or_default();
        let (_runtime, updates) = scripted(
            dir.path(),
            &Session::new(),
            None,
            Settings {
                interaction: InteractionMode::Plan,
                ..Settings::default()
            },
            &format!(
                r#"
echo '{{"jsonrpc":"2.0","id":0,"result":{{"protocolVersion":1}}}}'
recv
echo '{{"jsonrpc":"2.0","id":1,"result":{setup}}}'
{response}
recv
"#
            ),
        );
        assert!(matches!(
            next(&updates),
            Update::Event(Event::ProcessStarted)
        ));
        let Update::Error(message) = next(&updates) else {
            panic!("Plan mode must fail before delivery");
        };
        assert!(message.contains(error), "{message}");
        assert!(matches!(
            next(&updates),
            Update::Event(Event::ProcessExited { .. })
        ));
        let frames = received(dir.path());
        assert_eq!(frames.len(), count);
        assert!(
            frames
                .iter()
                .all(|frame| frame["method"] != "session/prompt")
        );
    }
}

#[test]
fn plan_on_resume_stops_the_session_when_the_agent_leaves_plan() {
    let dir = tempdir().unwrap();
    let mut session = Session::new();
    session.import_exchange("earlier".into(), "reply".into());
    let (_runtime, updates) = scripted(
        dir.path(),
        &session,
        Some(SessionId::new("saved")),
        Settings {
            interaction: InteractionMode::Plan,
            ..Settings::default()
        },
        r#"
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}'
recv
echo '{"jsonrpc":"2.0","id":1,"result":{"modes":{"currentModeId":"plan","availableModes":[{"id":"plan","name":"Plan"}]}}}'
recv
echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"saved","update":{"sessionUpdate":"current_mode_update","currentModeId":"build"}}}'
recv
"#,
    );
    loop {
        match next(&updates) {
            Update::Error(error) => {
                assert!(error.contains("left Plan"), "{error}");
                break;
            }
            Update::Event(Event::ProcessExited { .. } | Event::TurnFinished { .. }) => {
                panic!("lost the mode change")
            }
            _ => {}
        }
    }
    assert!(matches!(
        next(&updates),
        Update::Event(Event::ProcessExited { .. })
    ));
    let frames = received(dir.path());
    assert_eq!(frames[1]["method"], "session/load");
    assert_eq!(frames[2]["method"], "session/prompt");
    assert_eq!(frames.len(), 3);
}

#[test]
fn unsupported_modes_stop_before_the_configured_program_starts() {
    let dir = tempdir().expect("project");
    let agent = dir.path().join("opencode");
    globe_testing::script(&agent, "#!/bin/sh\n: > launched\n");
    let plan = || Settings {
        interaction: InteractionMode::Plan,
        ..Settings::default()
    };
    for (args, settings) in [
        (KIRO_ARGS, plan()),
        (globe_core::runtime::PI_RPC_ARGS, plan()),
        (globe_core::runtime::opencode::ARGUMENTS, plan()),
        (
            &[][..],
            Settings {
                effort: Some("high".into()),
                ..Settings::default()
            },
        ),
        (
            &[][..],
            Settings {
                permissions: Permissions::Bypass,
                ..Settings::default()
            },
        ),
    ] {
        let (_runtime, updates) = start_acp(
            agent.clone(),
            args.iter().map(|s| (*s).to_owned()).collect(),
            Workspace::Project(dir.path().into())
                .check()
                .expect("project"),
            &Session::new(),
            None,
            settings,
            Box::new(|_| Ok(())),
        );
        assert!(
            matches!(next(&updates),Update::Error(error) if error.contains("provider-managed"))
        );
        assert!(matches!(
            next(&updates),
            Update::Event(Event::ProcessExited { .. })
        ));
    }
    assert!(!dir.path().join("launched").exists());
}

#[test]
#[ignore = "requires T3_NODE with TypeScript support and the offline T3_REPLAY_AGENT"]
fn t3_replay_default_shows_the_proposed_edit_before_approval() {
    let dir = tempdir().expect("project");
    let mut session = Session::new();
    let (runtime, updates) = replay(dir.path(), &session, "");
    runtime
        .send(Command::Prompt("showcase".into()))
        .expect("prompt");
    let mut approvals = 0;
    turn(&updates, &mut session, |event| {
        if let Event::RequestOpened {
            request,
            ask: Ask::Permission {
                input, description, ..
            },
            ..
        } = event
        {
            approvals += 1;
            assert!(
                input["path"]
                    .as_str()
                    .is_some_and(|s| s.ends_with("src/math.ts"))
            );
            let diff = description.as_deref().expect("proposed content");
            assert!(diff.contains("export function sum"));
            assert!(diff.contains("export function clamp"));
            runtime
                .send(Command::Answer {
                    request: request.clone(),
                    decision: Decision::Allow {
                        input: input.clone(),
                    },
                })
                .expect("approve");
        }
    });
    assert_eq!(approvals, 1);
    assert_eq!(session.info().expect("session").model, "showcase");
    let current = &session.turns()[0];
    assert_eq!(current.state, TurnState::Finished(Outcome::Completed));
    assert!(
        matches!(&current.items[0].content,ItemContent::Thinking(text) if text.contains("manifest"))
    );
    let completed = current.items.iter().filter(|item| match &item.content {
        ItemContent::ToolCall(tool) => tool.result.as_ref().is_some_and(|r| !r.is_error),
        _ => false,
    });
    assert_eq!(completed.count(), 3);
    let last = &current.items.last().expect("final reply").content;
    assert!(matches!(last, ItemContent::Text(text) if text.contains("## Done")));
}

#[test]
fn private_folders_reach_checks_sign_in_and_launches_of_acp_agents_only() {
    let dir = tempdir().expect("project");
    let profile = tempdir().expect("profile");
    let home = profile.path().join("agents").join("work");
    let log = r#"printf '%s|%s|%s|%s|%s\n' "${XDG_CONFIG_HOME-}" "${XDG_DATA_HOME-}" "${XDG_STATE_HOME-}" "${XDG_CACHE_HOME-}" "${HOME-}" >> "$(dirname "$0")/seen""#;
    let check_script = format!(
        r#"#!/bin/sh
set -eu
{log}
IFS= read -r msg
echo '{{"jsonrpc":"2.0","id":0,"result":{{"protocolVersion":1,"authMethods":[{{"id":"login","name":"Account"}}]}}}}'
IFS= read -r msg
echo '{{"jsonrpc":"2.0","id":1,"result":{{}}}}'
IFS= read -r msg
"#
    );
    let program = dir.path().join("assistant");
    globe_testing::script(&program, &check_script);
    let seen = || -> Vec<String> {
        fs::read_to_string(dir.path().join("seen"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    };
    let private = format!(
        "{0}/config|{0}/data|{0}/state|{0}/cache|{1}",
        home.display(),
        std::env::var("HOME").unwrap_or_default()
    );

    let report = block_on(acp::check(
        &program,
        &[],
        Some(home.as_path()),
        acp::Check::Status,
    ))
    .unwrap();
    let method = report.methods[0].clone();
    block_on(acp::check(
        &program,
        &[],
        Some(home.as_path()),
        acp::Check::SignIn(method),
    ))
    .unwrap();
    block_on(acp::check(&program, &[], None, acp::Check::Status)).unwrap();
    let lines = seen();
    assert_eq!(lines[..2], [private.clone(), private.clone()]);
    assert!(!lines[2].contains(home.to_str().unwrap()), "{}", lines[2]);
    for folder in ["config", "data", "state", "cache"] {
        assert!(home.join(folder).is_dir(), "{folder}");
    }

    let mut session = Session::new();
    let (_runtime, updates) = scripted_command(
        dir.path(),
        &session,
        None,
        Settings {
            config_home: Some(home.clone()),
            ..Settings::default()
        },
        &[],
        &format!(
            r#"
{log}
echo '{{"jsonrpc":"2.0","id":0,"result":{{"protocolVersion":1}}}}'
recv
echo '{{"jsonrpc":"2.0","id":1,"result":{{"sessionId":"s"}}}}'
recv
echo '{{"jsonrpc":"2.0","id":2,"result":{{"stopReason":"end_turn"}}}}'
"#
        ),
    );
    turn(&updates, &mut session, |_| {});
    assert_eq!(seen()[3], private);

    let opencode = dir.path().join("opencode");
    globe_testing::script(&opencode, &check_script);
    let elsewhere = profile.path().join("agents").join("other");
    for (executable, args) in [
        (&program, globe_core::runtime::PI_RPC_ARGS),
        (&opencode, globe_core::runtime::opencode::ARGUMENTS),
    ] {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        let error = block_on(acp::check(
            executable,
            &args,
            Some(elsewhere.as_path()),
            acp::Check::Status,
        ))
        .err()
        .expect("refused before starting");
        assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
    }
    assert_eq!(seen().len(), 4, "Pi and OpenCode 2 never started");
    assert!(!elsewhere.exists());
}
