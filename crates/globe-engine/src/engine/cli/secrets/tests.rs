use super::*;
use serde_json::json;
use std::{
    fs,
    os::unix::fs::{MetadataExt, symlink},
};

#[test]
fn requests_describe_fields_but_cannot_supply_their_values() {
    let mut wire = json!({
        "label":"Test account", "reason":"Sign in to the fixture", "clientRequestId":"retry",
        "url":"https://example.invalid/setup", "timeoutMs":1500,
        "fields":[{"name":"account", "label":"Account", "secret":false},
                  {"name":"pin", "label":"PIN", "optional":true}]
    });
    let request: Request = serde_json::from_value(wire.clone()).unwrap();
    request.validate().unwrap();
    assert_eq!(request.timeout(), Duration::from_millis(1500));
    assert!(request.delivery() == Delivery::File);
    assert_eq!(serde_json::to_value(&request).unwrap(), wire);
    wire["value"] = json!("fixture-never-deliver");
    assert!(serde_json::from_value::<Request>(wire.clone()).is_err());
    wire.as_object_mut().unwrap().remove("value");
    wire["fields"][0]["value"] = json!("fixture-never-deliver");
    assert!(serde_json::from_value::<Request>(wire).is_err());
}

#[test]
fn invalid_metadata_cannot_disguise_the_destination_or_change_delivery() {
    for extra in [
        json!({"url":"file:///tmp/example"}),
        json!({"url":"https://account@example.invalid"}),
        json!({"label":"unsafe\u{202e}name"}),
        json!({"placeholder":"hidden\u{200b}text"}),
        json!({"reason":"misleading\u{061c}text"}),
        json!({"timeoutMs":999}),
        json!({"timeoutMs":3_600_001}),
        json!({"fields":[]}),
        json!({"fields":[{"name":"../pin","label":"PIN"}]}),
        json!({"fields":[{"name":"pin","label":"PIN"},{"name":"pin","label":"Other"}]}),
        json!({"fields":[{"name":"pin","label":"PIN"}],"delivery":"secretRef"}),
    ] {
        let mut wire = json!({"label":"Test", "reason":"Fixture"});
        wire.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        assert!(
            serde_json::from_value::<Request>(wire)
                .unwrap()
                .validate()
                .is_err()
        );
    }
}

fn local() -> Scope {
    Scope {
        project: "fixture".into(),
        thread: "origin".into(),
        agent: 1,
        turn: 4,
    }
}

fn answer(text: &str) -> Option<Secret> {
    Some(Secret::new(text.as_bytes().to_vec()).unwrap())
}

#[test]
fn only_the_requesting_run_can_spend_a_pairing_code_once() {
    let request: Request =
        serde_json::from_value(json!({"label":"Pair", "reason":"Fixture"})).unwrap();
    for invalid in ["secret", "12345", "1234567", "123 45"] {
        assert!(
            request
                .approve(local(), vec![answer(invalid)], None)
                .is_err()
        );
    }
    let (mut grant, reply) = request
        .approve(local(), vec![answer("730814")], None)
        .unwrap();
    let token = reply["secretRef"].as_str().unwrap();
    assert_eq!(reply, json!({"status":"saved","secretRef":token}));
    assert!(!reply.to_string().contains("730814"));
    let now = Instant::now();
    for wrong in [
        Scope {
            project: "other".into(),
            ..local()
        },
        Scope {
            thread: "sibling".into(),
            ..local()
        },
        Scope {
            agent: 2,
            ..local()
        },
        Scope { turn: 5, ..local() },
    ] {
        assert!(grant.take_pairing(&wrong, token, now).is_none());
    }
    assert!(grant.take_pairing(&local(), "another", now).is_none());
    let value = grant.take_pairing(&local(), token, now).unwrap();
    assert_eq!(value.as_bytes(), b"730814");
    assert!(grant.take_pairing(&local(), token, now).is_none());
    let (mut expired, reply) = request
        .approve(local(), vec![answer("393229")], None)
        .unwrap();
    let deadline = expired.expires();
    assert!(
        expired
            .take_pairing(&local(), reply["secretRef"].as_str().unwrap(), deadline)
            .is_none()
    );
}

#[test]
fn retrying_a_live_approval_returns_the_same_handle_without_another_use() {
    let mut request: Request = serde_json::from_value(json!({
        "label":"Pair", "reason":"Fixture", "clientRequestId":"retry"
    }))
    .unwrap();
    let (mut grant, reply) = request
        .approve(local(), vec![answer("631089")], None)
        .unwrap();
    let now = Instant::now();
    let other = Scope { turn: 5, ..local() };
    assert!(grant.retry(&other, &request, now).is_none());
    assert!(grant.retry(&local(), &request, grant.expires()).is_none());
    request.delivery = Some(Delivery::File);
    assert!(grant.retry(&local(), &request, now).unwrap().is_err());
    request.delivery = None;
    assert_eq!(
        grant.retry(&local(), &request, now).unwrap().unwrap(),
        reply
    );
    let reference = reply["secretRef"].as_str().unwrap();
    assert!(grant.take_pairing(&local(), reference, now).is_some());
    assert!(grant.retry(&local(), &request, now).is_none());
}

#[test]
fn file_delivery_needs_separate_consent_and_removes_only_its_private_files() {
    let root = tempfile::tempdir().unwrap();
    let request: Request = serde_json::from_value(json!({
        "label":"Fixture", "reason":"Fixture",
        "fields":[{"name":"required","label":"Required"},{"name":"extra","label":"Extra","optional":true}]
    })).unwrap();
    let answers = || vec![answer(" fixture-private "), None];
    assert!(request.approve(local(), answers(), None).is_err());
    assert!(
        request
            .approve(
                local(),
                vec![None, answer("wrong-field")],
                Some(root.path())
            )
            .is_err()
    );
    assert!(fs::read_dir(root.path()).unwrap().next().is_none());
    let (mut grant, reply) = request
        .approve(local(), answers(), Some(root.path()))
        .unwrap();
    let path = Path::new(reply["files"]["required"].as_str().unwrap());
    assert_eq!(reply, json!({"status":"saved", "files":{"required":path}}));
    assert!(!reply.to_string().contains("fixture-private"));
    assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
    assert_eq!(
        path.parent().unwrap().metadata().unwrap().mode() & 0o777,
        0o700
    );
    assert_eq!(fs::read(path).unwrap(), b" fixture-private ");
    assert!(
        grant
            .take_pairing(&local(), path.to_str().unwrap(), Instant::now())
            .is_none()
    );
    let other = path.with_file_name("keep-me");
    fs::write(&other, b"other").unwrap();
    let orphan = path.with_file_name(format!("{}.secret", Uuid::new_v4()));
    fs::write(&orphan, b"orphan").unwrap();
    let link = path.with_file_name(format!("{}.secret", Uuid::new_v4()));
    symlink(&other, &link).unwrap();
    cleanup(root.path());
    assert!(!orphan.exists());
    assert!(link.is_symlink() && other.exists() && path.exists());
    drop(grant);
    assert!(!path.exists() && other.exists());
}

#[test]
fn file_grants_do_not_follow_directory_links_or_unlink_a_replacement() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let request: Request = serde_json::from_value(json!({
        "label":"Fixture", "reason":"Fixture", "delivery":"file"
    }))
    .unwrap();
    let folder = root.path().join("secret-files");
    let save = || request.approve(local(), vec![answer("sample")], Some(root.path()));
    symlink(outside.path(), &folder).unwrap();
    assert!(save().is_err());
    assert!(fs::read_dir(outside.path()).unwrap().next().is_none());
    fs::remove_file(&folder).unwrap();
    let (grant, reply) = save().unwrap();
    let path = Path::new(reply["file"].as_str().unwrap());
    fs::remove_file(path).unwrap();
    fs::write(path, b"replacement").unwrap();
    drop(grant);
    assert_eq!(fs::read(path).unwrap(), b"replacement");
}
