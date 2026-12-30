//! Local diagnostics and an interactive, explicitly confirmed triage session.
mod trace;

use crate::{diagnostics::Report, spaces::Settings};
use globe_core::{
    login_shell,
    policy::{self, Driver},
    runtime::Permissions,
};
use std::{
    ffi::{OsStr, OsString},
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

const HELP: &str = "Globe support

  globe diagnostics [--json] [--output FILE]
  globe triage [--agent claude|codex|antigravity] [--model ID] [--preview]
  globe trace summary [--base-dir DIR] [--since 30m|2h] [--limit N] [--json]

Use --base-dir DIR to inspect a different Globe profile. Reports exclude paths,
account details, conversations and log contents. --output saves private JSON
without overwriting an existing file. Triage shows the complete draft before
asking to launch an interactive agent in a temporary folder.";

pub(super) fn run(command: &OsStr, args: &[OsString]) -> ExitCode {
    if matches!(args,[flag] if flag=="--help" || flag=="-h") {
        println!("{HELP}");
        return ExitCode::SUCCESS;
    }
    let name = command.to_str().unwrap_or_default();
    match execute(name, args) {
        Ok(code) => code,
        Err(message) => {
            eprintln!("Globe support. {message}");
            ExitCode::FAILURE
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Agent {
    Claude,
    Codex,
    Antigravity,
}

impl Agent {
    const ALL: [Self; 3] = [Self::Claude, Self::Codex, Self::Antigravity];

    fn id(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Antigravity => "antigravity",
        }
    }
    fn driver(self) -> Driver {
        match self {
            Self::Claude => Driver::ClaudeAgent,
            Self::Codex => Driver::Codex,
            Self::Antigravity => Driver::Antigravity,
        }
    }
    fn locate(self) -> Result<PathBuf, String> {
        let policy = policy::current();
        policy.driver(self.driver())?;
        let found = match self {
            Self::Antigravity => login_shell::find("agy"),
            _ => policy.program(self.driver()),
        };
        found.ok_or_else(|| format!("No available {} CLI was found.", self.id()))
    }
    fn launcher(
        self,
        program: PathBuf,
        model: Option<&str>,
        draft: &str,
    ) -> Result<Command, String> {
        let policy = policy::current();
        // A standalone interactive CLI can change its own mode outside Globe.
        policy.check_mode(Permissions::Bypass).map_err(|_| "This policy requires Globe to supervise agent permissions. Use Triage an issue in the app.")?;
        let mut command = Command::new(program);
        policy.prepare(self.driver(), &mut command)?;
        if let Some(model) = model {
            command.args(["--model", model]);
        }
        if self == Self::Antigravity {
            command.arg("--prompt-interactive");
        }
        command.env("PATH", login_shell::agent_path()).arg(draft);
        Ok(command)
    }
}

#[derive(Default)]
struct Options {
    root: Option<PathBuf>,
    output: Option<PathBuf>,
    json: bool,
    preview: bool,
    agent: Option<Agent>,
    model: Option<String>,
}

fn options(command: &str, mut args: &[OsString]) -> Result<Options, String> {
    let mut result = Options::default();
    while let Some((flag, rest)) = args.split_first() {
        args = rest;
        if flag == "--json" && command == "diagnostics" && !result.json {
            result.json = true;
            continue;
        }
        if flag == "--preview" && command == "triage" && !result.preview {
            result.preview = true;
            continue;
        }
        let Some((value, tail)) = args.split_first() else {
            return Err(HELP.into());
        };
        if value.is_empty() || value.as_encoded_bytes().starts_with(b"-") {
            return Err(HELP.into());
        }
        match flag.to_str() {
            Some("--base-dir") if result.root.is_none() => result.root = Some(value.into()),
            Some("--output") if command == "diagnostics" && result.output.is_none() => {
                result.output = Some(value.into())
            }
            Some("--agent") if command == "triage" && result.agent.is_none() => {
                result.agent = Some(
                    Agent::ALL
                        .into_iter()
                        .find(|a| a.id() == value)
                        .ok_or(HELP)?,
                );
            }
            Some("--model") if command == "triage" && result.model.is_none() => {
                let id = value
                    .to_str()
                    .filter(|id| !id.chars().any(|c| c.is_whitespace() || c.is_control()))
                    .ok_or("Invalid model ID.")?;
                result.model = Some(id.to_owned());
            }
            _ => return Err(HELP.into()),
        }
        args = tail;
    }
    Ok(result)
}

fn execute(name: &str, args: &[OsString]) -> Result<ExitCode, String> {
    if name == "trace" {
        trace::run(args)?;
        return Ok(ExitCode::SUCCESS);
    }
    let opts = options(name, args)?;
    let root = opts
        .root
        .or_else(|| Settings::path()?.parent().map(Path::to_owned))
        .ok_or("Globe profile unavailable.")?;
    let report = Report::local(&root);
    match name {
        "diagnostics" => {
            if let Some(path) = opts.output {
                report
                    .save(&path)
                    .map_err(|error| format!("Couldn’t save the report. {error}"))?;
            }
            if opts.json {
                println!(
                    "{}",
                    serde_json::to_string(&report).map_err(|e| e.to_string())?
                );
            } else {
                println!("{}", report.text());
            }
        }
        "triage" => {
            let draft = report.draft();
            println!("{draft}");
            if !opts.preview {
                return triage(opts.agent, opts.model.as_deref(), &draft);
            }
        }
        _ => return Err(HELP.into()),
    }
    Ok(ExitCode::SUCCESS)
}

fn answer(question: &str) -> Result<String, String> {
    print!("{question} ");
    io::stdout().flush().map_err(|e| e.to_string())?;
    let mut answer = String::new();
    io::stdin()
        .read_line(&mut answer)
        .map_err(|e| e.to_string())?;
    Ok(answer.trim().to_lowercase())
}

fn triage(agent: Option<Agent>, model: Option<&str>, draft: &str) -> Result<ExitCode, String> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(
            "Run triage in an interactive terminal or use --preview. No agent started.".into(),
        );
    }
    login_shell::learn();
    login_shell::wait();
    let agent = if let Some(agent) = agent {
        agent
    } else {
        let choices: Vec<_> = Agent::ALL
            .into_iter()
            .filter(|agent| agent.locate().is_ok())
            .collect();
        match choices.as_slice() {
            [] => {
                return Err("No supported CLI is available. The draft above can be copied into an existing session.".into());
            }
            [agent] => *agent,
            _ => {
                for (i, agent) in choices.iter().enumerate() {
                    println!("  {}. {}", i + 1, agent.id());
                }
                let input = answer("Choose an agent by name or number. Enter cancels.")?;
                if input.is_empty() {
                    return Ok(ExitCode::SUCCESS);
                }
                choices
                    .into_iter()
                    .enumerate()
                    .find(|(i, agent)| input == agent.id() || input == (i + 1).to_string())
                    .map(|(_, agent)| agent)
                    .ok_or("Unknown choice. No agent started.")?
            }
        }
    };
    let mut command = agent.launcher(agent.locate()?, model, draft)?;
    let confirm = answer(&format!(
        "Send this draft to {} and start an interactive session? [y/N]",
        agent.id()
    ))?;
    if confirm != "y" && confirm != "yes" {
        return Ok(ExitCode::SUCCESS);
    }
    let root = tempfile::tempdir().map_err(|_| "Couldn’t create a private folder.")?;
    let status = command
        .current_dir(root.path())
        .env("PWD", root.path())
        .status()
        .map_err(|_| "Couldn’t start the selected agent.")?;
    Ok(ExitCode::from(
        status
            .code()
            .and_then(|code| u8::try_from(code).ok())
            .unwrap_or(1),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_does_not_need_an_installed_agent_and_models_cannot_inject_flags() {
        let profile = tempfile::tempdir().unwrap();
        let args = |model: &str| {
            [
                "--base-dir".into(),
                profile.path().as_os_str().to_owned(),
                "--agent".into(),
                "codex".into(),
                "--model".into(),
                model.into(),
                "--preview".into(),
            ]
        };
        let preview = options("triage", &args("example-model")).unwrap();
        assert!(preview.preview);
        assert_eq!(preview.agent, Some(Agent::Codex));
        assert!(options("triage", &args("--dangerous")).is_err());
        assert!(options("triage", &args("bad\nmodel")).is_err());
        assert!(options("diagnostics", &args("a")).is_err());
    }

    #[test]
    fn fake_launcher_receives_the_exact_reviewed_draft_and_a_separate_model_argument() {
        let root = tempfile::tempdir().unwrap();
        let fake = root.path().join("test-agent");
        globe_testing::script(
            &fake,
            r#"#!/bin/sh
test "$1" = --model && test "$2" = model-1 &&
test "$3" = --prompt-interactive && test "$4" = "$REVIEWED" && test "$#" -eq 4
"#,
        );
        let draft = Report::local(root.path()).draft();
        let mut command = Agent::Antigravity
            .launcher(fake, Some("model-1"), &draft)
            .unwrap();
        let status = command
            .current_dir(root.path())
            .env_clear()
            .env("REVIEWED", draft)
            .status()
            .unwrap();
        assert!(status.success());
    }
}
