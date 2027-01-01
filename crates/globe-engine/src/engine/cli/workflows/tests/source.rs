use super::*;
use serde_json::json;

#[test]
fn a_time_read_in_a_step_survives_a_wait_and_restart() {
    let mut host = Host::new(TEXT);
    let source = r#"const { workflow, step, wait, stop } = T3;
        export default [
          workflow("stamp", {
            version: 1, payload: Schema.Struct({ name: Schema.String }), returns: Schema.String
          }, Effect.fn(function* (payload) {
            const when = yield* step("stamp", { returns: Schema.Number }, Effect.sync(() => Date.now()));
            const reply = yield* wait("resume", { returns: Schema.String });
            if (Option.isNone(reply)) return yield* stop("no answer");
            return `${payload.name}:${when}:${reply.value}`;
          })),
        ];"#;
    host.request(define(source));
    let initial = host
        .engine
        .workflow_at(
            start("stamp", "only", None),
            Timestamp::from_millisecond(1_730_013_123_456).unwrap(),
        )
        .unwrap()
        .detail
        .unwrap();
    assert_eq!(initial.run.status, Status::Waiting);
    assert_eq!(initial.steps[0].result, Some(json!(1_730_013_123_456_i64)));
    host.restart();
    let later = Timestamp::from_millisecond(1_730_023_456_789).unwrap();
    let signal = initial.run.change(Change::Deliver {
        name: "resume".into(),
        value: json!("ok"),
    });
    let done = host
        .engine
        .workflow_at(signal, later)
        .unwrap()
        .detail
        .unwrap();
    assert_eq!(done.run.result, Some(json!("Globe:1730013123456:ok")));
    host.restart();
    let again = host.request(start("stamp", "only", None)).detail.unwrap();
    assert_eq!(again.run.run_id, done.run.run_id);
    assert_eq!(again.run.result, done.run.result);
    assert_eq!(again.steps[0].attempts, 1);
    let def = Definition::parse(source).unwrap();
    assert_eq!(
        def.source_for_version(2).unwrap(),
        source.replace("version: 1", "version: 2")
    );
    assert!(Definition::parse(&source.replace("})),", "}))")).is_ok());
    for ending in [", T3.workflow()", ",,", ", ...tasks"] {
        let more = source.replace("})),", &format!("}})){ending}"));
        assert!(Definition::parse(&more).is_err(), "{more}");
    }
}

fn release() -> &'static str {
    include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/workflows/release.ts"
    ))
}

#[test]
fn inline_schedules_keep_their_order_and_local_weekdays_in_a_saved_definition() {
    use crate::engine::cli::schedules::Schedule;
    let source = r#"const { workflow, daily: morning, every, Tick } = T3;
        workflow("clock", {
            version: 1,
            triggers: [morning("9:05", { weekdays: [6, 0, 6] }), every("2 hours"),
                       T3.daily("23:59", { weekdays: [] }), T3.every("60 seconds"), every(180000),],
            payload: Tick,
        }, Effect.fn(function* (tick) { return tick.scheduledAt; }));"#;
    let definition = Definition::parse(source).unwrap();
    let saved = serde_json::to_string(&definition).unwrap();
    let restored = Definition::parse(&saved).unwrap();
    assert_eq!(restored.source().unwrap(), source);
    assert_eq!(
        restored.declared_schedules(),
        &[
            Schedule::Fixed {
                hour: 9,
                minute: 5,
                weekdays: 65
            },
            Schedule::Interval { minutes: 120 },
            Schedule::Fixed {
                hour: 23,
                minute: 59,
                weekdays: 127
            },
            Schedule::Interval { minutes: 1 },
            Schedule::Interval { minutes: 3 },
        ]
    );
}

#[test]
fn inline_schedules_reject_ambiguous_or_unsupported_triggers() {
    let definition = |triggers: &str, payload: &str| {
        Definition::parse(&format!(
            r#"T3.workflow("clock", {{version:1, payload:{payload}, triggers:[{triggers}]}},
                () => Effect.succeed("done"));"#
        ))
    };
    for triggers in [
        "T3.every('59 seconds')",
        "T3.every('90 seconds')",
        "T3.every('0 minutes')",
        "T3.every('+1 minute')",
        "T3.every('1 minute ')",
        "T3.every(90000)",
        "T3.every(0)",
        "T3.every(60000), T3.every('1 minute')",
        "T3.every('4294967295 hours')",
        "T3.every('1 hour'), T3.every('60 minutes')",
        "T3.daily('09:00'), T3.daily('9:00', {weekdays: []})",
        "T3.daily('9:00', {weekdays:[3,1]}), T3.daily('09:00', {weekdays:[1,3,3]})",
        "T3.daily('24:00')",
        "T3.daily('9:5')",
        "T3.daily('09:00', {weekdays: [7]})",
        "T3.daily('09:00', {weekends: true})",
        "T3.every(getInterval())",
        "T3.every('1 day'), T3.webhook('push')",
        "every('1 minute')",
    ] {
        assert!(definition(triggers, "T3.Tick").is_err(), "{triggers}");
    }
    let nine = (1..=9)
        .map(|n| format!("T3.every('{n} minutes')"))
        .collect::<Vec<_>>();
    assert!(definition(&nine.join(","), "T3.Tick").is_err());
    assert!(definition("T3.every('1 day')", "T3.WebhookRequest").is_err());
    assert!(definition("", "Schema.String").is_ok());
}

#[test]
fn imported_constants_are_pinned_to_the_scheduled_version_across_restart() {
    use crate::engine::cli::schedules::Schedule;
    let mut host = Host::new(TEXT);
    let file = host.dir.path().join("clock.ts");
    let helper = host.dir.path().join("helpers/value.ts");
    fs::create_dir(helper.parent().unwrap()).unwrap();
    fs::write(
        &file,
        r#"import { result as x } from "./helpers/clock.ts";
        T3.workflow("clock", { version: 1, payload: T3.Tick, returns: Schema.String },
            () => Effect.succeed(x));"#,
    )
    .unwrap();
    fs::write(
        host.dir.path().join("helpers/clock.ts"),
        "import { x as label } from './value.ts'; export const result = label;",
    )
    .unwrap();
    fs::write(&helper, "export const x = 'old';").unwrap();
    let source = Definition::read_source(&file).unwrap();
    assert_eq!(
        Definition::parse(&source).unwrap().source().unwrap(),
        source
    );
    host.request(define(&source));
    let timer = host
        .request(Action::Schedule(ScheduleRequest {
            id: Uuid::new_v4().to_string(),
            workflow: "clock".into(),
            version: None,
            reviewed_source: None,
            input: json!({}),
            project: None,
            subject: None,
            schedule: Schedule::Interval { minutes: 5 },
        }))
        .timers
        .remove(0);
    fs::write(&helper, "export const x = 'new';").unwrap();
    let changed = Definition::read_source(&file).unwrap();
    assert!(request(&host.engine, define(&changed)).is_err());
    let next = Definition::parse(&changed)
        .unwrap()
        .source_for_version(2)
        .unwrap();
    host.request(define(&next));
    fs::remove_file(helper).unwrap();
    host.restart();
    host.engine
        .advance_workflows(Timestamp::from_millisecond(timer.next_ms.unwrap()).unwrap())
        .unwrap();
    let run = host.request(Action::List).runs.remove(0);
    assert_eq!(run.version, 1);
    assert_eq!(run.result, Some(json!("old")));
    host.engine.shutdown();
}

#[test]
fn imported_constants_keep_loop_scope_and_invalidate_stale_start_approval() {
    let host = Host::new(TEXT);
    let file = host.dir.path().join("review.ts");
    let helper = host.dir.path().join("helpers/value.ts");
    fs::create_dir(helper.parent().unwrap()).unwrap();
    fs::write(
        &file,
        r#"import { targets } from "./helpers/targets.ts";
        import { value as label } from "./helpers/status.ts";
        T3.workflow("review", { version: 1, payload: Schema.Struct({}) }, Effect.fn(function* () {
            for (const label of targets) {
                yield* T3.step(label.id, {returns: Schema.String}, Effect.succeed(label.id));
            }
            return label;
        }));"#,
    )
    .unwrap();
    fs::write(
        host.dir.path().join("helpers/targets.ts"),
        "import { web as first, mobile } from './value.ts'; export const targets = [first, {id: mobile}];",
    )
    .unwrap();
    fs::write(
        host.dir.path().join("helpers/status.ts"),
        "import { status as first } from './value.ts'; export const value = first.label;",
    )
    .unwrap();
    let install = |extra: &str| {
        let constants = "export const web = {id:'web'}; export const mobile = 'mobile'; export const status = {label:'done'};";
        fs::write(&helper, format!("{constants}{extra}")).unwrap();
        let source = Definition::read_source(&file).unwrap();
        let bundle: Value = serde_json::from_str(&source).unwrap();
        assert_eq!(bundle["modules"].as_object().unwrap().len(), 3);
        assert_eq!(
            bundle["modules"]["helpers/value.ts"],
            format!("{constants}{extra}")
        );
        host.request(define(&source));
    };
    install("");
    let actor = Uuid::new_v4().to_string();
    let begin = json!({"action":"start","workflow":"review","idempotencyKey":"once"});
    let stale = agents::call(&host, &actor, begin, |_| {
        host.request(Action::Delete {
            name: "review".into(),
            version: 1,
        });
        install("export const unused = 1;");
        Ok(())
    });
    assert_eq!(stale.unwrap_err(), machine::STALE);
    assert!(host.request(Action::List).runs.is_empty());
    let mut action = start("review", "once", None);
    if let Action::Start { input, .. } = &mut action {
        *input = json!({});
    }
    let done = host.request(action).detail.unwrap();
    assert_eq!(done.steps[0].name, "web");
    assert_eq!(done.steps[1].name, "mobile");
    assert_eq!(done.run.result, Some(json!("done")));
    host.engine.shutdown();
}

#[test]
fn imported_constants_reject_escapes_missing_exports_and_unchecked_code() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("workflows");
    fs::create_dir(&root).unwrap();
    let file = root.join("demo.ts");
    let helper = root.join("_helpers.ts");
    let outside = dir.path().join("outside.ts");
    let valid = "export const x = 'ok';";
    fs::write(&outside, valid).unwrap();
    symlink(&outside, root.join("link.ts")).unwrap();
    symlink(dir.path(), root.join("up")).unwrap();
    let source = r#"import { x } from "./_helpers.ts";
        T3.workflow("demo", {version: 1, payload: Schema.Struct({}), returns: Schema.String}, () => Effect.succeed(x));"#;
    let check = |text: &str| {
        fs::write(&file, text).unwrap();
        Definition::read_source(&file)
    };
    assert!(check(source).is_err());
    fs::write(&helper, valid).unwrap();
    let bundle = check(source).unwrap();
    assert!(Definition::parse(source).is_err());
    assert!(Definition::parse(&bundle).is_ok());
    assert!(Definition::parse(&bundle.replace(valid, "export const x = read();")).is_err());
    assert!(check(&source.replace("{ x }", "{ x, x }")).is_err());
    assert!(check(&source.replace("{ x }", "{ x as Effect }")).is_err());
    let leaf = root.join("leaf.ts");
    fs::write(&leaf, valid).unwrap();
    let forward = "import { x as hidden } from './leaf.ts'; export const x = hidden;";
    fs::write(&helper, forward).unwrap();
    let nested = check(source).unwrap();
    assert!(check(&source.replace("{ x }", "{ hidden as x }")).is_err());
    let mut saved: Value = serde_json::from_str(&nested).unwrap();
    saved["modules"].as_object_mut().unwrap().remove("leaf.ts");
    assert!(Definition::parse(&saved.to_string()).is_err());
    saved["modules"]["leaf.ts"] = json!(valid);
    saved["modules"]["extra.ts"] = json!(valid);
    assert!(Definition::parse(&saved.to_string()).is_err());
    for code in [
        "export const x = read();",
        "export const x = 1; process.exit();",
        "export const x = 1; export const unused = run();",
        "import { x as copy } from './_helpers.ts'; export const x = copy;",
        "import { x as copy } from './leaf.ts'; export const x = copy;",
    ] {
        assert!(
            Definition::parse(&nested.replace(valid, code)).is_err(),
            "{code}"
        );
    }
    for path in [
        "../outside.ts",
        "./../outside.ts",
        "./link.ts",
        "./up/outside.ts",
        "_helpers.ts",
        "node:fs",
        outside.to_str().unwrap(),
    ] {
        assert!(
            check(&source.replace("./_helpers.ts", path)).is_err(),
            "{path}"
        );
        fs::write(&helper, forward.replace("./leaf.ts", path)).unwrap();
        assert!(check(source).is_err(), "{path}");
    }
    for text in [
        "export const y = 'unused';",
        "export const x = 'ok'; process.exit();",
        "export const x = 'ok'; export const y = unknown();",
        "export const x = 'ok'; export const x = 'twice';",
        "import { x } from './demo.ts';",
        "import { x } from './leaf.ts';",
        "import { x } from './leaf.ts'; export const x = 1;",
        "import { x as T3 } from './leaf.ts'; export const x = 1;",
        "import { x as v } from './leaf.ts'; export const x = v();",
        "import { x as v } from './leaf.ts'; export const x = v || 'fallback';",
        "import { x as v } from './leaf.ts'; export const x = v.missing;",
        "import { x as a } from './leaf.ts'; import { x as b } from './leaf.ts'; export const x = a;",
        "export const x = 'ok'; export function run() {}",
    ] {
        fs::write(&helper, text).unwrap();
        assert!(check(source).is_err(), "{text}");
    }
    let row = format!("[{}],", "1,".repeat(255));
    let values = format!("{}[{}]", row.repeat(3), "1,".repeat(253));
    fs::write(&leaf, format!("export const x = [{values}];")).unwrap();
    fs::write(&helper, forward).unwrap();
    let shared = source.replace(
        "T3.workflow",
        "import { x as direct } from './leaf.ts'; T3.workflow",
    );
    // The shared export consumes 1023 terms once. Its alias uses the last term.
    assert!(
        check(&shared.replace("() => Effect.succeed(x)", "Effect.fn(function* () {})")).is_ok()
    );
    assert!(check(&shared).is_err());
    fs::write(
        &leaf,
        format!("{valid}//{}", "a".repeat(SOURCE_LIMIT - valid.len() - 2)),
    )
    .unwrap();
    assert!(check(source).is_err());
}

#[test]
fn imported_constants_limit_the_whole_graph_including_cached_paths() {
    let compile = |modules: &Value| {
        Definition::parse(&json!({
            "name": "demo",
            "version": 1,
            "source": "import { x } from './a.ts'; T3.workflow('demo', {version: 1, payload: Schema.Struct({})}, () => Effect.succeed(x));",
            "modules": modules
        }).to_string())
    };
    let forward =
        |name: &str| format!("import {{ x as v }} from './{name}.ts'; export const x = v;");
    let leaf = "export const x = 1;";
    let mut chain = json!({
        "a.ts": format!("import {{ x as first }} from './d.ts'; {}", forward("b")),
        "b.ts": forward("c"),
        "c.ts": forward("d"),
        "d.ts": leaf,
    });
    assert!(compile(&chain).is_ok());
    chain["d.ts"] = json!(forward("e"));
    chain["e.ts"] = json!(leaf);
    assert!(compile(&chain).is_err());
    chain["a.ts"] = json!(forward("b"));
    assert!(compile(&chain).is_err());

    let mut branches = json!({});
    let mut imports = String::new();
    for i in 0..8 {
        branches[format!("leaf{i}.ts")] = json!(leaf);
        imports.push_str(&format!("import {{x as x{i}}} from './leaf{i}.ts';"));
        branches["a.ts"] = json!(format!("{imports} export const x = x0;"));
        assert_eq!(compile(&branches).is_ok(), i < 7);
    }

    let names = (0..63).map(|i| format!("v{i}")).collect::<Vec<_>>();
    let exports = names
        .iter()
        .map(|name| format!("export const {name} = 1;"))
        .collect::<String>();
    let names = names.join(",");
    let mut declarations = json!({
        "a.ts": format!("import {{ {names} }} from './b.ts'; export const x = v0;"),
        "b.ts": exports,
    });
    assert!(compile(&declarations).is_ok());
    declarations["b.ts"] = json!(format!("{exports} export const unused = 2;"));
    assert!(compile(&declarations).is_err());
    declarations["b.ts"] = json!(exports);
    declarations["a.ts"] = json!(format!(
        "import {{ {names}, v0 as extra }} from './b.ts'; export const x = v0;"
    ));
    assert!(compile(&declarations).is_err());
}

#[test]
fn imported_constants_bound_resolved_paths_and_expanded_values() {
    let dir = tempfile::tempdir().unwrap();
    let folder = "a".repeat(128);
    let helpers = dir.path().join(&folder);
    fs::create_dir(&helpers).unwrap();
    let file = dir.path().join("demo.ts");
    fs::write(&file, format!(
        "import {{ x }} from './{folder}/a.ts'; T3.workflow('demo', {{version: 1, payload: Schema.Struct({{}})}}, () => Effect.succeed(x));"
    )).unwrap();
    let check = |name: &str, leaf: &str, expression: &str| {
        fs::write(helpers.join(name), leaf).unwrap();
        fs::write(
            helpers.join("a.ts"),
            format!("import {{ value as v }} from './{name}'; export const x = {expression};"),
        )
        .unwrap();
        Definition::read_source(&file)
    };
    let large = format!("export const value = '{}';", "z".repeat(33_000));
    let name = format!("{}.ts", "b".repeat(124));
    assert!(check(&name, &large, "v").is_ok());
    assert!(check(&format!("c{name}"), &large, "v").is_err());
    assert!(check(&name, &large, "[v]").is_err());
    let deep = format!(
        "export const value = {}0{};",
        "[".repeat(16),
        "]".repeat(16)
    );
    assert!(check(&name, &deep, "v").is_ok());
    assert!(check(&name, &deep, "[v]").is_err());
}

#[test]
fn documented_release_resumes_the_original_question_and_returns_only_the_chosen_branch() {
    let profile = tempfile::tempdir().unwrap();
    let open = || {
        let engine = Engine::new(Some(Worker::start(profile.path().into())));
        engine.enable_workflows();
        engine
    };
    let engine = open();
    request(&engine, define(release())).unwrap();
    let mut invalid = start("release", "once", None);
    if let Action::Start { input, .. } = &mut invalid {
        *input = json!({"name":42});
    }
    assert!(request(&engine, invalid).is_err());
    let waiting = request(&engine, start("release", "once", None))
        .unwrap()
        .detail
        .unwrap();
    assert_eq!(waiting.run.title, "Release Globe");
    assert_eq!(waiting.run.progress.done, 1);
    assert_eq!(waiting.run.progress.total, 2);
    assert_eq!(waiting.run.progress.step.as_ref().unwrap().name, "ship");
    assert_eq!(waiting.steps[0].name, "notes");
    assert_eq!(waiting.steps[0].result, Some(json!("3 fixes")));
    assert_eq!(waiting.questions[0].request.title, "Ship Globe? 3 fixes");
    engine.shutdown();

    let engine = open();
    request(
        &engine,
        define(&release().replace("version: 1", "version: 2")),
    )
    .unwrap();
    let retry = request(&engine, start("release", "once", None)).unwrap();
    assert_eq!(retry.runs.len(), 1);
    assert_eq!(retry.runs[0].run_id, waiting.run.run_id);
    assert_eq!(retry.runs[0].version, 1);
    let answer = |run: &Run, choice: &str| {
        run.change(Change::Signal {
            name: "ship".into(),
            choice: choice.into(),
            reason: None,
        })
    };
    let shipped = request(&engine, answer(&waiting.run, "Ship"))
        .unwrap()
        .detail
        .unwrap();
    assert_eq!(shipped.run.status, Status::Completed);
    assert_eq!(shipped.run.result, Some(json!({"shipped":"Globe"})));
    assert_eq!(shipped.run.progress.done, 2);
    assert_eq!(shipped.steps.len(), 2);
    assert_eq!(shipped.steps[0].attempts, 1);
    assert!(request(&engine, answer(&waiting.run, "Hold")).is_err());
    for key in ["hold", "withdraw"] {
        let started = request(&engine, start("release", key, None))
            .unwrap()
            .detail
            .unwrap();
        assert_eq!(started.run.version, 2);
        let action = if key == "hold" {
            answer(&started.run, "Hold")
        } else {
            started.run.change(Change::Withdraw {
                name: "ship".into(),
                reason: None,
            })
        };
        let stopped = request(&engine, action).unwrap().detail.unwrap();
        assert_eq!(stopped.run.status, Status::Stopped);
        assert_eq!(stopped.run.detail.as_deref(), Some("held back"));
        assert!(stopped.run.result.is_none());
        assert!(stopped.questions.is_empty());
    }
    engine.shutdown();
    let after = saved(
        profile.path(),
        Action::Show {
            run_id: waiting.run.run_id,
        },
    )
    .unwrap();
    assert_eq!(
        after.detail.unwrap().run.result,
        Some(json!({"shipped":"Globe"}))
    );
}

#[test]
fn for_of_resumes_the_right_iteration_and_keeps_local_results_scoped() {
    let source = r#"const { workflow, step, ask, stop } = T3;
        workflow("review", {version: 1, payload: Schema.Struct({name: Schema.String})},
          Effect.fn(function* (item) {
            const project = yield* step("project", {returns: Schema.String}, Effect.succeed(item.name));
            for (const item of ["web", "mobile",]) {
                const label = yield* step(`label-${item}`, {returns: Schema.String},
                    Effect.succeed(`${project} ${item}`));
                const answer = yield* ask(`approve-${item}`, {title: label, choices: ["Yes", "No"]});
                if (Option.isNone(answer) || answer.value.choice !== "Yes") return yield* stop(label);
            }
            return item.name;
          }));"#;
    let definition = Definition::parse(source).unwrap();
    assert_eq!(definition.source().unwrap(), source);
    assert_eq!(definition.step_count(), 5);
    let profile = tempfile::tempdir().unwrap();
    let open = || {
        let engine = Engine::new(Some(Worker::start(profile.path().into())));
        engine.enable_workflows();
        engine
    };
    let engine = open();
    request(&engine, define(source)).unwrap();
    let first = request(&engine, start("review", "once", None))
        .unwrap()
        .detail
        .unwrap();
    assert_eq!(first.questions[0].request.title, "Globe web");
    let approve = |run: &Run, name: &str| {
        run.change(Change::Signal {
            name: name.into(),
            choice: "Yes".into(),
            reason: None,
        })
    };
    let second = request(&engine, approve(&first.run, "approve-web"))
        .unwrap()
        .detail
        .unwrap();
    assert_eq!(second.questions[0].request.title, "Globe mobile");
    engine.shutdown();
    let engine = open();
    let done = request(&engine, approve(&second.run, "approve-mobile"))
        .unwrap()
        .detail
        .unwrap();
    assert_eq!(done.run.result, Some(json!("Globe")));
    assert_eq!(done.steps.len(), 5);
    assert_eq!(done.steps[1].result, Some(json!("Globe web")));
    assert_eq!(done.steps[3].result, Some(json!("Globe mobile")));
    engine.shutdown();
}

#[test]
fn input_for_of_pins_the_items_and_workflow_version_across_restart() {
    let source = r#"const {workflow, step, wait, stop} = T3;
        workflow("deploy", {version:1, payload:Schema.Struct({
            targets:Schema.Array(Schema.Struct({name:Schema.String, count:Schema.Number}))
        })}, Effect.fn(function* (payload) {
            for (const target of payload.targets) {
                const expected = yield* step(`count-${target.name}`, {returns:Schema.Number},
                    Effect.succeed(target.count));
                const actual = yield* wait(`ready-${target.name}`, {
                    returns:Schema.Number, channel:target.name
                });
                if (Option.isNone(actual) || actual.value !== expected) return yield* stop(target.name);
            }
            return payload.targets.length;
        }));"#;
    let mut host = Host::new(TEXT);
    host.request(define(source));
    let begin = |key: &str, targets: Value| Action::Start {
        workflow: "deploy".into(),
        version: None,
        input: json!({"targets":targets}),
        key: Some(key.into()),
        subject: None,
        project: None,
    };
    let first = host
        .request(begin(
            "both",
            json!([
                {"name":"web","count":3}, {"name":"ios","count":2}
            ]),
        ))
        .detail
        .unwrap();
    assert_eq!(first.run.progress.total, 4);
    assert_eq!(first.steps[1].name, "ready-web");
    let empty = host.request(begin("empty", json!([]))).detail.unwrap();
    assert!(empty.steps.is_empty());
    assert_eq!(empty.run.result, Some(json!(0)));
    let send = |name: &str, value| Action::Send {
        address: Address::Run {
            run_id: first.run.run_id.clone(),
            name: name.into(),
        },
        id: None,
        value,
    };
    host.request(send("ready-web", json!(3)));
    host.request(define(
        &source
            .replace("version:1", "version:2")
            .replace("return payload.targets.length;", "return 0;"),
    ));
    host.restart();
    let current = host.request(begin("both", json!([]))).detail.unwrap();
    assert_eq!(current.run.version, 1);
    assert_eq!(current.steps[2].result, Some(json!(2)));
    assert_eq!(current.steps[3].name, "ready-ios");
    assert!(request(&host.engine, send("ready-ios", json!("2"))).is_err());
    let done = host
        .request(current.run.change(Change::Deliver {
            name: "ready-ios".into(),
            value: json!(2),
        }))
        .detail
        .unwrap();
    assert_eq!(done.run.result, Some(json!(2)));
    assert_eq!(done.run.progress.done, 4);
    host.engine.shutdown();
}

#[test]
fn nested_input_for_of_restores_the_exact_item_and_wait_on_retry() {
    let source = r#"T3.workflow("deploy", {version:1, payload:Schema.Struct({
        groups:Schema.Array(Schema.Struct({id:Schema.String, targets:Schema.Array(Schema.String)}))
    })}, Effect.fn(function* (p) {
        for (const group of p.groups) {
            const label = yield* T3.step(`row-${group.id}`, {returns:Schema.String},
                Effect.succeed(group.id));
            for (const target of group.targets) {
                const ready = yield* T3.wait(`ready-${group.id}-${target}`, {
                    returns:Schema.Boolean, channel:`${label}-${target}`
                });
                if (ready.value) return `${label}-${target}`;
            }
        }
        return "none";
    }));"#;
    let mut host = Host::new(TEXT);
    host.request(define(source));
    let begin = |groups: Value| Action::Start {
        workflow: "deploy".into(),
        version: None,
        input: json!({"groups":groups}),
        key: Some("once".into()),
        subject: None,
        project: None,
    };
    let first = host
        .request(begin(json!([
            {"id":"web","targets":["dev","prod"]},
            {"id":"skip","targets":[]},
            {"id":"ios","targets":["prod"]}
        ])))
        .detail
        .unwrap();
    let send = |name: &str, value| Action::Send {
        address: Address::Run {
            run_id: first.run.run_id.clone(),
            name: name.into(),
        },
        id: Some(name.into()),
        value,
    };
    host.request(send("ready-web-dev", json!(false)));
    host.request(send("ready-web-prod", json!(false)));
    host.restart();
    assert!(
        host.request(send("ready-web-prod", json!(false)))
            .signal
            .unwrap()
            .already_delivered
    );
    let retry = host.request(begin(json!([]))).detail.unwrap();
    assert_eq!(retry.run.run_id, first.run.run_id);
    assert_eq!(
        retry
            .steps
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>(),
        [
            "row-web",
            "ready-web-dev",
            "ready-web-prod",
            "row-skip",
            "row-ios",
            "ready-ios-prod"
        ]
    );
    assert!(request(&host.engine, send("ready-ios-prod", json!("true"))).is_err());
    let done = host
        .request(retry.run.change(Change::Deliver {
            name: "ready-ios-prod".into(),
            value: json!(true),
        }))
        .detail
        .unwrap();
    assert_eq!(done.run.result, Some(json!("ios-prod")));
    assert_eq!(done.run.progress.done, 6);
    host.engine.shutdown();
}

#[test]
fn input_for_of_resumes_only_the_failed_iteration_after_a_timer() {
    let mut host = Host::new(TEXT);
    host.request(define(
        r#"T3.workflow("check", {version:1, payload:Schema.Array(Schema.String)},
        Effect.fn(function* (targets) {
            for (const item of targets) {
                yield* T3.sleep(`delay-${item}`, "1 second");
                yield* T3.step(item, {returns:Schema.Literal("web")}, Effect.succeed(item));
            }
        }));"#,
    ));
    let at = |second| Timestamp::from_second(second).unwrap();
    let mut action = start("check", "once", None);
    if let Action::Start { input, .. } = &mut action {
        *input = json!(["web", "ios"]);
    }
    host.engine.workflow_at(action, at(1_000)).unwrap();
    host.engine.advance_workflows(at(1_001)).unwrap();
    host.restart();
    host.engine.advance_workflows(at(1_002)).unwrap();
    let paused = host.request(Action::List).runs.remove(0);
    assert_eq!(paused.status, Status::Paused);
    let retried = host.request(paused.change(Change::Resume)).detail.unwrap();
    assert_eq!(retried.steps[1].result, Some(json!("web")));
    assert_eq!(retried.steps[1].attempts, 1);
    assert_eq!(retried.steps[3].name, "ios");
    assert_eq!(retried.steps[3].attempts, 2);
    assert_eq!(retried.steps[3].status, StepStatus::Failed);
    host.engine.shutdown();
}

#[test]
fn input_for_of_checks_the_whole_body_without_a_payload() {
    let source = |body: &str| {
        loop_workflow(body).replace(
            "name:Schema.String",
            "items:Schema.Array(Schema.Struct({id:Schema.String,
                maybe:Schema.optional(Schema.Array(Schema.String)),
                extra:Schema.NullOr(Schema.Struct({ids:Schema.Array(Schema.String)}))}))",
        )
    };
    Definition::parse(&source(
        "for (const x of p.items) for (const y of p.items) yield* T3.title(y.id);",
    ))
    .unwrap();
    for body in [
        "for (const x of p.items) { if (false) return readFile(); }",
        "for (const x of p.items) { yield* T3.title(x.missing); }",
        "for (const x of p.items) { yield* T3.title(x.id); } return x.id;",
        "for (const x of p.items) { x.id = 'other'; }",
        "for (const x of p.items) for (const y of x.id) yield* T3.title(y);",
        "for (const x of p.items) for (const y of x.maybe) yield* T3.title(y);",
        "for (const x of p.items) for (const y of x.extra.ids) yield* T3.title(y);",
        "for (const x of p.items) for (const y of p.items) yield* T3.title(y.missing);",
        "for (const x of p.items) { for (const y of p.items) yield* T3.title(y.id); return y; }",
        "for (const x of p.items) for (const y of p.items) yield* T3.agent(x.id, {brief:y.missing});",
        "for (const x of p.items) { for (const n of [1]) yield* T3.agent(x.id, {brief:runCode()}); }",
        "for (const x of p.items.map(f)) yield* T3.title(x.id);",
        "for (const x of p.items) {}",
    ] {
        assert!(Definition::parse(&source(body)).is_err(), "{body}");
    }
}

#[test]
fn input_loop_agents_review_the_expanded_plan_and_recover_each_delivery_once() {
    let source = r#"T3.workflow("inspect", {version:1, payload:Schema.Array(Schema.Array(Schema.String))},
        Effect.fn(function* (groups) {
            for (const items of groups)
                for (const item of items) yield* T3.agent(`review-${item}`, {
                    brief:`Inspect ${item} now`, runtimeMode:"approval-required",
                    model:{instanceId:"claude", model:"sonnet"}
                });
            return "done";
        }));"#;
    let mut host = Host::new(TEXT);
    host.request(define(source));
    let actor = Uuid::new_v4().to_string();
    let begin = json!({"action":"start","workflow":"inspect","idempotencyKey":"once",
        "input":[["web"],[],["ios"]]});
    let first = agents::call(&host, &actor, begin.clone(), |review| {
        assert!(
            review
                .details
                .contains("inspect v1 can start 2 supervised agent steps")
        );
        assert!(review.details.contains(r#"[["web"],[],["ios"]]"#));
        Ok(())
    })
    .unwrap();
    assert_eq!(first["steps"][0]["name"], "review-web");
    let thread = host.launch(ThreadState::Done);
    assert!(thread.read(|t| t.supervised()));
    assert_eq!(thread.read(|t| t.record().permissions), Permissions::Manual);
    host.request(define(
        &source
            .replace("version:1", "version:2")
            .replace("Inspect", "Changed"),
    ));
    host.restart();
    let ready = host.advance();
    assert_eq!(ready.version, 1);
    assert_eq!(ready.progress.done, 1);
    assert_eq!(ready.progress.total, 2);
    let retry = agents::call(&host, &actor, begin, |_| panic!("duplicate approval")).unwrap();
    assert_eq!(retry["run"]["runId"], first["run"]["runId"]);
    assert_eq!(retry["steps"][1]["name"], "review-ios");
    let second = host.launch(ThreadState::Done);
    assert_ne!(second.id(), thread.id());
    host.restart();
    assert_eq!(host.advance().result, Some(json!("done")));
    let received = host.received();
    assert_eq!(received.matches("Inspect web now").count(), 1);
    assert_eq!(received.matches("Inspect ios now").count(), 1);
    assert!(!received.contains("Changed"));
}

#[test]
fn input_loop_agents_resume_checks_an_uncertain_receipt_without_resending() {
    let mut host = Host::new(TEXT);
    host.request(define(
        r#"T3.workflow("batch", {version:1, payload:Schema.Array(Schema.String)},
            Effect.fn(function* (items) {
                yield* T3.agent("prepare", {brief:"Prepare report"});
                for (const item of items) yield* T3.agent(item, {brief:item});
            }));"#,
    ));
    let actor = Uuid::new_v4().to_string();
    let begin =
        json!({"action":"start","workflow":"batch","idempotencyKey":"once","input":["web","ios"]});
    let started = agents::call(&host, &actor, begin, |review| {
        assert!(review.details.contains("3 supervised agent steps"));
        Ok(())
    })
    .unwrap();
    host.launch(ThreadState::Done);
    host.detach_archive();
    assert!(host.advance().uncertain);
    let resume = json!({"action":"resume","runId":started["run"]["runId"]});
    agents::call(&host, &actor, resume, |review| {
        assert!(review.details.contains("2 supervised agent steps"));
        assert!(review.details.contains("receipt"));
        Ok(())
    })
    .unwrap();
    assert!(host.advance().uncertain);
    assert!(host.threads().is_empty());
    assert_eq!(host.received().matches("Prepare report").count(), 1);
}

#[test]
fn input_loop_agents_validate_every_item_and_count_before_approval() {
    let mut host = Host::new(TEXT);
    let source = r#"T3.workflow("check", {version:1, payload:Schema.Struct({
        items:Schema.optional(Schema.Array(Schema.Struct({id:Schema.String, brief:Schema.String})))
    })}, Effect.fn(function* (p) {
        for (const item of p.items ?? []) yield* T3.agent(item.id, {brief:item.brief});
    }));"#;
    host.request(define(source));
    let actor = Uuid::new_v4().to_string();
    let begin =
        |input| json!({"action":"start","workflow":"check","idempotencyKey":"once","input":input});
    let item = json!({"id":"web","brief":"Check web"});
    for bad in [
        item.clone(),
        json!({"id":"ios","brief":1}),
        json!({"id":"bad name","brief":"Check ios"}),
        json!({"id":"ios","brief":"   "}),
        json!({"id":"ios","brief":"/command"}),
    ] {
        assert!(
            agents::call(&host, &actor, begin(json!({"items":[item, bad]})), |_| {
                panic!("invalid plan reached approval")
            })
            .is_err()
        );
    }
    let items = (0..32)
        .map(|id| json!({"id":format!("item{id}"), "brief":"Check"}))
        .collect::<Vec<_>>();
    let maximum = agents::call(
        &host,
        &actor,
        begin(json!({"items":&items[..31]})),
        |review| {
            assert!(review.details.contains("31 supervised agent steps"));
            Err("Declined".into())
        },
    );
    assert_eq!(maximum.unwrap_err(), "Declined");
    assert!(
        agents::call(&host, &actor, begin(json!({"items":items})), |_| {
            panic!("32 agents and a return exceed the step limit")
        })
        .is_err()
    );
    let declined = agents::call(&host, &actor, begin(json!({"items":[item]})), |review| {
        assert!(review.details.contains("one supervised agent step"));
        Err("Declined".into())
    });
    assert_eq!(declined.unwrap_err(), "Declined");
    assert!(host.request(Action::List).runs.is_empty());
    let empty = agents::call(&host, &actor, begin(json!({})), |review| {
        assert!(review.details.contains("has no agent steps"));
        Ok(())
    })
    .unwrap();
    assert_eq!(empty["run"]["status"], "completed");
    host.restart();
    let run = host.request(Action::List).runs.remove(0);
    assert!(run.project.is_none());
    assert_eq!(run.progress.total, 0);
    host.request(define(
        &source
            .replace("version:1", "version:2")
            .replace("brief:item.brief", "project:'/other', brief:item.brief"),
    ));
    let wrong_project = json!({"action":"start","workflow":"check","idempotencyKey":"empty"});
    assert!(
        agents::call(&host, &actor, wrong_project, |_| {
            panic!("an empty loop bypassed its declared project")
        })
        .is_err()
    );
    assert!(host.threads().is_empty());
}

#[test]
fn input_loop_agents_require_a_reviewed_conversation_and_a_fixed_execution_path() {
    use crate::engine::cli::schedules::Schedule;
    use globe_core::git::Stop;
    let mut host = Host::new(TEXT);
    let source = r#"T3.workflow("batch", {version:1, payload:Schema.Struct({
        items:Schema.Array(Schema.String), scheduledAt:Schema.optional(Schema.String)
    })}, Effect.fn(function* (p) {
        for (const item of p.items) yield* T3.agent(item, {brief:item});
    }));"#;
    for prefix in [
        "if (p.items.length === 2) return false;",
        "yield* T3.wait('go', {returns:Schema.String, channel:'gate'});",
        "yield* T3.ask('ok', {title:'Proceed?', choices:['Yes']});",
    ] {
        assert!(Definition::parse(&source.replace("for (", &format!("{prefix} for ("))).is_err());
    }
    host.request(define(source));
    host.restart_managed();
    let space = host.engine.spaces().remove(0);
    let input = json!({"items":["web","ios"]});
    let begin = json!({"action":"start","workflow":"batch","idempotencyKey":"once","input":input});
    assert!(host.engine.can_control_project_workflows(&space.id()));
    assert!(
        host.engine
            .control_project_workflow(
                &space,
                serde_json::from_value(begin.clone()).unwrap(),
                &Stop::default()
            )
            .is_err()
    );
    for action in [
        Action::Start {
            workflow: "batch".into(),
            version: None,
            input: input.clone(),
            project: Some(space.id()),
            key: None,
            subject: None,
        },
        Action::Schedule(ScheduleRequest {
            id: Uuid::new_v4().to_string(),
            workflow: "batch".into(),
            version: None,
            reviewed_source: None,
            project: Some(space.id()),
            subject: None,
            input,
            schedule: Schedule::Interval { minutes: 5 },
        }),
        Action::CreateHook {
            workflow: "batch".into(),
            version: None,
            project: space.id(),
            name: "push".into(),
        },
    ] {
        assert!(request(&host.engine, action).is_err());
    }
    let actor = Uuid::new_v4().to_string();
    let stale = agents::call(&host, &actor, begin.clone(), |_| {
        host.request(Action::Delete {
            name: "batch".into(),
            version: 1,
        });
        host.request(define(&source.replace("brief:item", "brief:'Changed'")));
        Ok(())
    });
    assert_eq!(stale.unwrap_err(), machine::STALE);
    let snapshot = host.request(Action::List);
    assert!(snapshot.runs.is_empty() && snapshot.timers.is_empty() && snapshot.hooks.is_empty());
    let started = agents::call(&host, &actor, begin, |_| Ok(())).unwrap();
    let id = started["run"]["runId"].as_str().unwrap();
    assert!(
        host.engine
            .project_workflows(
                &space.id(),
                ProjectQuery::Read {
                    run_id: id.parse().unwrap()
                }
            )
            .unwrap()
            .is_none()
    );
    assert!(
        agents::call(
            &host,
            &Uuid::new_v4().to_string(),
            json!({"action":"read","runId":id}),
            |_| panic!("read prompted")
        )
        .is_err()
    );
    assert!(host.threads().is_empty());
    host.engine.shutdown();
    let data = host.dir.path().join("data");
    let path = data.join(store::FILE);
    let mut checkpoint: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    checkpoint["runs"][0]["actor"] = Value::Null;
    fs::write(&path, serde_json::to_vec(&checkpoint).unwrap()).unwrap();
    assert!(saved(&data, Action::List).is_err());
}

#[test]
fn input_for_of_rejects_bad_journal_keys_before_approval_or_dispatch() {
    let host = Host::new(TEXT);
    let source = r#"T3.workflow("batch", {version:1, payload:Schema.Array(Schema.Array(Schema.String))},
        Effect.fn(function* (groups) {
            yield* T3.agent("prepare", {brief:"Check the project"});
            for (const items of groups)
                for (const item of items) yield* T3.ask(item, {title:item, choices:["Ok"]});
        }));"#;
    host.request(define(source));
    let actor = Uuid::new_v4().to_string();
    let begin = |input: Value| json!({"action":"start", "workflow":"batch", "idempotencyKey":"test", "input":input});
    for item in ["same", "prepare", "onEnd", "__body_2", "bad key"] {
        assert!(
            agents::call(&host, &actor, begin(json!([["same"], [item]])), |_| {
                panic!("invalid input reached approval")
            })
            .is_err()
        );
    }
    let error = agents::call(
        &host,
        &actor,
        begin(json!([["web"], ["ios"]])),
        |confirmation| {
            assert!(confirmation.details.contains("one supervised agent step"));
            Err("Declined".into())
        },
    )
    .unwrap_err();
    assert_eq!(error, "Declined");
    assert!(host.request(Action::List).runs.is_empty());
    assert!(host.threads().is_empty());
    host.engine.shutdown();
}

#[test]
fn for_of_uses_literal_records_and_nested_items_in_journal_order() {
    let source = r#"T3.workflow("matrix", {version:1, payload:Schema.Struct({name:Schema.String})},
        Effect.fn(function* (p) {
            for (const target of [{id: "ios", enabled: true}, {id: "web", enabled: false}]) {
                for (const n of [1, 2])
                    yield* T3.step(`${target.id}-${n}`, {returns: Schema.Boolean}, Effect.succeed(target.enabled));
                if (!target.enabled) return target.id;
            }
            return p.name;
        }));"#;
    let profile = tempfile::tempdir().unwrap();
    let engine = Engine::new(Some(Worker::start(profile.path().into())));
    engine.enable_workflows();
    request(&engine, define(source)).unwrap();
    let done = request(&engine, start("matrix", "once", None))
        .unwrap()
        .detail
        .unwrap();
    assert_eq!(done.run.result, Some(json!("web")));
    assert_eq!(
        done.steps
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>(),
        ["ios-1", "ios-2", "web-1", "web-2"]
    );
    assert_eq!(done.steps[0].result, Some(json!(true)));
    assert_eq!(done.steps[3].result, Some(json!(false)));
    engine.shutdown();
}

fn loop_workflow(body: &str) -> String {
    format!(
        r#"T3.workflow("loop", {{version:1, payload:Schema.Struct({{name:Schema.String}})}},
        Effect.fn(function* (p) {{ {body} }}));"#
    )
}

#[test]
fn for_of_rejects_dynamic_code_leaked_bindings_and_invalid_journal_keys() {
    for body in [
        "for (const x of p.name) { yield* T3.title(x); }",
        "for (const x of [p.name]) { yield* T3.title(x); }",
        "for (const x of [{key: p.name}]) { yield* T3.title(x.key); }",
        "for (const x of load()) {}",
        "for (let x of [1]) {}",
        "for (const x in [1]) {}",
        "for (const x of []) { process.exit(); }",
        "for (const x of [1]) { x = 2; }",
        "for (const x of [1]) { if (false) return readFile(); }",
        "for (const x of [1]) {} return x;",
        "for (const x of [1]) { const y = yield* T3.step('s', {returns:Schema.Number}, Effect.succeed(x)); } return y;",
        "for (const x of ['a','a']) { yield* T3.sleep(x, '1 second'); }",
        "for (const x of ['ok','onEnd']) { yield* T3.sleep(x, '1 second'); }",
        "for (const x of [1]) { yield* T3.sleep(`${p.name}-${x}`, '1 second'); }",
        "for (const x of [{id:'ok'}, {name:'bad'}]) { yield* T3.title(x.id); }",
    ] {
        let error = Definition::parse(&loop_workflow(body)).unwrap_err();
        assert!(
            error.contains("line") && error.contains("column"),
            "{body}: {error}"
        );
    }
}

#[test]
fn input_for_of_requires_an_explicit_empty_fallback_for_optional_arrays() {
    let source = r#"T3.workflow("groups", {version:1, payload:Schema.Struct({
        groups:Schema.optional(Schema.Array(Schema.Struct({
            names:Schema.NullOr(Schema.Array(Schema.String))
        })))
    })}, Effect.fn(function* (p) {
        for (const group of p.groups ?? []) {
            for (const name of group.names ?? [])
                yield* T3.step(name, {returns:Schema.String}, Effect.succeed(name));
        }
        return "done";
    }));"#;
    for invalid in [
        source.replace("p.groups ?? []", "p.groups"),
        source.replace("group.names ?? []", "group.names"),
        source.replace("group.names ?? []", "group.names ?? ['other']"),
        source.replace("group.names ?? []", "group.missing ?? []"),
        source.replace("Schema.Array(Schema.String)", "Schema.String"),
    ] {
        assert!(Definition::parse(&invalid).is_err(), "{invalid}");
    }
    let host = Host::new(TEXT);
    host.request(define(source));
    let begin = |input| Action::Start {
        workflow: "groups".into(),
        version: None,
        input,
        key: None,
        subject: None,
        project: None,
    };
    let empty = host.request(begin(json!({}))).detail.unwrap();
    assert!(empty.steps.is_empty());
    assert_eq!(empty.run.result, Some(json!("done")));
    let run = host
        .request(begin(json!({"groups":[
            {"names":null}, {"names":["ios","web"]}, {"names":[]}
        ]})))
        .detail
        .unwrap();
    assert_eq!(run.steps.len(), 2);
    assert_eq!(run.steps[0].result, Some(json!("ios")));
    assert_eq!(run.steps[1].result, Some(json!("web")));
    for input in [
        json!({"groups":null}),
        json!({"groups":[{}]}),
        json!({"groups":[{"names":false}]}),
    ] {
        assert!(request(&host.engine, begin(input)).is_err());
    }
    assert_eq!(host.request(Action::List).runs.len(), 2);
    host.engine.shutdown();
}

#[test]
fn nested_input_for_of_limits_total_visits_even_when_inner_arrays_are_empty() {
    let host = Host::new(TEXT);
    host.request(define(
        r#"T3.workflow("matrix", {version:1, payload:Schema.Struct({
            rows:Schema.Array(Schema.Array(Schema.String)), tags:Schema.Array(Schema.String)
        })}, Effect.fn(function* (p) {
            for (const row of p.rows)
                for (const cell of row)
                    for (const tag of p.tags)
                        yield* T3.step(`${cell}-${tag}`, {returns:Schema.String}, Effect.succeed(cell));
            return p.rows.length;
        }));"#,
    ));
    let begin = |rows: Value, tags: Value| Action::Start {
        workflow: "matrix".into(),
        version: None,
        input: json!({"rows":rows, "tags":tags}),
        key: None,
        subject: None,
        project: None,
    };
    let matrix = host
        .request(begin(json!([["a"], ["b"]]), json!(["dev", "prod"])))
        .detail
        .unwrap();
    assert_eq!(
        matrix
            .steps
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>(),
        ["a-dev", "a-prod", "b-dev", "b-prod"]
    );
    let empty = |count| begin(json!([vec!["a"; 15], vec!["b"; count]]), json!([]));
    let done = host.request(empty(15)).detail.unwrap();
    assert!(done.steps.is_empty());
    assert_eq!(done.run.result, Some(json!(2)));
    assert!(request(&host.engine, empty(16)).is_err());
    assert!(request(&host.engine, begin(json!([["a"], [1]]), json!([]))).is_err());
    assert_eq!(host.request(Action::List).runs.len(), 2);
    host.engine.shutdown();
}

#[test]
fn input_for_of_charges_expanded_steps_terms_and_bytes_before_start() {
    let host = Host::new(TEXT);
    let register = |version: u32, body: &str| {
        let source = format!(
            r#"T3.workflow("subjects", {{version:{version}, payload:Schema.Array(Schema.String)}},
            Effect.fn(function* (payload) {{
                for (const url of payload) {body}
                return payload.length;
            }}));"#
        );
        host.request(define(&source));
    };
    let begin = |count: usize| Action::Start {
        workflow: "subjects".into(),
        version: None,
        input: json!(
            (0..count)
                .map(|i| format!("https://example.com/{i}"))
                .collect::<Vec<_>>()
        ),
        project: None,
        key: None,
        subject: None,
    };
    register(1, "yield* T3.subject(url);");
    let done = host.request(begin(31)).detail.unwrap();
    assert_eq!(done.run.result, Some(json!(31)));
    assert_eq!(done.run.subject.as_deref(), Some("https://example.com/30"));
    assert!(request(&host.engine, begin(32)).is_err());
    let parent = r#"{"name":"parent","version":1,"steps":[
        {"kind":"invoke","name":"child","workflow":"subjects","version":1}
    ]}"#;
    assert!(request(&host.engine, define(parent)).is_err());
    register(2, &format!("yield* T3.tags([{}]);", "'a',".repeat(128)));
    assert!(request(&host.engine, begin(8)).is_err());
    register(3, &format!("yield* T3.title('{}');", "x".repeat(33_000)));
    assert!(request(&host.engine, begin(2)).is_err());
    register(4, "return url;");
    assert!(request(&host.engine, begin(33)).is_err());
    assert_eq!(host.request(Action::List).runs.len(), 1);
    host.engine.shutdown();
}

#[test]
fn for_of_counts_expanded_steps_terms_bytes_and_nesting() {
    let repeated = |count: usize, statement: &str| {
        loop_workflow(&format!(
            "for (const x of [{}]) {{ {statement} }}",
            "1,".repeat(count)
        ))
    };
    assert!(Definition::parse(&repeated(31, "yield* T3.title('ok');")).is_ok());
    let large = format!("yield* T3.title('{}');", "x".repeat(33_000));
    let terms = format!("yield* T3.tags([{}]);", "'a',".repeat(128));
    for source in [
        repeated(32, "yield* T3.title('ok');"),
        repeated(257, ""),
        repeated(8, &terms),
        repeated(2, &large),
        loop_workflow(&format!(
            "{}{}",
            "for (const i of [1]) {".repeat(100),
            "}".repeat(100)
        )),
    ] {
        assert!(source.len() < SOURCE_LIMIT);
        assert!(Definition::parse(&source).is_err());
    }
}

#[test]
fn unsupported_code_is_rejected_even_in_an_unreachable_branch_or_after_a_workflow() {
    let invalid = [
        format!("import fs from 'node:fs';\n{}", release()),
        format!("{}\nprocess.exit(0);", release()),
        release().replace(
            "Effect.succeed(\"3 fixes\")",
            "Effect.sync(() => readFile())",
        ),
        release().replace("payload.name", "payload.name.normalize()"),
        release().replace("payload.name", "payload.typo"),
        release().replace("version: 1", "version: 1, version: 2"),
        release().replace("version: 1", "version: 1, onEnd: cleanup"),
        release().replace("step, ask,", "step,"),
        release().replace("ask(\"ship\"", "ask(\"notes\""),
        release().replace("ask(\"ship\"", "ask(\"onEnd\""),
        release().replace(
            "return { shipped: payload.name };",
            "if (false) return exec('test');",
        ),
        release().replace("return { shipped: payload.name };", "while (true) {}"),
        release().replace(
            "return { shipped: payload.name };",
            "return\n{ shipped: payload.name };",
        ),
        release().replace("yield* title", "yield\n* title"),
        release()
            .replace("notes =", "class =")
            .replace("${notes}", "${class}"),
        release().replace(
            "return { shipped: payload.name };",
            &format!("return {}true;", "true || ".repeat(2048)),
        ),
        release().replace(
            "return { shipped: payload.name };",
            &format!("return {}true{};", "(".repeat(4000), ")".repeat(4000)),
        ),
        format!("{} /* unclosed", release()),
    ];
    for source in invalid {
        let error = Definition::parse(&source).unwrap_err();
        assert!(
            error.contains("line") && error.contains("column"),
            "{error}"
        );
    }
}

#[test]
fn editing_and_restarting_preserve_comments_and_keep_template_data_inert() {
    let source = r#"// version: 5 is mentioned in a comment.
const { workflow: make, step: compute } = T3;
make('sample', { payload: Schema.Struct({name: Schema.String}), version: /*v*/ 5, },
   Effect.fn(function* (item, run) {
      const saved = yield* compute('summary', {
         returns: Schema.Struct({ message: Schema.String, checked: Schema.Boolean }),
      }, Effect.succeed({ message: `{{input.name}} · ${item.name}`, checked: true }));
      yield* T3.title(saved.message);
      return { id: run.id, notes: saved };
   }),
);"#;
    let def = Definition::parse(source).unwrap();
    assert_eq!(def.source().unwrap(), source);
    let next = def.source_for_version(12).unwrap();
    assert_eq!(next, source.replace("/*v*/ 5", "/*v*/ 12"));
    assert_eq!(Definition::parse(&next).unwrap().version, 12);
    let profile = tempfile::tempdir().unwrap();
    let engine = Engine::new(Some(Worker::start(profile.path().into())));
    engine.enable_workflows();
    request(&engine, define(source)).unwrap();
    let mut begin = start("sample", "once", None);
    if let Action::Start { input, .. } = &mut begin {
        *input = json!({"name":"${process.exit()} {{steps.summary}}"});
    }
    let run = request(&engine, begin).unwrap().detail.unwrap().run;
    let message = "{{input.name}} · ${process.exit()} {{steps.summary}}";
    assert_eq!(run.title, message);
    assert_eq!(
        run.result,
        Some(json!({"id":run.run_id, "notes":{"message":message,"checked":true}}))
    );
    engine.shutdown();
    let saved = saved(
        profile.path(),
        Action::Get {
            name: "sample".into(),
            version: None,
        },
    )
    .unwrap();
    assert_eq!(saved.definition.unwrap().source().unwrap(), source);
}

#[test]
fn a_supervised_agent_cannot_select_another_project_or_an_unsupported_mode() {
    let source = r#"T3.workflow("inspect", {version: 1, payload: Schema.Struct({name: Schema.String})},
      Effect.fn(function* (p) {
        const result = yield* T3.agent("review", {
          project: "/one", brief: `Review ${p.name}`, title: "Review",
          model: {instanceId: "codex", model: "example"},
          interactionMode: "plan", runtimeMode: "approval-required",
          workspace: {type: "root"}, timeout: "2 hours",
          returns: Schema.Struct({ok: Schema.Boolean, notes: Schema.String})
        });
        if (!result.value.ok) return yield* T3.stop("failed");
        return result.value.notes;
      }));"#;
    let parsed = Definition::parse(source).unwrap();
    assert_eq!(parsed.step_count(), 1);
    for bad in [
        source.replace("approval-required", "full-access"),
        source.replace("/one", "relative"),
        source.replace("codex", "some-instance"),
        source.replace("2 hours", "0 seconds"),
        source.replace("result.value.ok", "result.value.typo"),
        source.replace("timeout:", "quiet:"),
        source.replace("workspace:", "environment:"),
    ] {
        assert!(Definition::parse(&bad).is_err(), "{bad}");
    }
    let host = Host::new(TEXT);
    host.request(define(source));
    let project = host.engine.spaces()[0].id();
    let error = request(&host.engine, start("inspect", "one", Some(project))).unwrap_err();
    assert!(error.contains("declared local project"), "{error}");
    assert!(host.request(Action::List).runs.is_empty());
}

#[test]
fn a_typed_wait_skips_incompatible_mail_and_distinguishes_null_from_withdrawal() {
    let profile = tempfile::tempdir().unwrap();
    let open = || {
        let engine = Engine::new(Some(Worker::start(profile.path().into())));
        engine.enable_workflows();
        engine
    };
    let engine = open();
    let source = r#"const {workflow, wait, stop} = T3;
        workflow("build", {version:1, payload:Schema.Struct({name:Schema.String})},
          Effect.fn(function*(input) {
            const event = yield* wait("ci", {
              channel: `build-${input.name}`, returns: Schema.NullOr(Schema.Boolean)
            });
            if (Option.isNone(event)) { return yield* stop("no delivery"); }
            const resume = yield* wait("ack", {returns: Schema.Literals(["ok", "cancel"])});
            if (Option.isSome(resume) && resume.value === "ok") return {received: event.value};
            return yield* stop("cancelled");
          }));"#;
    request(&engine, define(source)).unwrap();
    let send = |id: &str, value| Action::Send {
        address: Address::Channel {
            workflow: "build".into(),
            channel: "build-Globe".into(),
        },
        id: Some(id.into()),
        value,
    };
    request(&engine, send("incompatible", json!("wrong"))).unwrap();
    request(&engine, send("first", json!(null))).unwrap();
    let waiting = request(&engine, start("build", "once", None))
        .unwrap()
        .detail
        .unwrap();
    assert_eq!(waiting.run.progress.step.as_ref().unwrap().name, "ack");
    assert_eq!(waiting.run.progress.done, 1);
    assert!(
        request(
            &engine,
            waiting.run.change(Change::Deliver {
                name: "ack".into(),
                value: json!(false)
            })
        )
        .is_err()
    );
    engine.shutdown();
    let engine = open();
    let completed = request(
        &engine,
        waiting.run.change(Change::Deliver {
            name: "ack".into(),
            value: json!("ok"),
        }),
    )
    .unwrap()
    .detail
    .unwrap();
    assert_eq!(completed.run.result, Some(json!({"received":null})));
    let second = request(&engine, start("build", "two", None))
        .unwrap()
        .detail
        .unwrap();
    assert!(request(&engine, send("bad", json!("wrong"))).is_err());
    let stopped = request(
        &engine,
        second.run.change(Change::Withdraw {
            name: "ci".into(),
            reason: None,
        }),
    )
    .unwrap()
    .detail
    .unwrap();
    assert_eq!(stopped.run.detail.as_deref(), Some("no delivery"));
    engine.shutdown();
}

#[test]
fn a_sleep_and_timed_approval_survive_restart_and_follow_the_none_branch() {
    let profile = tempfile::tempdir().unwrap();
    let open = || {
        let engine = Engine::new(Some(Worker::start(profile.path().into())));
        engine.enable_workflows();
        engine
    };
    let engine = open();
    let at = |second| Timestamp::from_second(second).unwrap();
    let source = r#"T3.workflow("release", {
        version:1, payload:Schema.Struct({name: Schema.String}),
        asks:{ship:"Ship a release"}
    }, Effect.fn(function* (p) {
        yield* T3.sleep("cooldown", "1 minute");
        const result = yield* T3.ask("ship", {
            title:"Ready?", data:p, kind:"ship", timeout:"2 hours",
            links:[{label:"Release notes",url:`https://example.test/${p.name}`}],
            choices:[{value:"Ship", description:"Publish now", requireReason:true}, "Wait"]
        });
        if (Option.isNone(result)) return yield* T3.stop("timed out");
        return result.value.choice;
    }));"#;
    request(&engine, define(source)).unwrap();
    engine
        .workflow_at(start("release", "once", None), at(1_000))
        .unwrap();
    engine.shutdown();
    let engine = open();
    engine.advance_workflows(at(1_059)).unwrap();
    assert!(request(&engine, Action::List).unwrap().questions.is_empty());
    engine.advance_workflows(at(1_060)).unwrap();
    let waiting = request(&engine, Action::List).unwrap();
    assert_eq!(waiting.questions[0].kind.as_deref(), Some("ship"));
    let prompt = serde_json::to_value(&waiting.questions[0].request).unwrap();
    assert_eq!(prompt["kindLabel"], "Ship a release");
    assert_eq!(prompt["data"], json!({"name":"Globe"}));
    assert_eq!(
        prompt["links"],
        json!([{"label":"Release notes","url":"https://example.test/Globe"}])
    );
    let ship = |reason| {
        waiting.runs[0].change(Change::Signal {
            name: "ship".into(),
            choice: "Ship".into(),
            reason,
        })
    };
    assert!(
        engine
            .workflow_at(ship(None), at(1_061))
            .unwrap_err()
            .contains("explanation")
    );
    engine.shutdown();
    let engine = open();
    engine.advance_workflows(at(8_259)).unwrap();
    assert_eq!(request(&engine, Action::List).unwrap().questions.len(), 1);
    assert!(
        engine
            .workflow_at(ship(Some("Late".into())), at(8_260))
            .is_err()
    );
    engine.advance_workflows(at(8_260)).unwrap();
    let state = request(&engine, Action::List).unwrap();
    assert!(state.questions.is_empty());
    assert_eq!(state.runs[0].status, Status::Stopped);
    assert_eq!(state.runs[0].detail.as_deref(), Some("timed out"));
    let unsafe_source = source
        .replace("version:1", "version:2")
        .replace("https://example.test/", "file:///");
    request(&engine, define(&unsafe_source)).unwrap();
    engine
        .workflow_at(start("release", "bad-link", None), at(9_000))
        .unwrap();
    engine.advance_workflows(at(9_060)).unwrap();
    let state = request(&engine, Action::List).unwrap();
    assert!(state.questions.is_empty());
    assert_eq!(state.runs[0].status, Status::Paused);
    assert!(
        state.runs[0]
            .detail
            .as_deref()
            .unwrap()
            .contains("web address")
    );
    engine.shutdown();
}

#[test]
fn a_guard_can_skip_an_agentless_run_and_update_tags_and_subject_before_returning() {
    let profile = tempfile::tempdir().unwrap();
    let engine = Engine::new(Some(Worker::start(profile.path().into())));
    engine.enable_workflows();
    request(
        &engine,
        define(
            r#"const { workflow, tags, subject, skip } = T3;
        workflow("review", { version: 1, payload: Schema.Struct({name:Schema.String}),
            returns: Schema.Struct({approved:Schema.Boolean}) },
          Effect.fn(function* (p) {
            yield* tags(["queued"]);
            if (p.name !== "Globe") return yield* skip("another project");
            yield* tags(["review", p.name, "review"]);
            yield* subject(`https://example.test/project/${p.name}`);
            return {approved:true};
          }));"#,
        ),
    )
    .unwrap();
    let done = request(&engine, start("review", "ours", None))
        .unwrap()
        .detail
        .unwrap();
    assert_eq!(done.run.tags, ["review", "Globe"]);
    assert_eq!(
        done.run.subject.as_deref(),
        Some("https://example.test/project/Globe")
    );
    assert_eq!(done.run.result, Some(json!({"approved":true})));
    assert!(done.steps.is_empty());
    let mut other = start("review", "other", None);
    if let Action::Start { input, .. } = &mut other {
        *input = json!({"name":"Other"});
    }
    let skipped = request(&engine, other).unwrap().detail.unwrap();
    assert_eq!(skipped.run.status.label(), "skipped");
    assert!(skipped.run.status.ended());
    assert_eq!(skipped.run.tags, ["queued"]);
    assert!(skipped.run.subject.is_none());
    assert_eq!(skipped.run.detail.as_deref(), Some("another project"));
    engine.shutdown();
    assert_eq!(saved(profile.path(), Action::List).unwrap().runs.len(), 2);
}

#[test]
fn a_native_parent_collects_the_t3_return_once_after_a_direct_signal() {
    let profile = tempfile::tempdir().unwrap();
    let engine = Engine::new(Some(Worker::start(profile.path().into())));
    engine.enable_workflows();
    request(&engine, define(release())).unwrap();
    request(
        &engine,
        define(
            r#"{"name":"parent","version":1,"steps":[
        {"kind":"invoke","name":"publish","workflow":"release","version":1},
        {"kind":"step","name":"message","value":"Released {{steps.publish.value.shipped}}"}
    ]}"#,
        ),
    )
    .unwrap();
    let waiting = request(&engine, start("parent", "once", None)).unwrap();
    let parent = waiting.detail.unwrap().run.run_id;
    let child = request(&engine, Action::List).unwrap().questions[0]
        .run_id
        .clone();
    let answer = || Action::Send {
        address: Address::Run {
            run_id: child.clone(),
            name: "ship".into(),
        },
        id: Some("approval".into()),
        value: json!({"choice":"Ship"}),
    };
    assert!(
        !request(&engine, answer())
            .unwrap()
            .signal
            .unwrap()
            .already_delivered
    );
    engine.shutdown();
    let engine = Engine::new(Some(Worker::start(profile.path().into())));
    engine.enable_workflows();
    assert!(
        request(&engine, answer())
            .unwrap()
            .signal
            .unwrap()
            .already_delivered
    );
    let detail = request(&engine, Action::Show { run_id: parent })
        .unwrap()
        .detail
        .unwrap();
    assert_eq!(detail.run.result, Some(json!("Released Globe")));
    assert_eq!(detail.steps[0].child_run_id.as_ref(), Some(&child));
    assert_eq!(detail.steps[0].attempts, 1);
    engine.shutdown();
}

#[test]
fn indexed_fields_obey_the_declared_schema_and_failed_steps_never_reach_the_question() {
    let source = r#"T3.workflow("inspect", {version:1, payload:Schema.Struct({
        builds:Schema.Array(Schema.Struct({id:Schema.Number})),
        headers:Schema.Record(Schema.String,Schema.String),
        comment:Schema.optional(Schema.String)
    })}, Effect.fn(function* (p) {
        const build = yield* T3.step("first", {returns:Schema.Number}, Effect.succeed(p.builds[0].id));
        yield* T3.ask("confirm", {
            title:`Build ${build} of ${p.builds.length} (${p.headers["x-event"]})?`,
            choices:["Yes", "No"]
        });
    }));"#;
    let profile = tempfile::tempdir().unwrap();
    let engine = Engine::new(Some(Worker::start(profile.path().into())));
    engine.enable_workflows();
    request(&engine, define(source)).unwrap();
    assert!(Definition::parse(&source.replace("builds[0].id", "builds[0].unknown")).is_err());
    let begin = |key| {
        let mut action = start("inspect", key, None);
        if let Action::Start { input, .. } = &mut action {
            *input = json!({"builds":[{"id":3},{"id":4}],"headers":{"x-event":"push"}});
        }
        action
    };
    let question = request(&engine, begin("ok"))
        .unwrap()
        .detail
        .unwrap()
        .questions
        .remove(0);
    assert_eq!(question.request.title, "Build 3 of 2 (push)?");
    let wrong = source
        .replace("version:1", "version:2")
        .replace("returns:Schema.Number", "returns:Schema.Boolean");
    request(&engine, define(&wrong)).unwrap();
    let failed = request(&engine, begin("bad")).unwrap().detail.unwrap();
    assert_eq!(failed.run.status, Status::Paused);
    assert!(
        failed
            .run
            .detail
            .unwrap()
            .contains("first must be a boolean")
    );
    assert_eq!(failed.steps.len(), 1);
    assert!(failed.questions.is_empty());
    engine.shutdown();
}

#[test]
fn a_timed_out_tick_cannot_take_a_signal_meant_for_the_next_scheduled_run() {
    use crate::engine::cli::schedules::Schedule;
    let profile = tempfile::tempdir().unwrap();
    let open = || {
        let engine = Engine::new(Some(Worker::start(profile.path().into())));
        engine.enable_workflows();
        engine
    };
    let engine = open();
    let at = |second| Timestamp::from_second(second).unwrap();
    let source = r#"const {workflow, Tick, wait, stop} = T3;
        workflow("clock", {version:1, payload:Tick}, Effect.fn(function* (tick) {
            const delivery = yield* wait("build", {returns:Schema.String, channel:"ci", timeout:"5 seconds"});
            if (Option.isNone(delivery)) return yield* stop("missed");
            return {build:delivery.value, at:tick.scheduledAt};
        }));"#;
    request(&engine, define(source)).unwrap();
    let schedule = Action::Schedule(ScheduleRequest {
        id: Uuid::new_v4().to_string(),
        workflow: "clock".into(),
        version: None,
        reviewed_source: None,
        input: json!({}),
        project: None,
        subject: None,
        schedule: Schedule::Interval { minutes: 1 },
    });
    engine.workflow_at(schedule, at(1_000)).unwrap();
    engine.advance_workflows(at(1_060)).unwrap();
    let send = Action::Send {
        address: Address::Channel {
            workflow: "clock".into(),
            channel: "ci".into(),
        },
        id: Some("delivery".into()),
        value: json!("passed"),
    };
    let signal = engine.workflow_at(send, at(1_066)).unwrap().signal.unwrap();
    assert_eq!(signal.delivery, Delivery::Buffered);
    engine.shutdown();
    let engine = open();
    engine.advance_workflows(at(1_067)).unwrap();
    engine.advance_workflows(at(1_120)).unwrap();
    let runs = request(&engine, Action::List).unwrap().runs;
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[1].status, Status::Stopped);
    let result = runs[0].result.as_ref().unwrap();
    assert_eq!(result["build"], "passed");
    assert_eq!(
        result["at"].as_str().unwrap().parse::<Timestamp>().unwrap(),
        at(1_120)
    );
    engine.shutdown();
}
