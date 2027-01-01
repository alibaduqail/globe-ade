use super::*;
use serde_json::json;

const INSPECT: &str = r#"{
    "name":"inspect","version":1,"steps":[
        {"kind":"agent","name":"check","provider":"claude",
         "brief":"Inspect {{input.name}}. Reply as JSON with count and ready.",
         "returns":{"count":"integer","ready":"boolean"}},
        {"kind":"step","name":"summary","value":"{{steps.check.count}} fixes"}
    ]
}"#;

pub(super) fn scripted(text: &str) -> String {
    let mut sent = false;
    TEXT.lines()
        .map(|line| {
            let mut event: Value = serde_json::from_str(line).unwrap();
            let msg = &mut event["msg"];
            match msg["type"].as_str() {
                Some("stream_event") if msg["event"]["type"] == "content_block_delta" => {
                    msg["event"]["delta"]["text"] = json!(if sent { "" } else { text });
                    sent = true;
                }
                Some("assistant") => msg["message"]["content"][0]["text"] = json!(text),
                Some("result") => msg["result"] = json!(text),
                _ => {}
            }
            event.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_structured_reply_is_checked_on_the_original_turn_before_continuing() {
    let mut host = Host::new(&scripted(r#"{"count":3,"ready":true}"#));
    host.request(define(INSPECT));
    let id = host.engine.spaces()[0].id();
    host.request(start("inspect", "once", Some(id)));
    host.launch(ThreadState::Done);
    host.restart();
    let run = host.advance();
    assert_eq!(run.status, Status::Completed, "{run:?}");
    assert_eq!(run.result, Some(json!("3 fixes")));
    host.restart();
    let detail = host
        .request(Action::Show { run_id: run.run_id })
        .detail
        .unwrap();
    assert_eq!(
        detail.steps[0].result,
        Some(json!({"count":3,"ready":true}))
    );
    assert_eq!(host.received().matches("Inspect Globe").count(), 1);
}

#[test]
fn a_t3_agent_uses_the_supervised_project_thread_and_journals_a_typed_reply_once() {
    let mut host = Host::new(&scripted(r#"{"count":3,"ready":true}"#));
    host.request(define(
        r#"const { workflow, agent, title, stop } = T3;
        workflow("inspect", {version: 1, payload: Schema.Struct({name: Schema.String})},
          Effect.fn(function* (item) {
            const review = yield* agent("check", {
              brief: `Inspect ${item.name}. Reply as JSON with count and ready.`,
              returns: Schema.Struct({count: Schema.Number, ready: Schema.Boolean}),
              timeout: "5 minutes"
            });
            if (!review.value.ready) return yield* stop("not ready");
            yield* title(`Found ${review.value.count} fixes`);
            return {fixes:review.value.count};
          }));"#,
    ));
    let id = host.engine.spaces()[0].id();
    host.request(start("inspect", "once", Some(id)));
    let thread = host.launch(ThreadState::Done);
    assert_eq!(thread.read(|t| t.record().permissions), Permissions::Manual);
    host.restart();
    let run = host.advance();
    assert_eq!(run.status, Status::Completed, "{run:?}");
    assert_eq!(run.title, "Found 3 fixes");
    assert_eq!(run.result, Some(json!({"fixes":3})));
    assert_eq!(run.progress.done, 1);
    host.restart();
    assert_eq!(host.advance().result, run.result);
    assert_eq!(host.received().matches("Inspect Globe").count(), 1);
}

#[test]
fn malformed_or_undeclared_agent_data_never_becomes_a_step_output() {
    for text in [
        r#"{"count":"3","ready":true}"#,
        r#"{"count":3}"#,
        r#"{"count":3,"ready":true,"unreviewed":"more"}"#,
        r#"{"count":3,"count":0,"ready":true}"#,
        "not JSON",
    ] {
        let mut host = Host::new(&scripted(text));
        host.request(define(INSPECT));
        let id = host.engine.spaces()[0].id();
        host.request(start("inspect", "once", Some(id)));
        host.launch(ThreadState::Done);
        let run = host.advance();
        assert_eq!(run.status, Status::Paused, "{text}");
        assert!(run.detail.as_deref().unwrap().contains("JSON"));
        assert!(!run.uncertain);
        assert_eq!(run.progress.done, 0);
        host.restart();
        assert_eq!(host.advance().status, Status::Paused);
        assert_eq!(host.received().matches("Inspect Globe").count(), 1);
        assert_eq!(
            host.request(run.change(Change::Retry)).runs[0].status,
            Status::Running
        );
        assert_eq!(host.threads().len(), 1);
    }
}

#[test]
fn invalid_schemas_and_wrong_field_references_fail_before_an_agent_can_start() {
    for bad in [
        INSPECT.replace("integer", "code"),
        INSPECT.replace("steps.check.count", "steps.check.unlisted"),
        INSPECT.replace("steps.check.count", "steps.check.count.invalid"),
        INSPECT.replace(r#"{"count":"integer","ready":"boolean"}"#, "{}"),
        INSPECT.replace(
            r#""count":"integer""#,
            r#""count":"number","count":"integer""#,
        ),
    ] {
        assert!(Definition::parse(&bad).is_err(), "{bad}");
    }
}
