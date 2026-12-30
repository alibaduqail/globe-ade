#![allow(clippy::disallowed_methods, clippy::unwrap_used)]

use super::super::{Problem, Tailscale};
use serde_json::{Value, json};
use std::fs;

const SITE: &str = "studio.tail-net.ts.net:8790";

fn fixture(before: Value, active: Value) -> (tempfile::TempDir, Tailscale) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let cli = path.join("tailscale");
    globe_testing::script(&cli, include_str!("stand-in.sh"));
    let ready = json!({"BackendState":"Running","Self":{"DNSName":"Studio.tail-net.ts.net.","CapMap":{"https":null}}});
    for (name, body) in [("status", ready), ("before", before), ("active", active)] {
        fs::write(path.join(name), body.to_string()).unwrap();
    }
    (dir, Tailscale::at(cli))
}

fn rule() -> Value {
    json!({"TCP":{"8790":{"HTTPS":true}},"Web":{SITE:{"Handlers":{"/":{"Proxy":"http://127.0.0.1:4000"}}}}})
}

#[test]
fn the_lease_owns_only_its_foreground_session() {
    let other = json!({"TCP":{"9999":{"TCPForward":"127.0.0.1:9000"}}});
    let mut active = other.clone();
    active["Foreground"] = json!({"owned":rule()});
    let (dir, client) = fixture(other, active);
    let origin = client.private_origin(8790).unwrap();
    assert_eq!(origin, format!("https://{SITE}"));
    let lease = client.forward_private(8790, 4000).unwrap();
    assert_eq!(lease.origin(), origin);
    assert!(lease.is_alive());
    assert_eq!(
        client.forward_private(8790, 4000).err(),
        Some(Problem::PortInUse)
    );
    drop(lease);
    let calls = fs::read_to_string(dir.path().join("calls")).unwrap();
    assert_eq!(
        calls
            .lines()
            .filter(|line| line.starts_with("serve --"))
            .collect::<Vec<_>>(),
        ["serve --https=8790 http://127.0.0.1:4000"]
    );
    assert!(!calls.contains(" off") && !calls.contains("--bg"));
    // A second lease can bind immediately after the previous child was reaped.
    drop(client.forward_private(8790, 4000).unwrap());
}

#[test]
fn existing_handlers_and_funnel_are_never_modified() {
    for (before, problem) in [
        (rule(), Problem::PortInUse),
        (json!({"TCP":{"8790":{"HTTPS":true}}}), Problem::PortInUse),
        (json!({"Foreground":{"user":rule()}}), Problem::PortInUse),
        (
            json!({"Web":{"other.ts.net:8790":{"Handlers":{"/other":{"Text":"user"}}}}}),
            Problem::PortInUse,
        ),
        (json!({"AllowFunnel":{SITE:true}}), Problem::Funnel),
        (
            json!({"Foreground":{"user":{"AllowFunnel":{SITE:true}}}}),
            Problem::Funnel,
        ),
        (
            json!({"Services":{"svc:build":{"AllowFunnel":{SITE:true}}}}),
            Problem::Funnel,
        ),
        (
            json!({"Web":{"other.ts.net:443":{"Handlers":{"/existing":{"Proxy":"http://localhost:4000/app"}}}},
                "AllowFunnel":{"other.ts.net:443":true}}),
            Problem::Funnel,
        ),
        (
            json!({"Foreground":{"admin":{"TCP":{"9999":{"TCPForward":"127.0.0.1:4000"}}}}}),
            Problem::PortInUse,
        ),
        (
            json!({"Foreground":{"admin":{"Services":{"svc:shared":{"TCP":{"8790":{"HTTPS":true}}}}}}}),
            Problem::PortInUse,
        ),
        (json!({"Foreground":[]}), Problem::Failed),
    ] {
        let (dir, client) = fixture(before, Value::Null);
        assert_eq!(client.forward_private(8790, 4000).err(), Some(problem));
        assert!(
            !fs::read_to_string(dir.path().join("calls"))
                .unwrap()
                .contains("serve --")
        );
    }
}

#[test]
fn a_racing_or_public_handler_is_rejected_and_our_child_is_reaped() {
    let mut wrong = rule();
    wrong["Web"][SITE]["Handlers"]["/"]["Proxy"] = json!("http://127.0.0.1:4001");
    let mut ambiguous = rule();
    ambiguous["Web"][SITE]["Handlers"]["/"]["Path"] = json!("/not-a-proxy");
    let mut plain = rule();
    plain["TCP"]["8790"] = json!({"HTTP":true});
    let mut extra = rule();
    extra["Web"][SITE]["Handlers"]["/debug"] = json!({"Text":"another app"});
    for actual in [
        rule(),
        json!({"Foreground":{"session":wrong}}),
        json!({"Foreground":{"session":plain}}),
        json!({"Foreground":{"session":ambiguous}}),
        json!({"Foreground":{"session":extra}}),
        json!({"Foreground":{"a":rule(),"b":rule()}}),
        json!({"Foreground":{"session":rule()},"AllowFunnel":{SITE:true}}),
    ] {
        let (dir, client) = fixture(Value::Null, actual);
        assert!(client.forward_private(8790, 4000).is_err());
        let calls = fs::read_to_string(dir.path().join("calls")).unwrap();
        assert!(!calls.contains(" off") && !calls.contains("--bg"));
        fs::write(
            dir.path().join("active"),
            json!({"Foreground":{"owned":rule()}}).to_string(),
        )
        .unwrap();
        drop(client.forward_private(8790, 4000).unwrap());
    }
}

#[test]
fn missing_certificates_permissions_and_invalid_origins_fail_closed() {
    let (dir, client) = fixture(Value::Null, Value::Null);
    fs::write(dir.path().join("denied"), "").unwrap();
    assert_eq!(
        client.forward_private(8790, 4000).err(),
        Some(Problem::PermissionDenied)
    );
    for (node, problem) in [
        (json!({"BackendState":"NeedsLogin"}), Problem::NotSignedIn),
        (json!({"BackendState":"Stopped"}), Problem::NotRunning),
        (
            json!({"Self":{"DNSName":"name.tail.ts.net","CapMap":{"ssh":null}}}),
            Problem::HttpsOff,
        ),
        (
            json!({"Self":{"DNSName":"wrong.domain.example"}}),
            Problem::Failed,
        ),
        (
            json!({"Self":{"DNSName":"invalid..ts.net"}}),
            Problem::Failed,
        ),
    ] {
        fs::write(dir.path().join("status"), node.to_string()).unwrap();
        assert_eq!(client.private_origin(8790), Err(problem));
    }
}

#[test]
fn an_owner_that_disappears_releases_its_foreground_session() {
    let (_dir, client) = fixture(Value::Null, json!({"Foreground":{"owned":rule()}}));
    let lease = client.forward_private(8790, 4000).unwrap();
    // Close only the owner's socket. Nothing in the parent kills the process.
    let mut serving = lease.child.lock().unwrap();
    serving.owner.shutdown(std::net::Shutdown::Write).unwrap();
    serving
        .owner
        .set_read_timeout(Some(std::time::Duration::from_secs(4)))
        .unwrap();
    let mut byte = [0];
    assert_eq!(
        std::io::Read::read(&mut serving.owner, &mut byte).unwrap(),
        0
    );
    drop(serving);
    drop(client.forward_private(8790, 4000).unwrap());
    drop(lease);
}
