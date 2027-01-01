//! Native, local-only commands. The server connection and the window are separate.
mod schedules;

use crate::spaces::Settings;
use globe_core::runtime::InteractionMode;
use globe_engine::{
    accounts::Provider,
    engine::{
        Space,
        cli::{
            Command, DelegationRequest, Isolation, LaunchWorkspace, Mode, ProjectRef, Reply,
            RunStatus, Target, renders,
        },
    },
    links::{Edit, Item, Kind},
    models::Model,
};
use std::{
    ffi::OsString,
    fs,
    io::{self, Read, Write},
    path::Path,
    process::ExitCode,
};
use uuid::Uuid;

const HELP: &str = "Local Globe ADE commands

  globe project list
  globe thread list [--project ID|PATH] [--all]
  globe thread show ID [--messages N]
  globe thread visuals ID [VISUAL_ID]
  globe thread links ID
  globe thread link|unlink ID URL [URL...]
  globe thread watch ID URL [--until checks|merged]
  globe thread unwatch ID URL
  globe thread start ID|PATH PROMPT (--local | --worktree BASE) --provider claude|codex
                     [--model ID] [--title TITLE] [--plan] [--share-history] [--wait]
  globe thread delegate ID TASK [--isolated] [--provider claude|codex|acp]
                       [--instance ID] [--model ID] [--effort LEVEL] [--title TITLE] [--wait]
  globe thread send ID PROMPT [--wait]
  globe thread interrupt ID
  globe thread settle ID
  globe thread unsettle ID

Add --json for scripts. Use - to read a prompt from standard input, or -- before
a prompt that starts with a dash. List shows active threads across projects.
--all includes settled, snoozed and archived threads. Show prints the latest
10 messages. Start uses Supervised permissions. Add --plan to plan first.
History sharing is off by default. Add --share-history to let providers and
tools read and transfer the new thread's history. Tasks and threads started
by its agent inherit this permission for their own history.
Choose --local for the project folder or --worktree BASE for a new branch
from a local Git branch or HEAD. Uncommitted edits stay in the project.
Delegate sends only the task text to a supervised child in the same checkout.
Use --isolated for a new Git worktree from the parent branch.
Changes require the local Globe ADE host. Use --wait to print the reply.
The exit code is 1 for a failed or stopped turn and 2 for a turn that
needs your input. Answer requests in Globe ADE.";

const PROMPT_LIMIT: usize = 1 << 20;

pub(super) fn run(args: &[OsString]) -> ExitCode {
    if matches!(args, [_, help] if help == "-h" || help == "--help") {
        println!(
            "{}",
            if args[0] == "schedule" {
                schedules::HELP
            } else {
                HELP
            }
        );
        return ExitCode::SUCCESS;
    }
    let json = args
        .iter()
        .take_while(|a| *a != "--")
        .any(|a| a == "--json");
    let result = parse(args)
        .and_then(execute)
        .and_then(|output| print_reply(output, json));
    match result {
        Ok(status) => status,
        Err(error) => {
            if json {
                eprintln!("{}", serde_json::json!({ "error": error }));
            } else {
                eprintln!("Globe ADE: {}", safe(&error));
            }
            ExitCode::FAILURE
        }
    }
}

pub(super) fn project(value: &str) -> Result<ProjectRef, String> {
    if let Ok(id) = Uuid::try_parse(value) {
        return Ok(ProjectRef::Id(id.to_string()));
    }
    let path = Path::new(value)
        .canonicalize()
        .map_err(|_| "Expected a project ID or existing path.")?;
    if path.to_str().is_none() {
        return Err("The project path is not UTF-8.".into());
    }
    Ok(ProjectRef::Path(path))
}

pub(super) fn thread(value: &str) -> Result<String, String> {
    Uuid::try_parse(value)
        .map(|id| id.to_string())
        .map_err(|_| "Expected a thread ID. See globe thread list.".into())
}

fn prompt(value: &str) -> Result<String, String> {
    let mut message = String::new();
    if value == "-" {
        io::stdin()
            .lock()
            .take((PROMPT_LIMIT + 1) as u64)
            .read_to_string(&mut message)
            .map_err(|_| "Could not read a UTF-8 prompt on standard input.")?;
    } else {
        message.push_str(value);
    }
    if message.len() > PROMPT_LIMIT {
        return Err("The prompt exceeds 1 MiB.".into());
    }
    if message.trim().is_empty() || message.contains('\0') {
        return Err("Enter a nonempty prompt without NUL characters.".into());
    }
    Ok(message)
}

fn parse(args: &[OsString]) -> Result<Command, String> {
    let words = args
        .iter()
        .map(|arg| arg.to_str().ok_or("Use UTF-8 arguments."))
        .collect::<Result<Vec<_>, _>>()?;
    let [group, operation, rest @ ..] = words.as_slice() else {
        return Err(HELP.into());
    };
    let action = (*group, *operation);
    let mut positional = Vec::new();
    let mut options = std::collections::HashMap::new();
    let mut rest = rest.iter().copied();
    while let Some(word) = rest.next() {
        if word == "--" {
            positional.extend(rest);
            break;
        }
        if word == "-" || !word.starts_with('-') {
            positional.push(word);
            continue;
        }
        let flag = match (action, word) {
            (("thread", "watch"), "--until") => false,
            (("schedule", "create" | "edit"), "--new" | "--worktree" | "--plan") => true,
            (
                ("schedule", "create" | "edit"),
                "--title" | "--provider" | "--model" | "--thread" | "--once" | "--every"
                | "--daily" | "--weekdays",
            ) => false,
            (_, "--json")
            | (("thread", "list"), "--all")
            | (("thread", "start"), "--local" | "--plan" | "--share-history")
            | (("thread", "delegate"), "--isolated")
            | (("thread", "send" | "start" | "delegate"), "--wait") => true,
            (
                ("thread", "delegate"),
                "--provider" | "--model" | "--title" | "--instance" | "--effort",
            ) => false,
            (("thread", "list"), "--project")
            | (("thread", "show"), "--messages")
            | (("thread", "start"), "--provider" | "--model" | "--title" | "--worktree") => false,
            _ => {
                return Err(format!(
                    "Unsupported option {}. See globe thread --help.",
                    safe(word)
                ));
            }
        };
        let value = if flag {
            ""
        } else {
            rest.next()
                .filter(|v| !v.starts_with('-') && !v.trim().is_empty())
                .ok_or_else(|| format!("Missing value for {word}."))?
        };
        if options.insert(word, value).is_some() {
            return Err(format!("Pass {word} only once."));
        }
    }
    let option = |name| options.get(name).copied();
    match (action, positional.as_slice()) {
        (("schedule", operation), args) => schedules::parse(operation, args, &options),
        (("project", "list"), []) => Ok(Command::Projects),
        (("thread", "links"), [id]) => Ok(Command::Links {
            thread: thread(id)?,
            edit: None,
        }),
        (("thread", verb @ ("link" | "unlink")), [id, urls @ ..]) if !urls.is_empty() => {
            let kind = if Item::parse(Kind::Issue, urls[0]).is_ok() {
                Kind::Issue
            } else {
                Kind::Pull
            };
            let urls = urls
                .iter()
                .map(|u| Item::parse(kind, u).map(|i| i.url))
                .collect::<Result<Vec<_>, _>>()?;
            let edit = if verb == "link" {
                Edit::Link { kind, urls }
            } else {
                Edit::Unlink { kind, urls }
            };
            Ok(Command::Links {
                thread: thread(id)?,
                edit: Some(Box::new(edit)),
            })
        }
        (("thread", verb @ ("watch" | "unwatch")), [id, url]) => {
            let url = Item::parse(Kind::Pull, url)?.url;
            let until_merged = match option("--until") {
                None => None,
                Some("checks") => Some(false),
                Some("merged") => Some(true),
                _ => return Err("Choose --until checks or --until merged.".into()),
            };
            let edit = if verb == "watch" {
                Edit::Watch { url, until_merged }
            } else {
                Edit::Unwatch { url }
            };
            Ok(Command::Links {
                thread: thread(id)?,
                edit: Some(Box::new(edit)),
            })
        }
        (("thread", "list"), []) => Ok(Command::Threads {
            project: option("--project").map(project).transpose()?,
            all: option("--all").is_some(),
        }),
        (("thread", "visuals"), [id]) => Ok(Command::Renders {
            thread: thread(id)?,
            action: renders::Action::List,
        }),
        (("thread", "visuals"), [id, visual]) => Ok(Command::Renders {
            thread: thread(id)?,
            action: renders::Action::Read(thread(visual)?),
        }),
        (("thread", "show"), [id]) => Ok(Command::Show {
            thread: thread(id)?,
            messages: option("--messages")
                .unwrap_or("10")
                .parse()
                .map_err(|_| "Use a nonnegative count for --messages.")?,
        }),
        (("thread", "start"), [target, text]) => {
            let workspace = match (option("--local"), option("--worktree")) {
                (Some(_), None) => LaunchWorkspace::Local,
                (None, Some(base)) => LaunchWorkspace::Worktree {
                    base: base.to_owned(),
                },
                _ => return Err("Choose exactly one of --local or --worktree BASE.".into()),
            };
            let provider = match option("--provider") {
                Some("claude" | "claude-code") => Provider::Claude,
                Some("codex") => Provider::Codex,
                _ => return Err("Choose --provider claude or --provider codex.".into()),
            };
            let model = Model {
                provider,
                id: option("--model").map(str::to_owned),
                backend: None,
            };
            model.validate()?;
            let share_history = option("--share-history").is_some();
            if share_history && std::env::var_os("GLOBE_SESSION").is_some() {
                return Err("Only a local user can enable history sharing.".into());
            }
            Ok(Command::Start {
                project: project(target)?,
                workspace,
                interaction: if option("--plan").is_some() {
                    InteractionMode::Plan
                } else {
                    InteractionMode::Default
                },
                model,
                title: option("--title").map(str::to_owned),
                prompt: prompt(text)?,
                share_history,
                wait: option("--wait").is_some(),
            })
        }
        (("thread", "delegate"), [id, text]) => Ok(Command::Delegate {
            parent: thread(id)?,
            request: Box::new(DelegationRequest {
                client_request_id: None,
                task: prompt(text)?,
                title: option("--title").map(str::to_owned),
                isolation: if option("--isolated").is_some() {
                    Isolation::Worktree
                } else {
                    Isolation::Shared
                },
                mode: if option("--wait").is_some() {
                    Mode::Wait
                } else {
                    Mode::Async
                },
                target: Some(Target {
                    driver_kind: option("--provider").map(str::to_owned),
                    model: option("--model").map(str::to_owned),
                    provider_instance_id: option("--instance").map(str::to_owned),
                    effort: option("--effort").map(str::to_owned),
                }),
                timeout_ms: None,
            }),
        }),
        (("thread", "send"), [id, text]) => Ok(Command::Send {
            thread: thread(id)?,
            prompt: prompt(text)?,
            wait: option("--wait").is_some(),
        }),
        (("thread", "interrupt"), [id]) => Ok(Command::Interrupt {
            thread: thread(id)?,
        }),
        (("thread", "settle" | "unsettle"), [id]) => Ok(Command::Settle {
            thread: thread(id)?,
            settled: *operation == "settle",
        }),
        _ => Err(format!("Invalid command or arguments.\n{HELP}")),
    }
}

pub(super) fn execute(command: Command) -> Result<Reply, String> {
    let file = Settings::path().ok_or("Could not find the Globe ADE profile.")?;
    let data = file.parent().ok_or("Missing data directory.")?;
    if globe_host::taken(data) {
        let stream =
            globe_host::connect(data).map_err(|e| format!("Cannot reach the active host. {e}"))?;
        return command.request(stream, globe_host::build_id());
    }
    let (spaces, groups) = saved_profile(&file)?;
    command.saved(data, &spaces, groups)
}

pub(super) fn saved_spaces(file: &Path) -> Result<Vec<Space>, String> {
    saved_profile(file).map(|(spaces, _)| spaces)
}

fn saved_profile(file: &Path) -> Result<(Vec<Space>, bool), String> {
    let settings: Settings = match fs::read(file) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|_| "Cannot read this profile. Check it in Globe ADE.")?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Settings::default(),
        Err(e) => return Err(e.to_string()),
    };
    if settings
        .projects
        .iter()
        .any(|project| !project.root.is_absolute())
    {
        return Err("This profile contains an invalid project path. Check it in Globe ADE.".into());
    }
    let spaces = settings
        .projects
        .into_iter()
        .map(|project| Space {
            name: project.name(),
            root: project.root,
            symbol: project.profile.symbol,
            colors: (
                project.theme.top.colors().0,
                project.theme.bottom.colors().0,
            ),
            model: project.profile.model,
            instructions: project.instructions,
        })
        .collect();
    Ok((spaces, settings.thread_groups_enabled))
}

pub(super) fn safe(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

fn print_reply(reply: Reply, json: bool) -> Result<ExitCode, String> {
    let exit = match &reply {
        Reply::Finished(result) => match result.status {
            RunStatus::Completed => ExitCode::SUCCESS,
            RunStatus::Waiting => ExitCode::from(2),
            RunStatus::Stopped | RunStatus::Failed => ExitCode::FAILURE,
        },
        _ => ExitCode::SUCCESS,
    };
    let mut out = io::stdout().lock();
    if json {
        match reply {
            Reply::Tool(value) => serde_json::to_writer(&mut out, &value),
            Reply::Renders(items) => serde_json::to_writer(&mut out, &items),
            Reply::Projects(rows) => serde_json::to_writer(&mut out, &rows),
            Reply::Schedules(rows) => serde_json::to_writer(&mut out, &rows),
            Reply::Workflows(value) => serde_json::to_writer(&mut out, &value),
            Reply::Threads(rows) => serde_json::to_writer(&mut out, &rows),
            Reply::Show(detail) => serde_json::to_writer(&mut out, &detail),
            Reply::Changed(change) => serde_json::to_writer(&mut out, &change),
            Reply::Finished(result) => serde_json::to_writer(&mut out, &result),
        }
        .map_err(|e| e.to_string())?;
        writeln!(out).map_err(|e| e.to_string())?;
        return Ok(exit);
    }
    let line = |text: &str| safe(text).replace(['\n', '\t'], " ");
    let mut write = |text: String| writeln!(out, "{text}").map_err(|e| e.to_string());
    match reply {
        Reply::Workflows(value) => {
            write(serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?)?
        }
        Reply::Schedules(rows) => {
            for row in rows {
                write(schedules::line(&row))?;
            }
        }
        Reply::Tool(value) => {
            if let Some(items) = value["items"].as_array() {
                if items.is_empty() {
                    write("No linked items.".into())?;
                }
                for item in items {
                    let url = item["url"].as_str().unwrap_or_default();
                    let state = item["state"].as_str().unwrap_or_default();
                    let watch = if item["watching"] == true {
                        "watching"
                    } else {
                        ""
                    };
                    write(line(format!("{url}  {state}  {watch}").trim_end()))?;
                }
            } else {
                write(value.to_string())?;
            }
        }
        Reply::Renders(items) => {
            for item in items {
                write(
                    item.html
                        .unwrap_or_else(|| format!("{}  {}", item.id, item.title)),
                )?;
            }
        }
        Reply::Projects(rows) => {
            for row in rows {
                write(format!(
                    "{}  {}  {}",
                    row.id,
                    line(&row.title),
                    line(&row.workspace_root.to_string_lossy())
                ))?;
            }
        }
        Reply::Threads(rows) => {
            for row in rows {
                let state = if row.archived {
                    "archived"
                } else if row.snoozed {
                    "snoozed"
                } else if row.settled {
                    "settled"
                } else if row.waiting_for_input {
                    "needs input"
                } else {
                    &row.status
                };
                write(format!(
                    "{}  {state:12}  {}",
                    row.thread_id,
                    line(&row.title)
                ))?;
            }
        }
        Reply::Show(detail) => {
            let row = detail.thread;
            let root = row
                .worktree_path
                .or(row.repository_path)
                .unwrap_or(row.workspace_root);
            write(line(&row.title))?;
            write(format!(
                "{}  {}  {}  {}  {}",
                row.thread_id,
                row.status,
                row.provider,
                line(row.model.as_deref().unwrap_or("")),
                row.permissions
            ))?;
            write(line(&root.to_string_lossy()))?;
            if let Some(error) = detail.error {
                write(format!("Error: {}", safe(&error)))?;
            }
            for message in detail.messages {
                write(format!("\n[{}]\n{}", message.role, safe(&message.text)))?;
            }
        }
        Reply::Changed(change) if change.delivery == "started" => write(change.thread_id)?,
        Reply::Changed(change) => write(format!("{}  {}", change.thread_id, change.delivery))?,
        Reply::Finished(result) => {
            eprintln!("Thread {}", result.thread_id);
            match result.status {
                RunStatus::Completed => {
                    if let Some(reply) = result.reply {
                        write(safe(&reply))?;
                    }
                }
                RunStatus::Waiting => {
                    eprintln!("Check the open request or paused queue in Globe ADE.")
                }
                RunStatus::Stopped => eprintln!("The turn was stopped."),
                RunStatus::Failed => eprintln!(
                    "{}",
                    safe(result.error.as_deref().unwrap_or("The turn failed."))
                ),
            }
        }
    }
    Ok(exit)
}
