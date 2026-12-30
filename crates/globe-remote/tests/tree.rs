//! The listener will run where there is no window, and on no second runtime.

use globe_core::process::{self, Leftovers, Limit};
use std::{
    process::{Command, Stdio},
    time::Duration,
};

#[test]
fn nothing_the_listener_builds_on_is_gpui_or_tokio() {
    let mut cargo = Command::new(env!("CARGO"));
    cargo
        .args(["tree", "--locked", "--offline", "-p", "globe-remote"])
        .args(["-e", "normal", "--prefix", "none"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = process::capture(
        &mut cargo,
        Duration::from_secs(60),
        Limit::Complete(1 << 20),
        Leftovers::Stop,
        |_| false,
    )
    .expect("run cargo tree");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let tree = String::from_utf8_lossy(&output.stdout);
    let packages = tree
        .lines()
        .filter_map(|line| line.split_ascii_whitespace().next());
    assert!(
        packages.clone().any(|name| name == "globe-engine"),
        "{tree}"
    );
    let unwanted: Vec<_> = packages
        .filter(|name| name.contains("gpui") || name.contains("tokio"))
        .collect();
    assert!(unwanted.is_empty(), "{unwanted:?}");
}
