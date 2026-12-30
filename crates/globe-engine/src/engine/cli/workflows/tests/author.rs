use super::*;
use globe_core::git::Stop;
use serde_json::json;

#[test]
fn outside_workflow_drafts_are_private_and_replay_exactly_after_removal() {
    let mut host = Host::new(TEXT);
    host.restart_managed();
    let project = host.engine.spaces().remove(0);
    let writer = Uuid::new_v4();
    let drafts = ProjectDrafts::default();
    let call = |drafts: &ProjectDrafts, writer, args| {
        host.engine.author_project_workflow(
            &project,
            writer,
            drafts,
            serde_json::from_value(args).unwrap(),
            &Stop::default(),
        )
    };
    let own = |args| call(&drafts, writer, args);
    let source =
        r#"{"name":"tiny","version":1,"steps":[{"kind":"step","name":"done","value":"ready"}]}"#;
    let create = json!({"action":"define","clientRequestId":"make","source":source});
    let get = json!({"action":"get","workflow":"tiny","version":1});
    let run = json!({"action":"startDraft","workflow":"tiny","version":1,"clientRequestId":"run"});
    let delete = json!({"action":"delete","workflow":"tiny","version":1});
    let metadata = json!({"definition":{"name":"tiny","version":1,"steps":1}});
    assert_eq!(own(create.clone()).unwrap(), metadata);
    assert_eq!(own(get.clone()).unwrap(), metadata);
    assert!(
        own(json!({"action":"define","clientRequestId":"make","source":format!("{source} ")}))
            .is_err()
    );
    assert!(own(json!({"action":"define","clientRequestId":"other","source":source})).is_err());
    assert!(own(json!({"action":"delete","workflow":"tiny","version":2})).is_err());
    for action in [&get, &run, &delete] {
        assert!(call(&drafts, Uuid::new_v4(), action.clone()).is_err());
        assert!(call(&ProjectDrafts::default(), writer, action.clone()).is_err());
    }
    assert!(host.request(Action::List).workflows.is_empty());
    assert!(request(&host.engine, start("tiny", "once", None)).is_err());
    let normal = json!({"action":"start","workflow":"tiny","idempotencyKey":"once"});
    assert!(
        host.engine
            .control_project_workflow(
                &project,
                serde_json::from_value(normal.clone()).unwrap(),
                &Stop::default()
            )
            .is_err()
    );
    assert!(agents::call(&host, &Uuid::new_v4().to_string(), normal, |_| Ok(())).is_err());
    let parent = r#"{"name":"caller","version":1,"steps":[{"kind":"invoke","name":"go","workflow":"tiny","version":1}]}"#;
    assert!(request(&host.engine, define(parent)).is_err());
    host.request(define(&source.replace("ready", "desktop")));
    let other = Uuid::new_v4();
    let separate = ProjectDrafts::default();
    assert!(call(&separate, other, get.clone()).is_err());
    let mut theirs = create.clone();
    theirs["source"] = json!(source.replace("ready", "theirs"));
    call(&separate, other, theirs).unwrap();
    let receipt = own(run.clone()).unwrap();
    assert_eq!(receipt["run"]["status"], "completed");
    assert_eq!(receipt["run"]["result"], "ready");
    assert!(receipt["run"]["runId"].is_string());
    assert!(
        own(json!({"action":"startDraft","workflow":"tiny","version":2,"clientRequestId":"run"}))
            .is_err()
    );
    assert_eq!(own(delete.clone()).unwrap(), json!({"deleted":true}));
    assert_eq!(own(delete).unwrap(), json!({"deleted":true}));
    assert_eq!(own(create).unwrap(), metadata);
    assert!(own(get).is_err());
    assert!(own(json!({"action":"define","clientRequestId":"new","source":source})).is_err());
    assert_eq!(own(run.clone()).unwrap(), receipt);
    assert!(
        own(json!({"action":"startDraft","workflow":"tiny","version":1,"clientRequestId":"later"}))
            .is_err()
    );
    assert_eq!(
        call(&separate, other, run).unwrap()["run"]["result"],
        "theirs"
    );
    assert!(host.request(Action::List).runs.is_empty());
    let owner = host.request(start("tiny", "once", None)).detail.unwrap();
    assert_eq!(owner.run.result, Some(json!("desktop")));
}

#[test]
fn outside_workflow_drafts_reject_delayed_effects_and_stale_scopes() {
    let mut host = Host::new(TEXT);
    let drafts = ProjectDrafts::default();
    let writer = Uuid::new_v4();
    let project = host.engine.spaces().remove(0);
    let stop = Stop::default();
    let call = |host: &Host, space, args| {
        host.engine.author_project_workflow(
            space,
            writer,
            &drafts,
            serde_json::from_value(args).unwrap(),
            &stop,
        )
    };
    let create =
        |source: &str| json!({"action":"define","source":source,"clientRequestId":"create"});
    let fixed = create(
        r#"T3.workflow("fixed",{version:1,payload:Schema.Struct({})},() => Effect.succeed({ok:true}));"#,
    );
    assert!(call(&host, &project, fixed.clone()).is_err());
    host.restart_managed();
    for source in [
        PIPELINE,
        GATE,
        r#"{"name":"g","version":1,"steps":[{"kind":"wait","name":"w"}]}"#,
        r#"{"name":"g","version":1,"steps":[{"kind":"wait","name":"w","channel":"shared"}]}"#,
        r#"{"name":"g","version":1,"steps":[{"kind":"sleep","name":"nap","seconds":1}]}"#,
        r#"{"name":"g","version":1,"steps":[{"kind":"store","name":"load","key":"owner"}]}"#,
        r#"{"name":"g","version":1,"steps":[{"kind":"invoke","name":"go","workflow":"fixed","version":1}]}"#,
        r#"T3.workflow("clock",{version:1,payload:T3.Tick,triggers:[T3.every("5 minutes")]},() => Effect.succeed(true));"#,
    ] {
        Definition::parse(source).unwrap();
        assert!(call(&host, &project, create(source)).is_err(), "{source}");
    }
    call(&host, &project, fixed.clone()).unwrap();
    let other = Space {
        root: project.root.with_file_name("other"),
        ..project.clone()
    };
    fs::create_dir(&other.root).unwrap();
    host.engine.set_spaces(vec![project.clone(), other.clone()]);
    host.engine.load(&other.root, other.model.clone()).unwrap();
    assert!(call(&host, &other, fixed.clone()).is_err());
    let run = json!({"action":"startDraft","workflow":"fixed","version":1,"clientRequestId":"go"});
    host.request(Action::Enable(false));
    assert!(call(&host, &project, run.clone()).is_err());
    host.request(Action::Enable(true));
    assert_eq!(
        call(&host, &project, run.clone()).unwrap()["run"]["result"],
        json!({"ok":true})
    );
    assert!(call(&host, &other, run.clone()).is_err());
    stop.now();
    assert!(call(&host, &project, run).is_err());
    assert!(call(&host, &project, fixed).is_err());
    assert!(host.request(Action::List).runs.is_empty());
    assert!(host.threads().is_empty());
}

#[test]
fn outside_workflow_drafts_return_only_bounded_shareable_results() {
    let mut host = Host::new(TEXT);
    host.restart_managed();
    let drafts = ProjectDrafts::default();
    let writer = Uuid::new_v4();
    let project = host.engine.spaces().remove(0);
    let call = |args| {
        host.engine
            .author_project_workflow(
                &project,
                writer,
                &drafts,
                serde_json::from_value(args).unwrap(),
                &Stop::default(),
            )
            .unwrap()
    };
    for (version, value) in [(1, "password=private".to_owned()), (2, "x".repeat(4096))] {
        let source = json!({"name":"redact","version":version,
            "steps":[{"kind":"step","name":"done","value":value}]})
        .to_string();
        let created = call(
            json!({"action":"define","source":source,"clientRequestId":format!("make-{version}")}),
        );
        assert!(!created.to_string().contains(&value));
        let receipt = call(
            json!({"action":"startDraft","workflow":"redact","version":version,"clientRequestId":format!("run-{version}")}),
        );
        assert_eq!(receipt["run"]["status"], "completed");
        assert_eq!(receipt["run"].get("result"), Some(&Value::Null));
        assert!(!receipt.to_string().contains(&value));
    }
}
