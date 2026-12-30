use super::{Command, Model, Provider, Uuid, prompt, safe, thread};
use globe_engine::engine::cli::schedules::{
    Action, Change, Destination, Schedule, Spec, State, Task,
};
use jiff::{Timestamp, tz::TimeZone};
use std::collections::HashMap;

pub(super) const HELP: &str = "Locally scheduled prompts in Globe ADE

  globe schedule list [--json]
  globe schedule create PROJECT_ID PROMPT --title NAME --provider claude|codex
      [--model ID] (--new [--plan] | --worktree [--plan] | --thread THREAD_ID)
      (--once 'YYYY-MM-DD HH:MM' | --every MINUTES | --daily HH:MM [--weekdays DAYS])
  globe schedule edit ID REVISION PROJECT_ID PROMPT [same options as create]
  globe schedule pause|resume|run|remove ID REVISION
  globe schedule cancel ID REVISION RUN_ID

Use a project ID from globe project list. Choose --new for the project folder
or --worktree for a new worktree based on HEAD. Existing threads must use the
same supervised model. Enter local times. Days are comma-separated numbers
from 0 (Sunday) to 6 (Saturday). Use - to read a prompt from standard input.

Create enables a task. The local host keeps running after the window closes.
Run sends one extra prompt without changing the schedule. Pause stops future
runs. Cancel stops only the selected scheduled turn or its queued message.
Use the revision printed by list. Add --json for prompts and run history.";

pub(super) fn parse(
    operation: &str,
    args: &[&str],
    options: &HashMap<&str, &str>,
) -> Result<Command, String> {
    let option = |key: &str| options.get(key).copied();
    let spec = |project: &str, text: &str| -> Result<Spec, String> {
        let days = option("--weekdays")
            .map(|days| {
                days.split(',')
                    .map(str::parse::<u8>)
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()
            .map_err(|_| "Use comma-separated weekday numbers from 0 to 6.")?;
        let minutes = option("--every")
            .map(str::parse::<u32>)
            .transpose()
            .map_err(|_| "Enter a positive number of minutes.")?;
        let schedule = Schedule::choose(
            option("--once"),
            minutes,
            option("--daily"),
            days.as_deref(),
        )?;
        let plan = option("--plan").is_some();
        let destination = match (option("--new"), option("--worktree"), option("--thread")) {
            (Some(_), None, None) => Destination::New {
                worktree: false,
                plan,
            },
            (None, Some(_), None) => Destination::New {
                worktree: true,
                plan,
            },
            (None, None, Some(id)) if !plan => Destination::Thread {
                thread: thread(id)?,
            },
            _ => {
                return Err(
                    "Choose --new, --worktree or --thread ID. Only new threads accept --plan."
                        .into(),
                );
            }
        };
        let provider = match option("--provider") {
            Some("claude" | "claude-code") => Provider::Claude,
            Some("codex") => Provider::Codex,
            _ => return Err("Choose --provider claude or --provider codex.".into()),
        };
        Ok(Spec {
            title: option("--title")
                .ok_or("Enter a task name with --title.")?
                .to_owned(),
            prompt: prompt(text)?,
            project: Uuid::try_parse(project)
                .map_err(|_| "Use a project ID from globe project list.")?
                .to_string(),
            model: Model {
                provider,
                id: option("--model").map(str::to_owned),
                backend: None,
            },
            destination,
            schedule,
        })
    };
    let action = match (operation, args) {
        ("list", []) => Action::List,
        ("create", [project, text]) => Action::Create {
            id: Uuid::new_v4().to_string(),
            spec: spec(project, text)?,
        },
        (operation, [id, revision, rest @ ..]) => Action::Change {
            id: Uuid::try_parse(id)
                .map_err(|_| "Enter a task ID from globe schedule list.")?
                .to_string(),
            revision: revision
                .parse()
                .map_err(|_| "Use the revision from globe schedule list.")?,
            change: match (operation, rest) {
                ("pause", []) => Change::Pause,
                ("resume", []) => Change::Resume,
                ("run", []) => Change::Run,
                ("remove", []) => Change::Remove,
                ("cancel", [run]) => Change::Cancel {
                    run: (*run).to_owned(),
                },
                ("edit", [project, text]) => Change::Edit(spec(project, text)?),
                _ => return Err(HELP.into()),
            },
        },
        _ => return Err(HELP.into()),
    };
    Ok(Command::Schedules(Box::new(action)))
}

pub(super) fn line(task: &Task) -> String {
    let next = match task.state {
        State::Active { next_ms } => Timestamp::from_millisecond(next_ms)
            .map(|at| {
                at.to_zoned(TimeZone::system())
                    .strftime("%Y-%m-%d %H:%M")
                    .to_string()
            })
            .unwrap_or_else(|_| "unknown".into()),
        State::Paused => "paused".into(),
        State::Finished => "finished".into(),
    };
    let last = task
        .history
        .first()
        .map(|run| format!("  {}  {}", run.status.label(), run.id))
        .unwrap_or_default();
    format!(
        "{}  {}  {next}  {}{last}",
        task.id,
        task.revision,
        safe(&task.spec.title)
    )
}
