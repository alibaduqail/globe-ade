//! The engine runs where there is no window, so nothing it builds on may need one.

use globe_core::process::{self, Leftovers, Limit};
use std::{
    process::{Command, Stdio},
    time::Duration,
};

#[test]
fn nothing_the_engine_builds_on_is_gpui() {
    let mut cargo = Command::new(env!("CARGO"));
    cargo
        .args(["tree", "--locked", "--offline", "-p", "globe-engine"])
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
    assert!(packages.clone().any(|name| name == "globe-core"), "{tree}");
    let windowed: Vec<_> = packages.filter(|name| name.contains("gpui")).collect();
    assert!(windowed.is_empty(), "{windowed:?}");
}
