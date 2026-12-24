//! Fake CLIs for the tests that drive a thread.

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
