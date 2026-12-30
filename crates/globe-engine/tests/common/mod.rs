//! Fake CLIs for the tests that drive a thread.

// Each test file uses a part of the helpers.
#![allow(dead_code)]

use std::path::Path;

/// Keeps the recorded result back until the file `release` is there.
pub const RESULT: (&str, &str) = (r#""type":"result""#, "release");

/// Waits for `file` as [`globe_testing::until`] does, but goes on without the program
/// that started it. An agent outlives a Globe that crashed, and the next one has to end
/// it. This one also ends once the test has removed its folder.
pub fn hold(file: &str) -> String {
    format!("while ! test -e {file}; do [ -d \"$PWD\" ] || exit 1; sleep 0.01; done\n")
}

/// A CLI that says what the recorded one said, and waits where it waited. Each
/// of `holds` names a file to wait for, before the first later line that has
/// its text.
pub fn replay(fixture: &str, holds: &[(&str, &str)]) -> String {
    playback(fixture, holds, "")
}

/// A provider can change files or exit with an error only after reading the
/// corresponding prompt. A process that exits first tests an unsent draft.
pub fn on_prompt(fixture: &str, work: &str) -> String {
    playback(fixture, &[], work)
}

fn playback(fixture: &str, mut holds: &[(&str, &str)], work: &str) -> String {
    let mut script = String::from("#!/bin/sh\nset -eu\n");
    for line in fixture.lines() {
        let step: serde_json::Value = serde_json::from_str(line).unwrap();
        let message = &step["msg"];
        match step["dir"].as_str() {
            Some("in") => {
                script.push_str("IFS= read -r line\n");
                if message["type"] == "user" {
                    // A fork can send instructions before the prompt in the recording.
                    script.push_str(
                        r#"case "$line" in
  *'"subtype":"initialize"'*) printf '%s\n' "$line" >> received; IFS= read -r line ;;
esac
"#,
                    );
                    script.push_str(work);
                    script.push('\n');
                }
                script.push_str("printf '%s\\n' \"$line\" >> received\n");
            }
            Some("out") => {
                let message = message.to_string();
                if let Some(((text, file), rest)) = holds.split_first()
                    && message.contains(text)
                {
                    script.push_str(&hold(file));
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

const LIMIT: &str = include_str!("../../../../fixtures/claude-code/usage-limit.jsonl");

/// An agent that the plan's limit stops at its first prompt. After that it answers.
pub fn limited() -> String {
    let plain = |fixture| {
        let script = replay(fixture, &[]);
        script.replacen("#!/bin/sh\nset -eu\n", "", 1)
    };
    let (limit, answer) = (plain(LIMIT), plain(TEXT));
    format!(
        "#!/bin/sh\nset -eu\nif [ ! -e stopped ]; then\ntouch stopped\n{limit}\nelse\n{answer}\nfi\n"
    )
}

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
         {}while [ ! -f '{gates}/go'$n ] && [ ! -f '{gates}/go' ]; do [ -d '{gates}' ] || exit 1; sleep 0.01; done\n{}\
         n=$((n+1))\ndone\n",
        print(&outs[..half]),
        print(&outs[half..]),
    )
}

/// A CLI that asks to run a command for each prompt and offers a rule with it,
/// except for a prompt that says `plain`. It finishes a reply once `release` is
/// there, and exits after one that says `leave`.
pub fn offering() -> String {
    let asks = |suggestions: serde_json::Value| {
        serde_json::json!({"type":"control_request","request_id":"REQUEST","request":{
            "subtype":"can_use_tool","tool_name":"Bash","tool_use_id":"call",
            "input":{"command":"git commit -m one"},
            "permission_suggestions":suggestions}})
    };
    let offered = asks(serde_json::json!([{"type":"addRules","behavior":"allow",
        "destination":"localSettings","rules":[{"toolName":"Bash","ruleContent":"git commit *"}]}]));
    let plain = asks(serde_json::json!([]));
    let init = serde_json::json!({"type":"system","subtype":"init","session_id":"s","model":"m","cwd":"/"});
    let result = serde_json::json!({"type":"result","subtype":"success","is_error":false,
        "session_id":"s","result":"ok","result_index":0});
    let until = globe_testing::until("release");
    format!(
        r#"#!/bin/sh
echo launch >> launches
n=0
while IFS= read -r line; do
  printf '%s\n' "$line" >> received
  n=$((n+1))
  case "$line" in
    *control_response*) {until}; printf '%s\n' '{result}' ;;
    *leave*) printf '%s\n' '{init}' '{result}'; exit 0 ;;
    *plain*) printf '%s\n' '{init}'; printf '%s\n' '{plain}' | sed "s/REQUEST/$$-$n/" ;;
    *) printf '%s\n' '{init}'; printf '%s\n' '{offered}' | sed "s/REQUEST/$$-$n/" ;;
  esac
done
"#
    )
}
