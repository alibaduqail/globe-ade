//! Check a proposed policy without loading the installed one. A broken
//! installation must still let an administrator diagnose or replace it.
use globe_core::policy::{self, Policy};
use std::{ffi::OsString, path::Path, process::ExitCode};

const HELP: &str = "Globe managed policy

  globe policy check FILE [--json]   Validate a JSON policy or managed preferences plist
  globe policy show [--json]         Read this machine’s policy in a fresh process
  globe policy settings             List supported native policy keys

Restart Globe and its local service to load changes in running processes.";

const SETTINGS: &str =
    "Use schemaVersion 1 and a nonempty organization. supportUrl may be a public HTTPS URL.

Settings take a value and a locked flag.
  defaultRuntimeMode
  enableAgentBrowserAccess, linkedEnvironmentsEnabled, mcpGatewayEnabled (locked false values only)

Limits
  maxRuntimeMode · approval-required, auto-accept-edits, auto, full-access
  clients · desktop, local-browser, remote
  connect, webhookTasks, telemetry, browserCookieImport, previewTunnel
  worktreeLayoutCommands, linkedEnvironments, mcpGateway
  providers.allowedDrivers · claudeAgent, codex, cursor, opencode, githubCopilot,
    antigravity, kiro, fx, pi, muse, acpRegistry
  providers.instances · claudeAgent and codex support absolute binaryPath pins.
    Claude also accepts CLAUDE_CODE_USE_BEDROCK, CLAUDE_CODE_USE_VERTEX and
    CLAUDE_CODE_USE_FOUNDRY as managed routing flags (0 or 1).
  updates.mode · auto, off
  updates.allowNightly

Only restrictions with a native equivalent are accepted. A mode cap blocks
custom ACP commands and agents that cannot guarantee that cap. The cursor driver
is Grok Build. Generic ACP commands use acpRegistry. An allowlist disables API
text generators. Signed policy pointers, update feeds and launchArgs are unsupported.";

pub(super) fn entry(args: &[OsString]) -> Option<ExitCode> {
    let result = match args {
        [cmd, rest @ ..] if cmd == "policy" => execute(rest),
        [flag] if flag == "--help" || flag == "-h" || flag == "-V" || flag == "--version" => {
            return None;
        }
        _ => match policy::initialize() {
            Ok(_) => return None,
            Err(why) => Err(why),
        },
    };
    Some(match result {
        Ok(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(why) => {
            eprintln!("Globe could not apply the managed policy. {why}");
            ExitCode::FAILURE
        }
    })
}

fn execute(args: &[OsString]) -> Result<String, String> {
    let json = args.last().is_some_and(|arg| arg == "--json");
    let words = if json { &args[..args.len() - 1] } else { args };
    let candidate;
    let selected = match words {
        [] => return Ok(HELP.into()),
        [flag] if flag == "-h" || flag == "--help" => return Ok(HELP.into()),
        [cmd] if cmd == "settings" && !json => return Ok(SETTINGS.into()),
        [cmd] if cmd == "show" || cmd == "status" => policy::initialize()?,
        [cmd, file] if cmd == "check" => {
            candidate = Policy::check_file(Path::new(file))?;
            &candidate
        }
        _ => return Err(HELP.into()),
    };
    if json {
        return Ok(selected.summary().to_string());
    }
    Ok(selected.description().join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_validates_only_the_candidate_and_does_not_print_environment_data() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("candidate.json");
        let args = ["check".into(), path.as_os_str().to_owned(), "--json".into()];
        std::fs::write(&path,r#"{"schemaVersion":1,"organization":"Acme","limits":{"providers":{"instances":{"claudeAgent":{"locked":true,"binaryPath":"/opt/private/claude","environment":[{"name":"CLAUDE_CODE_USE_BEDROCK","value":"1"}]}}}}}"#).unwrap();
        let result = execute(&args).unwrap();
        assert!(result.contains("Acme") && result.contains("fingerprint"));
        assert!(!result.contains("/opt/private") && !result.contains("BEDROCK"));
        std::fs::write(&path,r#"{"schemaVersion":1,"organization":"Acme","remote":{"url":"https://example.com/private"}}"#).unwrap();
        let error = execute(&args).unwrap_err();
        assert!(error.contains("remote") && !error.contains("private"));
    }
}
