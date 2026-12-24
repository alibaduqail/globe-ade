//! What the listener asks of `tailscale`, against a stand-in for it.

#![allow(clippy::disallowed_methods, clippy::unwrap_used)]

use globe_remote::{Problem, Tailscale};
use serde_json::{Value, json};
use std::{fs, path::Path};
use tempfile::TempDir;

const NAME: &str = "studio.tail-net.ts.net";
const HTTPS: u16 = 8790;

/// A computer that is signed in, with HTTPS on and nothing served.
fn computer() -> (TempDir, Tailscale) {
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("tailscale");
    globe_testing::script(&program, include_str!("fake-tailscale.sh"));
    status(dir.path(), "Running", &json!({"https": null}));
    (dir, Tailscale::at(program))
}

fn status(dir: &Path, state: &str, capabilities: &Value) {
    let status = json!({"BackendState": state, "Self": {
        "DNSName": format!("{NAME}."), "CapMap": capabilities,
    }});
    fs::write(dir.join("status.json"), status.to_string()).unwrap();
}

fn serves(dir: &Path, config: &Value) {
    fs::write(dir.join("serve.json"), config.to_string()).unwrap();
}

/// A handler at the root of our port, sending to this address.
fn handler(proxy: &str) -> Value {
    json!({"TCP": {"8790": {"HTTPS": true}},
        "Web": {format!("{NAME}:8790"): {"Handlers": {"/": {"Proxy": proxy}}}}})
}

fn served(dir: &Path) -> Value {
    let text = fs::read_to_string(dir.join("serve.json")).unwrap_or_else(|_| "{}".into());
    serde_json::from_str(&text).unwrap()
}

/// The commands that changed something.
fn changes(dir: &Path) -> Vec<String> {
    let calls = fs::read_to_string(dir.join("calls")).unwrap_or_default();
    let changed = calls
        .lines()
        .filter(|line| line.starts_with("serve ") && *line != "serve status --json");
    changed.map(str::to_owned).collect()
}

#[test]
fn a_port_is_published_once_and_removed_again() {
    let (dir, tailscale) = computer();
    let name = tailscale.publish(HTTPS, 4000, &[], || {}).unwrap();
    assert_eq!(name, NAME);
    assert_eq!(served(dir.path()), handler("http://127.0.0.1:4000"));
    // Already right, so nothing is changed.
    tailscale.publish(HTTPS, 4000, &[], || {}).unwrap();
    tailscale.unpublish(HTTPS, &[4000]).unwrap();
    assert_eq!(served(dir.path()), json!({}));
    tailscale.unpublish(HTTPS, &[4000]).unwrap();
    assert_eq!(
        changes(dir.path()),
        [
            "serve --bg --https=8790 http://127.0.0.1:4000",
            "serve --https=8790 --set-path=/ off",
        ]
    );
}

#[test]
fn a_handler_left_at_an_old_port_of_ours_is_repaired() {
    let (dir, tailscale) = computer();
    serves(dir.path(), &handler("http://127.0.0.1:4000"));
    tailscale.publish(HTTPS, 5000, &[4000], || {}).unwrap();
    assert_eq!(served(dir.path()), handler("http://127.0.0.1:5000"));
}

#[test]
fn a_handler_that_is_not_ours_is_left_alone() {
    let (dir, tailscale) = computer();
    let theirs = handler("http://127.0.0.1:3000");
    serves(dir.path(), &theirs);
    let refused = tailscale.publish(HTTPS, 5000, &[4000], || {});
    assert_eq!(refused, Err(Problem::PortInUse));
    tailscale.unpublish(HTTPS, &[4000, 5000]).unwrap();
    assert_eq!(served(dir.path()), theirs);
    assert_eq!(changes(dir.path()), <[&str; 0]>::default());
}

#[test]
fn funnel_is_refused_and_our_handler_comes_off() {
    let (dir, tailscale) = computer();
    let mut public = handler("http://127.0.0.1:4000");
    public["AllowFunnel"] = json!({format!("{NAME}:8790"): true});
    serves(dir.path(), &public);
    let refused = tailscale.publish(HTTPS, 4000, &[], || {});
    assert_eq!(refused, Err(Problem::Funnel));
    assert_eq!(served(dir.path()), json!({}));

    // Funnel on a port that serves something else: that is not ours to remove.
    let mut public = handler("http://127.0.0.1:3000");
    public["AllowFunnel"] = json!({format!("{NAME}:8790"): true});
    serves(dir.path(), &public);
    let refused = tailscale.publish(HTTPS, 4000, &[], || {});
    assert_eq!(refused, Err(Problem::Funnel));
    assert_eq!(served(dir.path()), public);
}

#[test]
fn a_network_that_is_not_ready_is_named_and_not_touched() {
    let (dir, tailscale) = computer();
    let ready = json!({"https": null});
    for (state, capabilities, problem) in [
        ("NeedsLogin", &ready, Problem::NotSignedIn),
        ("Stopped", &ready, Problem::NotRunning),
        ("Running", &json!({"ssh": null}), Problem::HttpsOff),
    ] {
        status(dir.path(), state, capabilities);
        assert_eq!(tailscale.publish(HTTPS, 4000, &[], || {}), Err(problem));
    }
    let daemon = "failed to connect to local tailscaled; it doesn't appear to be running";
    fs::write(dir.path().join("fail"), daemon).unwrap();
    let refused = tailscale.publish(HTTPS, 4000, &[], || {});
    assert_eq!(refused, Err(Problem::NotRunning));
    assert_eq!(changes(dir.path()), <[&str; 0]>::default());

    let missing = Tailscale::at(dir.path().join("no-such-program"));
    let refused = missing.publish(HTTPS, 4000, &[], || {});
    assert_eq!(refused, Err(Problem::NotInstalled));
}

#[test]
fn a_program_that_never_answers_counts_as_not_running() {
    let (dir, tailscale) = computer();
    fs::write(dir.path().join("hangs"), "").unwrap();
    let refused = tailscale.publish(8790, 50_000, &[], || panic!("nothing is served"));
    assert_eq!(refused, Err(Problem::NotRunning));
}

#[test]
fn success_is_believed_only_when_the_handler_is_there() {
    let (dir, tailscale) = computer();
    fs::write(dir.path().join("serve-ignored"), "").unwrap();
    let ignored = tailscale.publish(HTTPS, 4000, &[], || {});
    assert_eq!(ignored, Err(Problem::Failed));
    // A handler that will not go is reported, not forgotten.
    serves(dir.path(), &handler("http://127.0.0.1:4000"));
    let stuck = tailscale.unpublish(HTTPS, &[4000]);
    assert_eq!(stuck, Err(Problem::Failed));

    fs::remove_file(dir.path().join("serve-ignored")).unwrap();
    fs::remove_file(dir.path().join("serve.json")).unwrap();
    let denied = "Access denied: serve config denied";
    fs::write(dir.path().join("serve-fails"), denied).unwrap();
    let refused = tailscale.publish(HTTPS, 4000, &[], || {});
    assert_eq!(refused, Err(Problem::PermissionDenied));
}
