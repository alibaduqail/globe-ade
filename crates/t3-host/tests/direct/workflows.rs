use super::{
    Access, Fixture, Ipv4Addr, Listener, Options, TcpStream, WAIT, outside, token, token_digest,
};
use async_tungstenite::tungstenite::{Message, client, client::IntoClientRequest};
use globe_engine::engine::cli::workflows::Action;
use serde_json::{Value, json};

// Each call reconnects. Project visibility and grant-local drafts must survive
// reconnects without leaking to the next credential issued on this listener.
fn invoke(listener: &Listener, secret: &str, project: &str, command: Value) -> Value {
    let tcp = TcpStream::connect((Ipv4Addr::LOCALHOST, listener.port())).unwrap();
    tcp.set_read_timeout(Some(WAIT)).unwrap();
    let mut request = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2",
        listener.port()
    )
    .into_client_request()
    .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {secret}").parse().unwrap());
    let (mut ws, _) = client(request, tcp).unwrap();
    let mut body = json!({"projectId":project});
    let name = if command.is_null() {
        "orbit.workflows.capabilities"
    } else {
        body["request"] = command;
        "orbit.workflows.run"
    };
    ws.send(Message::text(
        json!({"_tag":"Request","id":"workflow","tag":name,"payload":body}).to_string(),
    ))
    .unwrap();
    let response: Value = serde_json::from_slice(&ws.read().unwrap().into_data()).unwrap();
    assert_eq!(response["requestId"], "workflow");
    assert!(!response.to_string().contains("private input"));
    response["exit"].clone()
}

#[test]
fn paired_workflow_grants_are_project_scoped_and_drafts_stay_private() {
    let f = Fixture::new();
    let local = outside::managed_workflows(&f);
    local(Action::Define {
        source: json!({"name":"checks","version":1,
        "steps":[{"kind":"wait","name":"ack"}]})
        .to_string(),
    });
    let access = Access {
        operate: true,
        workflows: true,
        ..Access::default()
    };
    let server = Listener::start_on(
        f.engine.clone(),
        Options {
            project_id: f.shown.id(),
            access,
            token_digest: token_digest(&token()).unwrap(),
        },
        t3_host::Endpoint::Local.prepare().unwrap(),
    )
    .unwrap();
    let issue = |access| server.issue_session(access, 60).unwrap().token;
    let first = issue(access);
    let second = issue(access);
    let read = issue(Access {
        operate: false,
        ..access
    });
    let chat = issue(Access {
        workflows: false,
        ..access
    });
    let send = |who: &str, what| invoke(&server, who, &f.shown.id(), what);
    let caps = |who: &str| send(who, Value::Null)["value"].clone();
    assert_eq!(
        caps(&first),
        json!({"read":true,"control":true,"start":true,"drafts":true})
    );
    assert_eq!(
        caps(&read),
        json!({"read":true,"control":false,"start":false,"drafts":false})
    );
    assert_eq!(caps(&chat)["read"], false);
    let list = json!({"action":"list","limit":5});
    let start = json!({"action":"start","workflow":"checks","idempotencyKey":"once"});
    assert_eq!(
        invoke(&server, &first, &f.hidden.id(), list.clone())["_tag"],
        "Failure"
    );
    assert_eq!(send(&chat, list.clone())["_tag"], "Failure");
    assert_eq!(send(&read, start.clone())["_tag"], "Failure");
    assert_eq!(
        send(&read, json!({"action":"list","limit":501}))["_tag"],
        "Failure"
    );
    let started = send(&first, start.clone());
    assert_eq!(started["value"]["run"]["status"], "waiting", "{started}");
    assert_eq!(send(&first, start), started);
    let rows = send(&read, list);
    assert_eq!(rows["value"]["runs"].as_array().unwrap().len(), 1);
    let run = &started["value"]["run"]["runId"];
    assert_eq!(rows["value"]["runs"][0]["runId"], *run);
    let signal = json!({"action":"signal","runId":run,"wait":"ack","value":"private input","signalId":"phone-1"});
    assert_eq!(send(&read, signal.clone())["_tag"], "Failure");
    assert_eq!(send(&first, signal)["value"]["delivery"], "delivered");
    assert_eq!(
        send(&read, json!({"action":"read","runId":run}))["value"]["run"]["status"],
        "completed"
    );

    let source =
        json!({"name":"tiny","version":1,"steps":[{"kind":"step","name":"done","value":"ok"}]});
    let define = json!({"action":"define","clientRequestId":"make-1","source":source.to_string()});
    let get = json!({"action":"get","workflow":"tiny","version":1});
    assert_eq!(send(&read, define.clone())["_tag"], "Failure");
    assert_eq!(send(&first, define)["value"]["definition"]["name"], "tiny");
    assert_eq!(send(&first, get.clone())["_tag"], "Success");
    assert_eq!(send(&second, get.clone())["_tag"], "Failure");
    let run =
        json!({"action":"startDraft","workflow":"tiny","version":1,"clientRequestId":"run-1"});
    let done = send(&first, run.clone());
    assert_eq!(done["value"]["run"]["result"], "ok");
    assert_eq!(send(&first, run), done);
    assert_eq!(
        send(
            &first,
            json!({"action":"delete","workflow":"tiny","version":1})
        )["value"]["deleted"],
        true
    );
    assert_eq!(send(&first, get)["_tag"], "Failure");
    assert_eq!(local(Action::List).runs.len(), 1);
}
