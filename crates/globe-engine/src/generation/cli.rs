//! One-shot requests only. The prompt leaves on stdin and never appears
//! in process arguments or files. An older CLI must fail on unknown flags.
use super::{Generator, Provider, Purpose, Result, Value};
use globe_core::process::{self, Leftovers, Limit};
use std::{
    io::{Write, pipe},
    path::PathBuf,
    process::Stdio,
    time::Duration,
};

const FAILED: &str = "The CLI could not generate text. Check the model, sign-in and CLI version.";
const INVALID: &str = "The CLI returned no usable answer.";

pub(super) fn run(
    generator: &Generator,
    program: PathBuf,
    purpose: Purpose,
    source: &str,
) -> Result<String> {
    generator.validate(false)?;
    let prompt = purpose.prompt(source)?;
    let mut command = generator
        .provider
        .account()
        .ok_or(INVALID)?
        .command(program)
        .map_err(|_| super::DISABLED)?;
    match generator.provider {
        Provider::ClaudeCode => {
            command.args([
                "--print",
                "--output-format",
                "json",
                "--setting-sources",
                "",
                "--safe-mode",
                "--no-session-persistence",
                "--disable-slash-commands",
                "--strict-mcp-config",
                "--tools",
                "",
                "--disallowedTools",
                "mcp__*",
                "--permission-mode",
                "dontAsk",
                "--settings",
                r#"{"disableAllHooks":true}"#,
                "--max-turns",
                "1",
                "--model",
                &generator.model,
            ]);
        }
        Provider::Codex => {
            command.args([
                "exec",
                "--json",
                "--ephemeral",
                "--skip-git-repo-check",
                "--ignore-user-config",
                "--ignore-rules",
                "--sandbox",
                "read-only",
                "--model",
                &generator.model,
            ]);
            for option in [
                "features.shell_tool=false",
                "features.multi_agent=false",
                "features.plugins=false",
                "features.connectors=false",
                "features.apps=false",
                "features.codex_hooks=false",
                "features.hooks=false",
                "features.memories=false",
                r#"web_search="disabled""#,
                r#"approval_policy="never""#,
            ] {
                command.args(["--config", option]);
            }
            command.arg("-");
        }
        _ => return Err(INVALID),
    }
    let (read, mut write) = pipe().map_err(|_| FAILED)?;
    command
        .stdin(Stdio::from(read))
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let output = std::thread::scope(|scope| {
        let sent = scope.spawn(move || write.write_all(prompt.as_bytes()));
        let result = process::capture(
            &mut command,
            Duration::from_secs(60),
            Limit::Complete(2 << 20),
            Leftovers::Stop,
            |_| false,
        );
        drop(command);
        sent.join().map_err(|_| FAILED)?.map_err(|_| FAILED)?;
        result.map_err(|_| FAILED)
    })?;
    if !output.status.success() {
        return Err(FAILED);
    }
    let bytes = &output.stdout;
    if generator.provider == Provider::ClaudeCode {
        let reply: Value = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
        if reply["type"] != "result" || reply["is_error"] != false || reply["subtype"] != "success"
        {
            return Err(INVALID);
        }
        return purpose.output(reply["result"].as_str().ok_or(INVALID)?);
    }
    let mut answer = None;
    let mut complete = false;
    for line in bytes.split(|&b| b == b'\n').filter(|s| !s.is_empty()) {
        let event: Value = serde_json::from_slice(line).map_err(|_| INVALID)?;
        match event["type"].as_str() {
            Some("item.completed") if event["item"]["type"] == "agent_message" => {
                answer = Some(purpose.output(event["item"]["text"].as_str().ok_or(INVALID)?)?);
            }
            Some("turn.completed") => complete = true,
            Some("thread.started" | "turn.started") => {}
            Some("item.started" | "item.completed" | "item.updated")
                if matches!(
                    event["item"]["type"].as_str(),
                    Some("reasoning" | "agent_message")
                ) => {}
            _ => return Err(INVALID),
        }
    }
    if !complete {
        return Err(INVALID);
    }
    answer.ok_or(INVALID)
}
