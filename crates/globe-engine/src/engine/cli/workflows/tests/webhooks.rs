//! Webhooks a T3 definition declares, delivered through the real store. A
//! restart saves every run and opens it again.
use super::*;
use serde_json::json;

const SUCCEEDED: &str = r#"{"status":"succeeded","service":"api"}"#;
const FAILED: &str = r#"{"status":"failed","service":"api"}"#;

fn deploy_watch(project: &str) -> String {
    r#"const { workflow, webhook, step, agent, skip, WebhookRequest } = T3;
    const Deploy = Schema.Struct({ status: Schema.String, service: Schema.String });
    workflow("deploy-watch", {
        version: 1,
        payload: WebhookRequest,
        triggers: [webhook("deploys", { key: (r) => r.headers['x-delivery-id'] })],
    }, Effect.fn(function* (request) {
        const deploy = yield* step("read", { returns: Deploy }, Effect.try(() => JSON.parse(request.body)));
        if (deploy.status !== "failed") return yield* skip(`${deploy.service} did not fail`);
        yield* agent("investigate", { project: "PROJECT", brief: `Investigate the failed deploy of ${deploy.service}` });
    }));"#
        .replace("PROJECT", project)
}

const ECHO: &str = r#"const { workflow, webhook, step, WebhookRequest } = T3;
    workflow("echo", {
        version: 1,
        payload: WebhookRequest,
        triggers: [webhook("keyed", { key: request => request.headers["x-delivery-id"] }), webhook("plain")],
    }, Effect.fn(function* (request) {
        const seen = yield* step("seen", { returns: Schema.String }, Effect.succeed(JSON.stringify(request.headers)));
        return seen;
    }));"#;

#[derive(Debug)]
struct Registered {
    project: String,
    id: String,
    token: String,
}

fn register(host: &Host, workflow: &str, name: &str) -> Result<Registered, String> {
    let project = host.engine.spaces()[0].id();
    let hook = request(
        &host.engine,
        Action::CreateHook {
            workflow: workflow.into(),
            version: None,
            project: project.clone(),
            name: name.into(),
        },
    )?
    .hooks
    .into_iter()
    .find(|hook| hook.name == name)
    .unwrap();
    let path = host
        .request(Action::Hooks {
            id: Some(hook.id.clone()),
        })
        .hooks
        .remove(0)
        .path
        .unwrap();
    let token = path.expose().rsplit('/').next().unwrap().to_owned();
    Ok(Registered {
        project,
        id: hook.id,
        token,
    })
}

fn deliver(
    host: &Host,
    hook: &Registered,
    headers: &[(&str, &str)],
    body: &str,
) -> Result<String, WebhookError> {
    let mut all = vec![("content-type", "application/json")];
    all.extend_from_slice(headers);
    host.engine.deliver_webhook(
        &hook.project,
        &hook.id,
        &hook.token,
        WebhookRequest {
            method: "POST".into(),
            headers: all
                .into_iter()
                .map(|(name, value)| (name.into(), value.into()))
                .collect(),
            query: String::new(),
            body: body.into(),
        },
    )
}

fn settled(host: &Host, id: &str) -> Run {
    host.engine.advance_workflows(Timestamp::now()).unwrap();
    let detail = host.request(Action::Show { run_id: id.into() }).detail;
    detail.unwrap().run
}

#[test]
fn a_declared_webhook_parses_survives_saving_and_refuses_anything_but_a_header_read() {
    let parse = |triggers: &str, payload: &str| {
        Definition::parse(&format!(
            r#"const {{ workflow, webhook, WebhookRequest, Tick }} = T3;
            workflow("hooked", {{version: 1, payload: {payload}, triggers: [{triggers}]}},
                () => Effect.succeed("done"));"#
        ))
    };
    let definition = parse(
        "webhook('deploys', { key: (r) => r.headers['x-delivery-id'] }), T3.webhook(\"plain\", {}), webhook('retries', {key: req => req.headers['idempotency-key'],})",
        "WebhookRequest",
    )
    .unwrap();
    let restored = Definition::parse(&serde_json::to_string(&definition).unwrap()).unwrap();
    for definition in [&definition, &restored] {
        assert_eq!(definition.webhook_key("deploys"), Ok(Some("x-delivery-id")));
        assert_eq!(definition.webhook_key("plain"), Ok(None));
        assert_eq!(
            definition.webhook_key("retries"),
            Ok(Some("idempotency-key"))
        );
        let other = definition.webhook_key("push").unwrap_err();
        assert!(other.contains("deploys, plain, retries"), "{other}");
    }
    assert_eq!(
        parse("", "WebhookRequest").unwrap().webhook_key("push"),
        Ok(None)
    );
    for triggers in [
        "webhook('deploys', { key: (r) => r.body })",
        "webhook('deploys', { key: (r) => r.headers })",
        "webhook('deploys', { key: (r) => r.headers['x-delivery-id'].trim() })",
        "webhook('deploys', { key: (r) => r.headers['x-delivery-id'] ?? 'none' })",
        "webhook('deploys', { key: (r) => r.headers['x-delivery-id'] + r.body })",
        "webhook('deploys', { key: (r) => JSON.parse(r.body).id })",
        "webhook('deploys', { key: (r) => { return r.headers['x-delivery-id']; } })",
        "webhook('deploys', { key: function (r) { return r.headers['x-delivery-id']; } })",
        "webhook('deploys', { key: (r, s) => r.headers['x-delivery-id'] })",
        "webhook('deploys', { key: (r) => s.headers['x-delivery-id'] })",
        "webhook('deploys', { key: (r) => r.headers[name] })",
        "webhook('deploys', { key: (r) => r.headers[`x-delivery-id`] })",
        "webhook('deploys', { key: 'x-delivery-id' })",
        "webhook('deploys', { key: (r) => r.headers['X-Delivery-Id'] })",
        "webhook('deploys', { key: (r) => r.headers['authorization'] })",
        "webhook('deploys', { key: (r) => r.headers.cookie })",
        "webhook('deploys', { key: (r) => r.headers['x-api-key'] })",
        "webhook('deploys', { key: (r) => r.headers['x-session-id'] })",
        "webhook('deploys', { key: (r) => r.headers['x-customer-id'] })",
        "webhook('deploys', { key: (r) => r.headers['x-private-id'] })",
        "webhook('deploys', { key: (r) => r.headers['x-user-id'] })",
        "webhook('deploys', { key: (r) => r.headers['x-hub-signature'] })",
        "webhook('deploys', { key: (r) => r.headers['x-forwarded-for'] })",
        "webhook('deploys', { secret: 'abc' })",
        "webhook('deploys'), webhook('deploys')",
        "webhook('bad name')",
        "webhook(name)",
        "webhook('deploys'), T3.every('1 day')",
        "T3.onRequest('deploys')",
    ] {
        assert!(parse(triggers, "WebhookRequest").is_err(), "{triggers}");
    }
    for payload in ["Tick", "Schema.String"] {
        assert!(parse("webhook('deploys')", payload).is_err(), "{payload}");
    }
    let nine = (1..=9)
        .map(|n| format!("webhook('h{n}')"))
        .collect::<Vec<_>>();
    assert!(parse(&nine.join(","), "WebhookRequest").is_err());
}

#[test]
fn a_keyed_webhook_filters_deliveries_and_starts_one_run_per_event_across_restart() {
    let mut host = Host::new(TEXT);
    let project = host.engine.spaces()[0].id();
    host.request(define(&deploy_watch(&project)));
    assert!(host.request(Action::Hooks { id: None }).hooks.is_empty());
    let refused = register(&host, "deploy-watch", "push").unwrap_err();
    assert!(refused.contains("deploys"), "{refused}");
    let hook = register(&host, "deploy-watch", "deploys").unwrap();

    let fine = deliver(&host, &hook, &[("x-delivery-id", "d1")], SUCCEEDED).unwrap();
    let ignored = settled(&host, &fine);
    assert_eq!(ignored.status, Status::Skipped, "{ignored:?}");
    assert_eq!(ignored.detail.as_deref(), Some("api did not fail"));
    assert!(host.threads().is_empty());

    let failed = deliver(&host, &hook, &[("x-delivery-id", "d2")], FAILED).unwrap();
    assert_ne!(failed, fine);
    let changed = r#"{"status":"failed","service":"web"}"#;
    assert_eq!(
        deliver(&host, &hook, &[("x-delivery-id", "d2")], changed).unwrap(),
        failed
    );
    host.launch_with(ThreadState::Done, || {
        assert_eq!(settled(&host, &failed).status, Status::Running);
    });
    host.restart();
    assert_eq!(
        deliver(&host, &hook, &[("x-delivery-id", " d2 ")], changed).unwrap(),
        failed
    );
    let done = settled(&host, &failed);
    assert_eq!(done.status, Status::Completed, "{done:?}");
    assert_eq!(
        deliver(&host, &hook, &[("x-delivery-id", "d1")], FAILED).unwrap(),
        fine
    );
    assert_eq!(settled(&host, &fine).status, Status::Skipped);
    assert_eq!(host.threads().len(), 1);
    let received = host.received();
    assert_eq!(
        received
            .matches("Investigate the failed deploy of api")
            .count(),
        1
    );
    assert!(!received.contains("deploy of web"));
    assert_eq!(host.request(Action::List).runs.len(), 2);
}

#[test]
fn without_its_key_header_a_hook_keeps_the_default_delivery_identity() {
    let host = Host::new(TEXT);
    host.request(define(ECHO));
    let keyed = register(&host, "echo", "keyed").unwrap();
    let github = [("x-github-delivery", "g1")];
    let first = deliver(&host, &keyed, &github, "one").unwrap();
    assert_eq!(deliver(&host, &keyed, &github, "two").unwrap(), first);
    let blank = [("x-delivery-id", " "), ("x-github-delivery", "g1")];
    assert_eq!(deliver(&host, &keyed, &blank, "three").unwrap(), first);
    let named = [("x-delivery-id", "e1"), ("x-github-delivery", "g1")];
    let own = deliver(&host, &keyed, &named, "four").unwrap();
    assert_ne!(own, first);
    let anonymous = deliver(&host, &keyed, &[], "five").unwrap();
    assert_ne!(deliver(&host, &keyed, &[], "five").unwrap(), anonymous);
}

#[test]
fn only_the_declared_id_header_reaches_a_run_and_private_headers_are_refused() {
    let mut host = Host::new(TEXT);
    host.request(define(ECHO));
    let keyed = register(&host, "echo", "keyed").unwrap();
    let plain = register(&host, "echo", "plain").unwrap();
    let ids = [("x-delivery-id", "k1"), ("x-request-id", "r1")];

    let seen = |host: &Host, id: &str| {
        let run = settled(host, id);
        assert_eq!(run.status, Status::Completed, "{run:?}");
        serde_json::from_str::<Value>(run.result.unwrap().as_str().unwrap()).unwrap()
    };
    let keyed_run = deliver(&host, &keyed, &ids, "one").unwrap();
    assert_eq!(
        seen(&host, &keyed_run),
        json!({"content-type":"application/json","x-delivery-id":"k1"})
    );
    let plain_run = deliver(&host, &plain, &ids, "one").unwrap();
    assert_eq!(
        seen(&host, &plain_run),
        json!({"content-type":"application/json"})
    );
    assert_ne!(deliver(&host, &plain, &ids, "two").unwrap(), plain_run);
    assert_ne!(plain_run, keyed_run);

    for private in [
        ("authorization", "Bearer abc"),
        ("cookie", "a=b"),
        ("x-session-id", "s1"),
        ("x-api-key", "abc"),
    ] {
        for hook in [&keyed, &plain] {
            assert_eq!(
                deliver(&host, hook, &[private], "three"),
                Err(WebhookError::Invalid),
                "{private:?}"
            );
        }
    }
    assert_eq!(
        deliver(&host, &keyed, &[("x-delivery-id", "k\u{7}")], "three"),
        Err(WebhookError::Invalid)
    );
    let again = register(&host, "echo", "keyed").unwrap_err();
    assert!(again.contains("already"), "{again}");
    let stranger = Registered {
        project: Uuid::new_v4().to_string(),
        id: keyed.id.clone(),
        token: keyed.token.clone(),
    };
    assert_eq!(
        deliver(&host, &stranger, &ids, "one"),
        Err(WebhookError::Missing)
    );

    let large = "b".repeat(72 << 10);
    let big = deliver(&host, &keyed, &[("x-delivery-id", "k2")], &large).unwrap();
    host.restart();
    assert_eq!(
        deliver(&host, &keyed, &[("x-delivery-id", "k2")], "small").unwrap(),
        big
    );
    assert_eq!(deliver(&host, &keyed, &ids, "other").unwrap(), keyed_run);
    let too_large = "b".repeat(WEBHOOK_BODY_LIMIT + 1);
    assert_eq!(
        deliver(&host, &keyed, &[("x-delivery-id", "k3")], &too_large),
        Err(WebhookError::Invalid)
    );
    assert_eq!(host.request(Action::List).runs.len(), 4);
}
