//! Fake CLIs for the tests that drive a thread.

// Each test file uses a part of the helpers.
#![allow(dead_code)]

use std::path::Path;

/// Keeps the recorded result back until the file `release` is there.
pub const RESULT: (&str, &str) = (r#""type":"result""#, "release");

/// A CLI that says what the recorded one said, and waits where it waited. Each
/// of `holds` names a file to wait for, before the first later line that has
/// its text.
pub fn replay(fixture: &str, mut holds: &[(&str, &str)]) -> String {
    let mut script = String::from("#!/bin/sh\nset -eu\n");
    for line in fixture.lines() {
        let step: serde_json::Value = serde_json::from_str(line).unwrap();
        let message = &step["msg"];
        match step["dir"].as_str() {
            Some("in") => {
                script.push_str("IFS= read -r line\nprintf '%s\\n' \"$line\" >> received\n");
            }
            Some("out") => {
                let message = message.to_string();
                if let Some(((text, file), rest)) = holds.split_first()
                    && message.contains(text)
                {
                    script.push_str(&format!("while [ ! -f {file} ]; do sleep 0.01; done\n"));
                    holds = rest;
                }
                let message = message.replace('\'', "'\\''");
                script.push_str(&format!("printf '%s\\n' '{message}'\n"));
            }
            _ => {}
        }
    }
    script
}

const TEXT: &str = include_str!("../../../../fixtures/claude-code/text.jsonl");

/// The reply's first part ends here. A turn waits there for `go`.
pub const HALF: &str = "check out a";

/// A CLI that answers every prompt with the recorded reply, and waits in the
/// middle of each until the file `go`, or `go` and the turn's number, is in the
/// folder `gates`. A thread may run in a worktree of its own.
pub fn talker(gates: &Path) -> String {
    let outs: Vec<String> = TEXT
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter(|step| step["dir"] == "out")
        .map(|step| step["msg"].to_string().replace('\'', "'\\''"))
        .collect();
    let half = outs.iter().position(|m| m.contains(" second (")).unwrap();
    let print = |lines: &[String]| format!("printf '%s\\n' '{}'\n", lines.join("' '"));
    let gates = gates.display();
    format!(
        "#!/bin/sh\nn=0\nwhile IFS= read -r line; do\n\
         case \"$line\" in *'\"type\":\"user\"'*) ;; *) continue ;; esac\n\
         {}while [ ! -f '{gates}/go'$n ] && [ ! -f '{gates}/go' ]; do sleep 0.01; done\n{}\
         n=$((n+1))\ndone\n",
        print(&outs[..half]),
        print(&outs[half..]),
    )
}
