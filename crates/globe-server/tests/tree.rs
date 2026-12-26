//! A server has no screen, so its program may not need the libraries of one.

use globe_core::process::{self, Leftovers, Limit};
use std::{
    process::{Command, Stdio},
    time::Duration,
};

#[test]
fn the_server_links_nothing_that_needs_a_screen() {
    let mut cargo = Command::new(env!("CARGO"));
    cargo
        .args(["tree", "--locked", "--offline", "-p", "globe-server"])
        .args(["-e", "normal", "--prefix", "none"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let limit = Limit::Complete(1 << 20);
    let minute = Duration::from_secs(60);
    let output = process::capture(&mut cargo, minute, limit, Leftovers::Stop, |_| false)
        .expect("run cargo tree");
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{error}");
    let tree = String::from_utf8_lossy(&output.stdout);
    assert!(tree.contains("globe-host"), "{tree}");
    let screen = ["gpui", "x11", "xcb", "wayland", "font", "winit", "tokio"];
    let found: Vec<_> = tree
        .lines()
        .filter(|line| screen.iter().any(|name| line.contains(name)))
        .collect();
    assert!(found.is_empty(), "{found:?}");
}
