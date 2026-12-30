//! The provider starts one private stdio server. Each call goes back to the
//! process that owns the live thread and rechecks its current permissions.
mod catalog;

use globe_engine::{
    board::{self, Agent, TaskId, Who},
    engine::cli::{Command, Reply, Tool},
};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    io::{self, BufRead, Read, Write},
    path::Path,
    process::ExitCode,
};
use uuid::Uuid;

const FRAME: usize = 4 << 20;
const TEXT: usize = 1 << 20;

pub(super) fn run(args: &[OsString]) -> ExitCode {
    let [flag, thread, folder, data] = args else {
        return ExitCode::FAILURE;
    };
    let Some(thread) = thread.to_str().filter(|s| Uuid::try_parse(s).is_ok()) else {
        return ExitCode::FAILURE;
    };
    let Ok(key) = std::env::var("GLOBE_SESSION") else {
        return ExitCode::FAILURE;
    };
    let data = Path::new(data);
    if flag != "--thread"
        || folder != "--data"
        || !data.is_absolute()
        || Uuid::try_parse(&key).is_err()
    {
        return ExitCode::FAILURE;
    }
    let handle = |tool| {
        let stream = globe_host::connect(data).map_err(|_| "The Globe ADE host is offline.")?;
        Command::Agent {
            thread: thread.to_owned(),
            key: key.clone(),
            tool: Box::new(tool),
        }
        .request(stream, globe_host::build_id())
    };
    let board = match std::env::var("GLOBE_BOARD") {
        Ok(role) => match role_tools(&role) {
            Some(tools) => Some(tools),
            None => return ExitCode::FAILURE,
        },
        Err(std::env::VarError::NotPresent) => None,
        Err(_) => return ExitCode::FAILURE,
    };
    match serve(
        io::stdin().lock(),
        io::stdout().lock(),
        board.as_ref(),
        handle,
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

struct BoardClient {
    tools: Value,
    // A provider can reconnect during a turn and restart its JSON-RPC counter.
    connection: Uuid,
}

// This hint selects a schema only. The live host supplies the real identity,
// project and task for every call from the provider.
fn role_tools(role: &str) -> Option<BoardClient> {
    let agent = match role {
        "main" => Agent::Main,
        "worker" => Agent::Task(TaskId(0)),
        _ => return None,
    };
    Some(BoardClient {
        tools: board::tools(Who::Agent(agent)),
        connection: Uuid::new_v4(),
    })
}

fn serve(
    input: impl BufRead,
    out: impl Write,
    board: Option<&BoardClient>,
    mut call: impl FnMut(Tool) -> Result<Reply, String>,
) -> io::Result<()> {
    let mut initialized = false;
    frames(input, out, |request, out| {
        if let Some(answer) = respond(request, &mut initialized, board, &mut call) {
            write_reply(out, &answer)?;
        }
        Ok(())
    })
}

pub(super) fn gateway() -> ExitCode {
    let Some(mut bridge) = globe_engine::mcp_gateway::Stdio::open() else {
        return ExitCode::FAILURE;
    };
    let result = frames(io::stdin().lock(), io::stdout().lock(), |request, out| {
        if let Some(messages) = bridge.forward(&request) {
            return out.write_all(&messages);
        }
        if request["method"].is_string()
            && let Some(id) = request.get("id").filter(|i| i.is_number() || i.is_string())
        {
            write_reply(
                out,
                &error(id.clone(), -32000, "The MCP server is unavailable."),
            )?;
        }
        Err(io::ErrorKind::ConnectionAborted.into())
    });
    if result.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn write_reply(out: &mut dyn Write, answer: &Value) -> io::Result<()> {
    serde_json::to_writer(&mut *out, answer)?;
    out.write_all(b"\n")
}

fn frames(
    mut input: impl BufRead,
    mut out: impl Write,
    mut handle: impl FnMut(Value, &mut dyn Write) -> io::Result<()>,
) -> io::Result<()> {
    let mut line = Vec::new();
    loop {
        line.clear();
        if input
            .by_ref()
            .take(FRAME as u64 + 1)
            .read_until(b'\n', &mut line)?
            == 0
        {
            return Ok(());
        }
        if line.len() > FRAME {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "MCP frame too large",
            ));
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let result = match serde_json::from_slice(&line) {
            Ok(request) => handle(request, &mut out),
            Err(_) => write_reply(&mut out, &error(Value::Null, -32700, "Invalid JSON")),
        };
        out.flush()?;
        result?;
    }
}

fn error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

fn respond(
    request: Value,
    initialized: &mut bool,
    board: Option<&BoardClient>,
    call: &mut impl FnMut(Tool) -> Result<Reply, String>,
) -> Option<Value> {
    let id = request.get("id").cloned();
    let method = request.get("method").and_then(Value::as_str);
    if request["jsonrpc"] != "2.0"
        || method.is_none()
        || id
            .as_ref()
            .is_some_and(|id| !id.is_string() && !id.is_number())
    {
        return Some(error(Value::Null, -32600, "Invalid request"));
    }
    // Notifications have no response and can never trigger a mutation.
    let id = id?;
    let params = &request["params"];
    let result = match method? {
        "initialize" => {
            let protocol = params["protocolVersion"]
                .as_str()
                .filter(|version| {
                    matches!(
                        *version,
                        "2024-11-05" | "2025-03-26" | "2025-06-18" | "2025-11-25"
                    )
                })
                .unwrap_or("2025-11-25");
            *initialized = true;
            json!({"protocolVersion":protocol, "capabilities":{"tools":{}},
                "serverInfo":{"name":"globe","version":env!("CARGO_PKG_VERSION")}})
        }
        "ping" => json!({}),
        _ if !*initialized => return Some(error(id, -32002, "Initialize the server first")),
        "tools/list" => match board {
            Some(client) => json!({"tools":client.tools}),
            None => {
                let mut tools = catalog::tools();
                if !matches!(call(Tool::SessionFeatures {}), Ok(Reply::Tool(features)) if features["threadGroupsEnabled"] == true)
                {
                    tools.retain(|tool| tool["name"] != "t3_thread_group");
                }
                json!({"tools":tools})
            }
        },
        "tools/call" => {
            let Some(name) = params["name"].as_str() else {
                return Some(error(id, -32602, "Missing tool name"));
            };
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let tool = match board {
                Some(client) => client
                    .tools
                    .as_array()?
                    .iter()
                    .any(|t| t["name"] == name)
                    .then(|| Tool::Board {
                        name: name.into(),
                        arguments: args,
                        request_id: format!("{}:{id}", client.connection),
                    }),
                None if name == "board" => None,
                None => invocation(name, args),
            };
            let Some(tool) = tool else {
                return Some(error(
                    id,
                    -32602,
                    "Unknown tool or invalid arguments. See tools/list.",
                ));
            };
            let result = call(tool).and_then(|reply| match reply {
                Reply::Tool(value) if name == "device_screenshot" => {
                    catalog::devices::screenshot_result(value)
                }
                other => content(other).map(|content| json!({"content":content})),
            });
            result.unwrap_or_else(
                |message| json!({"isError":true,"content":[{"type":"text","text":message}]}),
            )
        }
        _ => return Some(error(id, -32601, "Method not found")),
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

fn invocation(name: &str, mut args: Value) -> Option<Tool> {
    args.as_object()?;
    if let Some(kind) = name.strip_prefix("preview_") {
        let fields = args.as_object_mut()?;
        if fields
            .insert("kind".into(), Value::String(kind.to_owned()))
            .is_some()
        {
            return None;
        }
        let (action, tab_id) = globe_engine::engine::cli::browser::Action::parse(args).ok()?;
        return Some(Tool::Preview {
            action: Box::new(action),
            tab_id,
        });
    }
    if matches!(name, "preview" | "session_features") {
        return None;
    }
    serde_json::from_value(json!({"name":name,"arguments":args})).ok()
}

fn content(reply: Reply) -> Result<Vec<Value>, String> {
    let mut blocks = Vec::new();
    let value = match reply {
        Reply::Tool(mut value) => {
            if let Some(object) = value.as_object_mut()
                && let Some(png) = object.remove("png").filter(Value::is_string)
            {
                blocks.push(json!({"type":"image","mimeType":"image/png","data":png}));
                if object.is_empty() {
                    return Ok(blocks);
                }
            }
            value
        }
        Reply::Changed(receipt) => {
            json!({"taskId":receipt.thread_id,"threadId":receipt.thread_id,"delivery":receipt.delivery})
        }
        Reply::Threads(threads) => json!({"tasks":threads}),
        Reply::Show(detail) => {
            json!({"taskId":detail.thread.thread_id,"threadId":detail.thread.thread_id,"runId":detail.thread.latest_run_id,
            "status":detail.thread.status,"thread":detail.thread,"messages":detail.messages,"error":detail.error})
        }
        Reply::Finished(result) => json!(result),
        _ => return Err("Unexpected agent tool reply.".into()),
    };
    let text = match value {
        Value::String(text) => text,
        value => value.to_string(),
    };
    if text.len() > TEXT {
        return Err("The result is too large. Ask for fewer messages.".into());
    }
    blocks.push(json!({"type":"text","text":text}));
    Ok(blocks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reconnected_board_client_can_restart_its_rpc_counter() {
        let request = |id| {
            json!({
                "jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"board_post"}
            })
        };
        let mut ids = Vec::new();
        for _ in 0..2 {
            let tools = role_tools("main").unwrap();
            for id in [json!(1), json!(1), json!("1")] {
                let answer = respond(request(id.clone()), &mut true, Some(&tools), &mut |tool| {
                    let Tool::Board { request_id, .. } = tool else {
                        panic!("missing board tool")
                    };
                    ids.push(request_id);
                    Ok(Reply::Tool(json!("posted")))
                })
                .unwrap();
                assert_eq!(answer["id"], id);
            }
        }
        assert_eq!(ids[0], ids[1]);
        assert_ne!(ids[0], ids[2]);
        assert_ne!(ids[0], ids[3]);
    }

    #[test]
    fn board_sessions_offer_only_their_own_tools_and_preserve_the_rpc_id() {
        for (role, expected) in [
            (
                "main",
                &[
                    "board_read",
                    "board_post",
                    "task_assign",
                    "task_review",
                    "ask_user",
                ][..],
            ),
            ("worker", &["board_read", "board_post", "task_report"][..]),
        ] {
            let list = role_tools(role).unwrap();
            let mut seen = Vec::new();
            let mut handle = |tool| {
                let Tool::Board {
                    name,
                    arguments,
                    request_id,
                } = tool
                else {
                    panic!("ordinary agent tool reached the board")
                };
                assert_eq!(arguments, json!({}));
                assert_eq!(request_id, format!("{}:42", list.connection));
                seen.push(name);
                Ok(Reply::Tool(Value::String("on the board".into())))
            };
            let request = |name| {
                json!({
                    "jsonrpc":"2.0","id":42,"method":"tools/call","params":{"name":name}
                })
            };
            let listed = respond(
                json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
                &mut true,
                Some(&list),
                &mut handle,
            )
            .unwrap();
            let tools = listed["result"]["tools"].as_array().unwrap();
            assert_eq!(tools.len(), expected.len());
            for name in expected {
                assert!(tools.iter().any(|tool| tool["name"] == *name));
                let answer = respond(request(*name), &mut true, Some(&list), &mut handle).unwrap();
                assert_eq!(answer["result"]["content"][0]["text"], "on the board");
            }
            for name in [
                "board",
                "delegate_task",
                "t3_thread_read",
                "schedule_task",
                if role == "main" {
                    "task_report"
                } else {
                    "task_assign"
                },
            ] {
                let rejected = respond(request(name), &mut true, Some(&list), &mut handle).unwrap();
                assert_eq!(rejected["error"]["code"], -32602);
            }
            assert_eq!(seen, expected);
        }
        let disguised = json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{
            "name":"board","arguments":{"name":"board_read","arguments":{},"requestId":"anything"}
        }});
        let rejected = respond(disguised, &mut true, None, &mut |_| panic!("forbidden")).unwrap();
        assert_eq!(rejected["error"]["code"], -32602);
    }

    #[test]
    fn the_stdio_session_negotiates_and_validates_before_forwarding_a_tool() {
        let input = br#"{"jsonrpc":"2.0","id":0,"method":"tools/list"}
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","method":"tools/call","params":{"name":"task_cancel","arguments":{"taskId":"child"}}}
{"jsonrpc":"2.0","id":2,"method":"tools/list"}
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"delegate_task","arguments":{"task":"do it","runtimeMode":"full-access"}}}
{"jsonrpc":"2.0","id":"read","method":"tools/call","params":{"name":"t3_thread_read","arguments":{"threadId":"child","limit":1}}}
garbage
{"jsonrpc":"2.0","id":4,"method":"ping"}
"#;
        let mut called = 0;
        let mut out = Vec::new();
        serve(input.as_slice(), &mut out, None, |tool| {
            if matches!(tool, Tool::SessionFeatures {}) {
                return Ok(Reply::Tool(json!({"threadGroupsEnabled":false})));
            }
            assert!(
                matches!(tool, Tool::T3ThreadRead(_))
                    && serde_json::to_value(&tool).unwrap()["arguments"]["threadId"] == "child"
                    && serde_json::to_value(&tool).unwrap()["arguments"]["limit"] == 1
            );
            called += 1;
            Err("Denied".into())
        })
        .unwrap();
        assert_eq!(called, 1);
        let responses: Vec<Value> = serde_json::Deserializer::from_slice(&out)
            .into_iter()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(responses.len(), 7);
        assert_eq!(responses[0]["error"]["code"], -32002);
        assert_eq!(responses[1]["result"]["protocolVersion"], "2025-06-18");
        assert!(
            responses[2]["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["name"] == "delegate_task")
        );
        assert!(
            responses[2]["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .all(|tool| tool["name"] != "t3_thread_group")
        );
        assert!(invocation("session_features", json!({})).is_none());
        assert_eq!(responses[3]["error"]["code"], -32602);
        assert_eq!(responses[4]["id"], "read");
        assert_eq!(responses[4]["result"]["isError"], true);
        assert_eq!(responses[5]["error"]["code"], -32700);
        assert_eq!(responses[6]["result"], json!({}));
    }

    #[test]
    fn a_visual_preview_returns_an_image_and_measurements_without_repeating_the_image() {
        let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
            "name":"html_preview","arguments":{"html":"<div>Chart</div>","width":390,"appearance":"dark"}}});
        let answer = respond(request, &mut true, None, &mut |tool| {
            assert!(matches!(
                tool,
                Tool::HtmlPreview {
                    width: Some(390),
                    ..
                }
            ));
            Ok(Reply::Tool(
                json!({"png":"AQID","contentHeight":200,"text":"Chart"}),
            ))
        })
        .unwrap();
        let blocks = &answer["result"]["content"];
        assert_eq!(
            blocks[0],
            json!({"type":"image","mimeType":"image/png","data":"AQID"})
        );
        assert_eq!(
            serde_json::from_str::<Value>(blocks[1]["text"].as_str().unwrap()).unwrap(),
            json!({"contentHeight":200,"text":"Chart"})
        );
    }

    #[test]
    fn private_requests_accept_field_descriptions_and_never_echo_unexpected_values() {
        for (name, arguments) in [
            (
                "request_secret",
                json!({"label":"Pair","reason":"Device","value":"secret-sentinel"}),
            ),
            (
                "request_secret",
                json!({"label":"Pair","reason":"Device","fields":[{"name":"a","label":"Code","value":"secret-sentinel"}]}),
            ),
            (
                "device_pair",
                json!({"secretRef":"opaque","address":"secret-sentinel"}),
            ),
        ] {
            let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":arguments}});
            let response = respond(request, &mut true, None, &mut |_| {
                panic!("malformed private request")
            })
            .unwrap();
            assert_eq!(response["error"]["code"], -32602);
            assert!(!response.to_string().contains("secret-sentinel"));
        }
        let tools = catalog::tools();
        for name in ["request_secret", "device_pair"] {
            assert!(tools.iter().any(|t| t["name"] == name));
        }
    }

    #[test]
    fn browser_tools_bind_the_action_to_the_tool_name_and_validate_tab_references() {
        let tab = Uuid::new_v4().to_string();
        let valid = invocation(
            "preview_act",
            json!({"action":"press","key":"Enter","tabId":tab}),
        );
        assert!(matches!(valid, Some(Tool::Preview {tab_id: Some(id),..}) if id == tab));
        assert!(matches!(
            invocation("t3_preview_list", json!({"cursor":1,"limit":2})),
            Some(Tool::T3PreviewList { cursor: Some(1), limit: Some(n) }) if n.get() == 2
        ));
        assert!(matches!(
            invocation("t3_preview_close", json!({"tabId":tab})),
            Some(Tool::T3PreviewClose {tab_id}) if tab_id.to_string() == tab
        ));
        assert!(matches!(
            invocation("preview_evaluate", json!({"tabId":tab,"expression":"document.title"})),
            Some(Tool::Preview {tab_id: Some(id), ..}) if id == tab
        ));
        for (name, args) in [
            ("preview_evaluate", json!({"expression":"document.title"})),
            (
                "preview_evaluate",
                json!({"tabId":tab,"expression":"1","approved":true}),
            ),
            ("t3_preview_close", json!({})),
            ("t3_preview_close", json!({"tabId":"bad"})),
            ("t3_preview_close", json!({"tabId":tab,"kind":"back"})),
            ("t3_preview_list", json!({"threadId":"another"})),
            ("t3_preview_list", json!({"limit":0})),
            ("t3_preview_list", json!({"cursor":-1})),
            ("preview_status", json!({"kind":"reload"})),
            ("preview_open", json!({"url":"file:///etc/hosts"})),
            (
                "preview_act",
                json!({"action":"execute","text":"irrelevant"}),
            ),
            ("preview_snapshot", json!({"tabId":"invalid"})),
            (
                "preview_resize",
                json!({"mode":"freeform","width":0,"height":500}),
            ),
            ("preview", json!({"action":{"kind":"reload"}})),
        ] {
            assert!(invocation(name, args).is_none(), "{name}");
        }
    }

    #[test]
    fn oversized_frames_stop_before_any_command_is_sent() {
        let input = vec![b' '; FRAME + 2];
        let result = serve(input.as_slice(), Vec::new(), None, |_| {
            panic!("not a command")
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
    }
}
