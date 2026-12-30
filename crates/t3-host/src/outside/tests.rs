use super::*;
use serde_json::json;

const ENDPOINT: &str = "https://host.invalid/mcp";
const CALLBACK: &str = "http://127.0.0.1:8930/callback";
const VERIFIER: &str = "0w_ItrpXZThagh_wGHia0oPp_Qt-FqdcbEl3qMkUf54";
const SOURCE: &str = "orbit-12345678-1234-4567-89ab-123456789abc";

fn receiving(patches: bool) -> Offer {
    Offer::Receive(Import {
        source: SOURCE.into(),
        patches,
    })
}

fn registered(operate: bool) -> (Grants, Form) {
    let grants = Grants::default();
    let client = grants.register(json!({"client_name":"my client","redirect_uris":[CALLBACK],"token_endpoint_auth_method":"none"})).unwrap();
    let id = client["client_id"].as_str().unwrap().to_owned();
    let form = Form::from([
        ("client_id".into(), id),
        ("redirect_uri".into(), CALLBACK.into()),
        ("state".into(), "test state".into()),
        ("resource".into(), ENDPOINT.into()),
        ("response_type".into(), "code".into()),
        ("scope".into(), if operate { BOTH } else { READ }.into()),
        ("code_challenge_method".into(), "S256".into()),
        (
            "code_challenge".into(),
            URL_SAFE_NO_PAD.encode(Sha256::digest(VERIFIER)),
        ),
    ]);
    (grants, form)
}

fn approve(g: &Grants, invite: &str, form: &Form, choice: Consent) -> Form {
    let review = g.begin(ENDPOINT, form).unwrap();
    let redirect = g.finish(&review.id, Some(invite), choice).unwrap();
    let result: Form = redirect.query_pairs().into_owned().collect();
    assert_eq!(result["state"], "test state");
    assert!(g.finish(&review.id, Some(invite), choice).is_err());
    let code = result["code"].clone();
    Form::from([
        ("client_id".into(), form["client_id"].clone()),
        ("redirect_uri".into(), CALLBACK.into()),
        ("resource".into(), ENDPOINT.into()),
        ("code".into(), code),
        ("grant_type".into(), "authorization_code".into()),
        ("code_verifier".into(), VERIFIER.into()),
    ])
}

fn refresh(g: &Grants, form: &Form, tokens: &Value, scope: &str) -> Result<Value> {
    g.token(
        ENDPOINT,
        &Form::from([
            ("client_id".into(), form["client_id"].clone()),
            ("resource".into(), ENDPOINT.into()),
            ("grant_type".into(), "refresh_token".into()),
            ("scope".into(), scope.into()),
            (
                "refresh_token".into(),
                tokens["refresh_token"].as_str().unwrap().into(),
            ),
        ]),
    )
}

fn exchange(choice: Consent) -> (Grants, Form) {
    let (g, form) = registered(true);
    let invite = g.invite(Offer::Operate).unwrap();
    let request = approve(&g, &invite, &form, choice);
    (g, request)
}

#[test]
fn outside_logins_bind_client_return_address_target_and_pkce_and_require_a_private_grant() {
    let (g, mut form) = registered(false);
    let invite = g.invite(Offer::Read).unwrap();
    let review = g.begin(ENDPOINT, &form).unwrap();
    assert!(
        g.finish(&review.id, Some(&secret()), Consent::Read)
            .is_err()
    );
    assert!(g.finish(&review.id, Some(&invite), Consent::Read).is_err());
    for (key, bad) in [
        ("resource", "https://other.invalid/mcp"),
        ("code_challenge_method", "plain"),
        ("redirect_uri", "http://127.0.0.1:8930/elsewhere"),
        ("response_type", "token"),
        ("scope", "terminal:write"),
        ("client_id", "other"),
    ] {
        let mut request = form.clone();
        request.insert(key.into(), bad.to_string());
        assert!(g.begin(ENDPOINT, &request).is_err(), "{key}");
    }
    form.insert("scope".into(), BOTH.into());
    let review = g.begin(ENDPOINT, &form).unwrap();
    assert!(
        g.finish(&review.id, Some(&invite), Consent::Operate)
            .is_err()
    );
    for (k, v) in [
        ("code_verifier", "other"),
        ("client_id", "another"),
        ("resource", "https://other.invalid/mcp"),
        ("redirect_uri", "https://example.org/cb"),
    ] {
        let (g, mut request) = exchange(Consent::Read);
        request.insert(k.into(), v.into());
        assert!(g.token(ENDPOINT, &request).is_err(), "{k}");
    }
}

#[test]
fn interactive_widgets_require_the_exact_offer_consent_and_a_live_supervisor() {
    check_operator_consent(
        OperatorPermission::InteractiveWidgets,
        "interactive_widgets",
    );
    check_operator_lifetime(OperatorPermission::InteractiveWidgets);
}

#[test]
fn workflow_author_requires_the_reviewed_invitation_and_its_own_choice() {
    check_operator_consent(OperatorPermission::WorkflowAuthor, "workflow_author");
}

#[test]
fn workflow_author_is_unique_per_grant_and_ends_on_downgrade_or_revocation() {
    check_operator_lifetime(OperatorPermission::WorkflowAuthor);
}

#[test]
fn context_transfers_require_the_reviewed_invitation_and_its_own_choice() {
    check_operator_consent(OperatorPermission::ContextTransfers, "context_transfers");
}

#[test]
fn context_transfers_stay_with_one_grant_until_downgrade_or_revocation() {
    check_operator_lifetime(OperatorPermission::ContextTransfers);
}

#[test]
fn context_merge_requires_the_reviewed_invitation_and_its_own_choice() {
    check_operator_consent(OperatorPermission::ContextMerge, "context_merge");
}

#[test]
fn context_merge_survives_refresh_and_ends_on_downgrade_or_revocation() {
    check_operator_lifetime(OperatorPermission::ContextMerge);
}

fn assert_operator_permissions(grant: &Grant, expected: Option<OperatorPermission>) {
    use OperatorPermission::*;
    assert_eq!(
        grant.session.interactive_widgets,
        expected == Some(InteractiveWidgets)
    );
    assert_eq!(
        grant.session.workflow_author.is_some(),
        expected == Some(WorkflowAuthor)
    );
    assert_eq!(
        grant.session.context_transfers,
        matches!(expected, Some(ContextTransfers | ContextMerge))
    );
    assert_eq!(grant.session.context_merge, expected == Some(ContextMerge));
}

fn check_operator_consent(permission: OperatorPermission, parameter: &str) {
    use OperatorPermission::*;
    let (g, mut form) = registered(true);
    form.insert(parameter.into(), "true".into());
    let authenticate = |tokens: &Value| {
        g.authenticate(tokens["access_token"].as_str().unwrap())
            .unwrap()
    };
    let consent = Consent::Extended(permission);
    let extra = |other| {
        (
            Offer::Extended(other),
            Consent::Extended(other),
            Some(other),
        )
    };
    for (offer, choice, other) in [
        (Offer::Operate, Consent::Operate, None),
        (receiving(false), Consent::Receive, None),
        (receiving(true), Consent::ReceivePatches, None),
        extra(InteractiveWidgets),
        extra(WorkflowAuthor),
        extra(ContextTransfers),
        extra(ContextMerge),
    ] {
        if other == Some(permission) {
            continue;
        }
        let code = g.invite(offer).unwrap();
        let review = g.begin(ENDPOINT, &form).unwrap();
        assert_eq!(
            g.finish(&review.id, Some(&code), consent),
            Err("invalid_scope")
        );
        let mut ordinary = approve(&g, &code, &form, choice);
        ordinary.insert(parameter.into(), "true".into());
        let extended = g.invite(Offer::Extended(permission)).unwrap();
        let tokens = g.token(ENDPOINT, &ordinary).unwrap();
        assert_operator_permissions(&authenticate(&tokens), other);
        let renewed = refresh(&g, &form, &tokens, BOTH).unwrap();
        assert_operator_permissions(&authenticate(&renewed), other);
        let review = g.begin(ENDPOINT, &form).unwrap();
        assert!(matches!(review.offer, Offer::Extended(shown) if shown == permission));
        assert_eq!(
            g.finish(&review.id, Some(&extended), choice),
            Err("invalid_scope")
        );
    }
    let stale = g.begin(ENDPOINT, &form).unwrap();
    let code = g.invite(Offer::Extended(permission)).unwrap();
    assert_eq!(
        g.finish(&stale.id, Some(&code), consent),
        Err("invalid_scope")
    );
    form.insert("scope".into(), READ.into());
    let reader = g.begin(ENDPOINT, &form).unwrap();
    assert!(matches!(reader.offer, Offer::Read));
    assert_eq!(
        g.finish(&reader.id, Some(&code), consent),
        Err("invalid_scope")
    );
    form.insert("scope".into(), BOTH.into());
    let read = approve(&g, &code, &form, Consent::Read);
    let grant = authenticate(&g.token(ENDPOINT, &read).unwrap());
    assert!(!grant.operate);
    assert_operator_permissions(&grant, None);

    let code = g.invite(Offer::Extended(permission)).unwrap();
    let mut limited = approve(&g, &code, &form, consent);
    limited.insert("scope".into(), READ.into());
    let grant = authenticate(&g.token(ENDPOINT, &limited).unwrap());
    assert!(!grant.operate);
    assert_operator_permissions(&grant, None);
}

fn check_operator_lifetime(permission: OperatorPermission) {
    let (g, form) = registered(true);
    let issue = || {
        let code = g.invite(Offer::Extended(permission)).unwrap();
        let exchange = approve(&g, &code, &form, Consent::Extended(permission));
        g.token(ENDPOINT, &exchange).unwrap()
    };
    let grant = |tokens: &Value| {
        g.authenticate(tokens["access_token"].as_str().unwrap())
            .unwrap()
    };
    let tokens = issue();
    let first = grant(&tokens);
    assert!(first.operate);
    assert_operator_permissions(&first, Some(permission));
    assert!(first.session.import_from.is_none() && !first.session.receive_patches);
    let other = issue();
    let sibling = grant(&other);
    assert_operator_permissions(&sibling, Some(permission));
    assert!(!Arc::ptr_eq(&first.session, &sibling.session));
    if permission == OperatorPermission::WorkflowAuthor {
        assert_ne!(
            first.session.workflow_author,
            sibling.session.workflow_author
        );
    }

    let renewed = refresh(&g, &form, &tokens, BOTH).unwrap();
    let next = grant(&renewed);
    assert!(!first.live());
    assert!(next.operate);
    assert_operator_permissions(&next, Some(permission));
    assert_eq!(next.session.workflow_author, first.session.workflow_author);
    assert!(Arc::ptr_eq(&first.session, &next.session));
    let narrowed = refresh(&g, &form, &renewed, READ).unwrap();
    assert!(!next.live());
    let reader = grant(&narrowed);
    assert!(!reader.operate);
    assert_operator_permissions(&reader, None);
    assert_eq!(refresh(&g, &form, &narrowed, BOTH), Err("invalid_scope"));
    assert!(sibling.live());
    g.revoke_all().unwrap();
    assert!(!sibling.live());
    assert_eq!(refresh(&g, &form, &other, BOTH), Err(INVALID));
}

#[test]
fn receiving_requires_the_reviewed_invitation_and_explicit_supervised_consent() {
    let (g, mut form) = registered(true);
    form.insert("import_from".into(), SOURCE.into());
    form.insert("receive_patches".into(), "true".into());
    let ordinary = g.invite(Offer::Operate).unwrap();
    let review = g.begin(ENDPOINT, &form).unwrap();
    assert!(matches!(review.offer, Offer::Operate));
    assert!(
        g.finish(&review.id, Some(&ordinary), Consent::Receive)
            .is_err()
    );
    let mut exchange = approve(&g, &ordinary, &form, Consent::Operate);
    exchange.insert("import_from".into(), SOURCE.into());
    exchange.insert("receive_patches".into(), "true".into());
    let code = g.invite(receiving(false)).unwrap();
    let tokens = g.token(ENDPOINT, &exchange).unwrap();
    let standard = g
        .authenticate(tokens["access_token"].as_str().unwrap())
        .unwrap();
    assert!(standard.operate);
    assert!(standard.session.import_from.is_none());
    assert!(!standard.session.receive_patches);

    let review = g.begin(ENDPOINT, &form).unwrap();
    let Offer::Receive(import) = review.offer else {
        panic!("missing import offer")
    };
    assert_eq!(import.source, SOURCE);
    assert!(!import.patches);
    let replacement = g.invite(receiving(false)).unwrap();
    assert!(
        g.finish(&review.id, Some(&replacement), Consent::Receive)
            .is_err()
    );
    for (invitation, choice) in [(&code, Consent::Receive), (&replacement, Consent::Operate)] {
        let review = g.begin(ENDPOINT, &form).unwrap();
        assert!(g.finish(&review.id, Some(invitation), choice).is_err());
    }
    form.insert("scope".into(), READ.into());
    let read = g.begin(ENDPOINT, &form).unwrap();
    assert!(matches!(read.offer, Offer::Read));
    assert!(
        g.finish(&read.id, Some(&replacement), Consent::Receive)
            .is_err()
    );
    form.insert("scope".into(), BOTH.into());
    let approved = approve(&g, &replacement, &form, Consent::Read);
    let tokens = g.token(ENDPOINT, &approved).unwrap();
    let limited = g
        .authenticate(tokens["access_token"].as_str().unwrap())
        .unwrap();
    assert!(!limited.operate);
    assert!(limited.session.import_from.is_none());
    assert!(!limited.session.receive_patches);
}

#[test]
fn receiving_patches_requires_the_exact_invitation_and_distinct_consent() {
    let (g, mut form) = registered(true);
    let text = g.invite(receiving(false)).unwrap();
    let review = g.begin(ENDPOINT, &form).unwrap();
    assert_eq!(
        g.finish(&review.id, Some(&text), Consent::ReceivePatches),
        Err("invalid_scope")
    );
    let mut request = approve(&g, &text, &form, Consent::Receive);
    request.insert("receive_patches".into(), "true".into());
    let ordinary = g.invite(Offer::Operate).unwrap();
    let review = g.begin(ENDPOINT, &form).unwrap();
    assert_eq!(
        g.finish(&review.id, Some(&ordinary), Consent::ReceivePatches),
        Err("invalid_scope")
    );
    let stale = g.begin(ENDPOINT, &form).unwrap();
    let code = g.invite(receiving(true)).unwrap();
    let tokens = g.token(ENDPOINT, &request).unwrap();
    let previous = g
        .authenticate(tokens["access_token"].as_str().unwrap())
        .unwrap();
    assert_eq!(previous.session.import_from.as_deref(), Some(SOURCE));
    assert!(!previous.session.receive_patches);
    assert_eq!(
        g.finish(&stale.id, Some(&code), Consent::ReceivePatches),
        Err("invalid_scope")
    );
    for choice in [Consent::Operate, Consent::Receive] {
        let review = g.begin(ENDPOINT, &form).unwrap();
        assert_eq!(
            g.finish(&review.id, Some(&code), choice),
            Err("invalid_scope")
        );
    }
    let patch_review = g.begin(ENDPOINT, &form).unwrap();
    let replacement = g.invite(Offer::Operate).unwrap();
    assert_eq!(
        g.finish(&patch_review.id, Some(&replacement), Consent::Operate),
        Err("invalid_scope")
    );
    let code = g.invite(receiving(true)).unwrap();
    form.insert("scope".into(), READ.into());
    let review = g.begin(ENDPOINT, &form).unwrap();
    assert!(matches!(review.offer, Offer::Read));
    assert_eq!(
        g.finish(&review.id, Some(&code), Consent::ReceivePatches),
        Err("invalid_scope")
    );
}

#[test]
fn receiving_follows_only_its_approved_grant_until_downgrade_or_revocation() {
    check_receiving_lifetime(false, Consent::Receive);
    check_receiving_lifetime(true, Consent::ReceivePatches);
}

fn check_receiving_lifetime(patches: bool, choice: Consent) {
    let (g, form) = registered(true);
    let invitation = g.invite(receiving(patches)).unwrap();
    let request = approve(&g, &invitation, &form, choice);
    let stale = g.begin(ENDPOINT, &form).unwrap();
    assert!(matches!(stale.offer, Offer::Operate));
    assert!(g.finish(&stale.id, Some(&invitation), choice).is_err());
    let new_code = g.invite(Offer::Operate).unwrap();
    let mut wrong = request.clone();
    wrong.insert("client_id".into(), "another".into());
    assert_eq!(g.token(ENDPOINT, &wrong), Err(INVALID));
    let tokens = g.token(ENDPOINT, &request).unwrap();
    let grant = |tokens: &Value| {
        g.authenticate(tokens["access_token"].as_str().unwrap())
            .unwrap()
    };
    let first = grant(&tokens);
    assert!(first.operate);
    assert_eq!(first.session.import_from.as_deref(), Some(SOURCE));
    assert_eq!(first.session.receive_patches, patches);
    let renewed = refresh(&g, &form, &tokens, BOTH).unwrap();
    let next = grant(&renewed);
    assert!(!first.live());
    assert_eq!(next.session.receive_patches, patches);
    assert!(Arc::ptr_eq(&next.session, &first.session));
    let narrowed = refresh(&g, &form, &renewed, READ).unwrap();
    assert!(!next.live());
    let reader = grant(&narrowed);
    assert!(!reader.operate);
    assert!(reader.session.import_from.is_none());
    assert!(!reader.session.receive_patches);
    assert_eq!(refresh(&g, &form, &narrowed, BOTH), Err("invalid_scope"));
    let standard = approve(&g, &new_code, &form, Consent::Operate);
    assert!(
        grant(&g.token(ENDPOINT, &standard).unwrap())
            .session
            .import_from
            .is_none()
    );
    let invitation = g.invite(receiving(patches)).unwrap();
    let approved = approve(&g, &invitation, &form, choice);
    let receiving = g.token(ENDPOINT, &approved).unwrap();
    let active = grant(&receiving);
    assert_eq!(active.session.receive_patches, patches);
    g.revoke_all().unwrap();
    assert!(!active.live());
    assert_eq!(refresh(&g, &form, &receiving, BOTH), Err(INVALID));
}

#[test]
fn receiving_expires_with_the_invitation_code_and_session() {
    let (g, form) = registered(true);
    let invite = || g.invite(receiving(false)).unwrap();
    let code = invite();
    let review = g.begin(ENDPOINT, &form).unwrap();
    let expired = expiry(0).unwrap();
    g.lock().unwrap().invitation.as_mut().unwrap().expiry = expired;
    assert_eq!(
        g.finish(&review.id, Some(&code), Consent::Receive),
        Err(INVALID)
    );
    let request = approve(&g, &invite(), &form, Consent::Receive);
    g.lock().unwrap().approved[0].expiry = expired;
    assert_eq!(g.token(ENDPOINT, &request), Err(INVALID));
    let request = approve(&g, &invite(), &form, Consent::Receive);
    let tokens = g.token(ENDPOINT, &request).unwrap();
    let bearer = tokens["access_token"].as_str().unwrap();
    assert!(g.authenticate(bearer).is_some());
    g.lock().unwrap().active[0].expiry = expired;
    assert!(g.authenticate(bearer).is_none());
}

#[test]
fn receiving_can_be_narrowed_when_redeeming_an_authorization_code() {
    for (patches, choice) in [(false, Consent::Receive), (true, Consent::ReceivePatches)] {
        let (g, form) = registered(true);
        let invitation = g.invite(receiving(patches)).unwrap();
        let mut exchange = approve(&g, &invitation, &form, choice);
        exchange.insert("scope".into(), READ.into());
        let tokens = g.token(ENDPOINT, &exchange).unwrap();
        let grant = g
            .authenticate(tokens["access_token"].as_str().unwrap())
            .unwrap();
        assert!(!grant.operate);
        assert!(grant.session.import_from.is_none());
        assert!(!grant.session.receive_patches);
    }
}

#[test]
fn token_rotation_keeps_one_session_and_revocation_invalidates_grants() {
    let (g, request) = exchange(Consent::Operate);
    let tokens = g.token(ENDPOINT, &request).unwrap();
    assert!(g.token(ENDPOINT, &request).is_err());
    let token = tokens["access_token"].as_str().unwrap();
    let first = g.authenticate(token).unwrap();
    assert!(first.operate);
    let refresh = Form::from([
        ("client_id".into(), request["client_id"].clone()),
        ("grant_type".into(), "refresh_token".into()),
        ("resource".into(), ENDPOINT.into()),
        (
            "refresh_token".into(),
            tokens["refresh_token"].as_str().unwrap().into(),
        ),
    ]);
    let mut limited = refresh.clone();
    limited.insert("scope".into(), "terminal:write".into());
    assert_eq!(g.token(ENDPOINT, &limited), Err("invalid_scope"));
    limited.insert("scope".into(), READ.into());
    let new = g.token(ENDPOINT, &limited).unwrap();
    assert_eq!(new["scope"], READ);
    let second = new["access_token"].as_str().unwrap();
    assert!(
        g.authenticate(second)
            .is_some_and(|s| Arc::ptr_eq(&first.session, &s.session))
    );
    assert!(g.authenticate(token).is_none());
    assert!(!g.authenticate(second).unwrap().operate);
    let mut expanded = refresh.clone();
    expanded.insert(
        "refresh_token".into(),
        new["refresh_token"].as_str().unwrap().into(),
    );
    expanded.insert("scope".into(), BOTH.into());
    assert_eq!(g.token(ENDPOINT, &expanded), Err("invalid_scope"));
    assert!(g.token(ENDPOINT, &refresh).is_err());
    assert!(g.authenticate(second).is_none());
}

#[test]
fn access_can_be_narrowed_at_consent_and_cross_protocol_tokens_never_work() {
    let (g, request) = exchange(Consent::Read);
    let tokens = g.token(ENDPOINT, &request).unwrap();
    assert_eq!(tokens["scope"], READ);
    assert!(
        !g.authenticate(tokens["access_token"].as_str().unwrap())
            .unwrap()
            .operate
    );
    assert!(
        g.authenticate(tokens["refresh_token"].as_str().unwrap())
            .is_none()
    );
    g.revoke_all().unwrap();
    assert!(
        g.authenticate(tokens["access_token"].as_str().unwrap())
            .is_none()
    );
    assert!(g.authenticate(&request["code"]).is_none());
    assert!(g.authenticate(&secret()).is_none());
}

#[test]
fn only_explicit_safe_callbacks_can_be_registered() {
    let g = Grants::default();
    for url in [
        "http://host.invalid/cb",
        "https://user@host.invalid",
        "https://host.invalid/cb#secret",
        "https://host.invalid/cb?code=already_set",
        "data:text/html,foo",
        "file:///tmp/test",
        "http://localhost.example.org",
        "https://host.invalid/\r\n",
    ] {
        assert!(g.register(json!({"redirect_uris":[url]})).is_err(), "{url}");
    }
    for callback in [
        CALLBACK,
        "http://localhost:3333/ok",
        "https://example.org/auth",
        "http://[::1]:3000/cb",
    ] {
        assert!(
            g.register(json!({"redirect_uris":[callback]})).is_ok(),
            "{callback}"
        );
    }
}
