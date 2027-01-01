//! Same commands and profile lock as the GPUI window. Offline reads never
//! connect to a provider or start a local host.
use super::threads::{execute, safe};
use globe_engine::engine::cli::{
    Command, ProjectRef, Reply,
    schedules::Schedule,
    workflows::{
        Action, Address, Change, Definition, Delivery, SOURCE_LIMIT, ScheduleRequest, Snapshot,
        Status, Timer, TimerChange,
    },
};
use jiff::{Timestamp, tz::TimeZone};
use serde_json::Value;
use std::{
    collections::HashMap,
    ffi::OsString,
    io::{self, Read, Write},
    path::Path,
    process::ExitCode,
};
use uuid::Uuid;

const HELP: &str = r#"Local Globe workflows

  globe workflow definitions
  globe workflow definition NAME [--version N]
  globe workflow validate FILE
  globe workflow define FILE
  globe workflow delete NAME --version N
  globe workflow start NAME [--version N] [--project ID|PATH] [--input JSON] [--key KEY] [--subject URL|ID]
  globe workflow schedule create NAME [--version N] [--project ID|PATH] [--input JSON] [--subject URL|ID] [--id UUID]
      (--once 'YYYY-MM-DD HH:MM' | --every MINUTES | --daily HH:MM [--weekdays DAYS])
  globe workflow hook create WORKFLOW NAME [--version N] [--project ID|PATH]
  globe workflow hook list
  globe workflow hook pause|resume|rotate|remove ID
  globe workflow hooks  (prints secret paths for the local profile)
  globe workflow schedule list
  globe workflow schedule pause|resume|remove ID
  globe workflow list [--status STATUS] [--tag TAG] [--subject URL|ID]
  globe workflow show RUN
  globe workflow questions [--kind KIND]
  globe workflow signal '{"choice":"Approve"}' --run RUN --wait NAME [--id ID]
  globe workflow signal JSON --workflow NAME --channel CHANNEL [--id ID]
  globe workflow withdraw --run RUN --wait NAME [--reason TEXT]
  globe workflow resume RUN
  globe workflow retry RUN
  globe workflow cancel RUN [--reason TEXT]
  globe workflow forget RUN
  globe workflow enable|disable
  globe workflow store list [PREFIX]
  globe workflow store get KEY
  globe workflow store set KEY JSON
  globe workflow store delete KEY

Use --json for scripts and - to read a definition or input from stdin.
Changes require the local Globe host. Each name and version is immutable.
Start defaults to the newest version. Reuse --key to avoid duplicate runs
across retries and version changes. Agent steps need an open local project.
Choose --project or run inside that folder. Permissions stay Supervised.
Use the desktop to answer agent permission prompts. Forget removes a
finished run and releases its key. Its threads stay in the project.

Schedules use local time and keep the selected version. Use comma-separated
days from 0 (Sunday) to 6 (Saturday). The host can run after windows close.
Supply an input object, Globe adds {{input.scheduledAt}} for each occurrence.
After sleep, missed intervals run once. Daily times expire after 10 minutes.
Pause or remove to prevent future runs. Resume skips elapsed slots. Reuse
--id with the same settings when retrying schedule creation.

Validate or define native JSON or one supported T3 workflow per .ts file.
Globe compiles T3.workflow and Effect.fn(function* (...) { ... }) locally.
Files can import named constants with import { targets } from "./helpers.ts";
Use only export const declarations with literal values in helper files.
Globe saves the helpers with that version. Bump the version to update them.
Use Schema for payloads and results, Effect.succeed for calculations,
and ask or wait with Option.isNone for answers. Use if/else to choose steps,
sleep for a delay or agent for a supervised turn. Pass thread: audit.thread
to continue a prior agent step named audit in this run. Use step.try or agent.try
to handle a known failure as a result. Limit how many runs work at once
with concurrency or T3.within. Use retry on a calculation or store step
and resumeAfter for pauses. The host never retries an agent automatically.
Record Date.now() with Effect.sync inside a named step. Return a JSON value
or yield* stop or skip. List skipped runs with --status skipped.
Register schedules and hooks separately using the commands above.
Unsupported syntax fails validation. Globe never executes the file as a script.
Run globe workflow validate release.ts before globe workflow define release.ts.
The definition command prints the saved source. Add --json for a JSON object.

For a native JSON example, save this as review.json and run globe workflow define review.json

{
  "name": "review",
  "version": 1,
  "steps": [
    {"kind":"agent","name":"review","provider":"codex","brief":"Review {{input.topic}}"},
    {"kind":"ask","name":"go","title":"Continue? {{steps.review}}","choices":["Approve","Hold"]},
    {"kind":"stop","name":"held","unless":{"step":"go","equals":"Approve"},"reason":"Held back"},
    {"kind":"step","name":"result","value":"Approved {{input.topic}}"}
  ]
}

Then run globe workflow start review --input '{"topic":"the local changes"}'
An agent accepts provider claude or codex, model, worktree, plan and
timeoutSeconds. For typed output, add "returns":{"count":"integer","ok":"boolean"}
and ask for just that JSON object in the brief. String, integer, number and
boolean are supported in lowercase. Use {{steps.review.count}} to read a field.
An invalid final reply pauses the run for manual retry.
Call a saved workflow with {"kind":"invoke","name":"check","workflow":"review","version":1}.
It receives the same input, or add "from":"stepName" to use an earlier output.
Read {{steps.check.outcome}}, then {{steps.check.value}} for completed runs
or {{steps.check.reason}} for stopped, skipped or cancelled ones. A parent waits for
its child and cancelling the parent stops the child. Only direct children
are supported, up to four invocations and 32 child steps in total.
A sleep step takes seconds. A stop step takes when or unless.
Use {{steps.name}} for an earlier result and {{steps.name.reason}} for an
answer's explanation. A choice can be {"value":"Hold","requireReason":true}.
Use {"kind":"wait","name":"ci","channel":"build-{{input.id}}"} to wait for
JSON. The oldest waiting run gets the next signal. Early channel signals
and --id receipts last seven days. Read a field with {{steps.ci.status}}.
Read shared JSON with {"kind":"store","name":"target","key":"release"}.
Add "from":"ci" to write an earlier step's output to that key instead.
Store entries are shared by local workflows. Keep secrets out of the store.
Use hook create with a declared issues or pull-requests trigger to check the
project's tracker for newly opened items. Tracker triggers have no secret URL.
A webhook runs the selected version on an operating share of its project.
Anyone with its secret path can start it. Use HTTPS outside the local Mac.
Read input.method, input.query, input.headers and input.body in your definition.
A sender's delivery ID prevents duplicate runs while the run is in history."#;

fn request(action: Action) -> Result<Box<Snapshot>, String> {
    match execute(Command::Workflows(Box::new(action)))? {
        Reply::Workflows(snapshot) => Ok(snapshot),
        _ => Err("The host returned an unexpected workflow response.".into()),
    }
}

fn read(source: impl Read) -> Result<String, String> {
    let mut text = String::new();
    source
        .take(SOURCE_LIMIT as u64 + 1)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    if text.len() > SOURCE_LIMIT {
        return Err("Use up to 64 KiB of UTF-8 text.".into());
    }
    Ok(text)
}

fn input(text: &str) -> Result<Value, String> {
    let source = if text == "-" {
        read(io::stdin().lock())?
    } else {
        text.to_owned()
    };
    if source.len() > SOURCE_LIMIT {
        return Err("The input exceeds 64 KiB.".into());
    }
    serde_json::from_str(&source).map_err(|e| format!("Invalid JSON. {e}"))
}

struct Options<'a> {
    verb: &'a str,
    positional: Vec<&'a str>,
    flags: HashMap<&'a str, &'a str>,
}

impl<'a> Options<'a> {
    fn parse(args: &'a [OsString]) -> Result<Self, String> {
        let words = args
            .iter()
            .map(|s| s.to_str().ok_or("Use UTF-8 arguments."))
            .collect::<Result<Vec<_>, _>>()?;
        let (verb, rest) = words.split_first().ok_or(HELP)?;
        let mut positional = Vec::new();
        let mut flags = HashMap::new();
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
            let value = match (*verb, word) {
                (_, "--json") => "",
                ("definition" | "start" | "delete" | "schedule" | "hook", "--version")
                | ("hook", "--project")
                | ("start" | "schedule", "--input" | "--project" | "--subject")
                | ("start", "--key")
                | ("schedule", "--id" | "--once" | "--every" | "--daily" | "--weekdays")
                | ("list", "--status" | "--tag" | "--subject")
                | ("questions", "--kind")
                | ("signal" | "withdraw", "--run" | "--wait")
                | ("signal", "--workflow" | "--channel" | "--id")
                | ("withdraw" | "cancel", "--reason") => rest
                    .next()
                    .filter(|value| !value.starts_with("--"))
                    .ok_or_else(|| format!("Add a value after {word}."))?,
                _ => return Err(format!("Unknown option {word}. See globe workflow --help.")),
            };
            if flags.insert(word, value).is_some() {
                return Err(format!("Supply {word} only once."));
            }
        }
        if matches!(*verb, "schedule" | "hook")
            && positional.first() != Some(&"create")
            && flags.keys().any(|key| *key != "--json")
        {
            return Err(format!("Use {verb} options only with {verb} create."));
        }
        Ok(Self {
            verb,
            positional,
            flags,
        })
    }

    fn get(&self, key: &str) -> Option<&'a str> {
        self.flags.get(key).copied()
    }

    fn version(&self) -> Result<Option<u32>, String> {
        self.get("--version")
            .map(|value| {
                value
                    .parse::<u32>()
                    .ok()
                    .filter(|v| *v > 0)
                    .ok_or_else(|| "Enter a positive version number.".to_owned())
            })
            .transpose()
    }
}

pub(super) fn run(args: &[OsString]) -> ExitCode {
    if args.is_empty() || matches!(args, [help] if help == "-h" || help == "--help") {
        println!("{HELP}");
        return ExitCode::SUCCESS;
    }
    let json = args
        .iter()
        .take_while(|s| *s != "--")
        .any(|s| s == "--json");
    let result = Options::parse(args)
        .and_then(|options| options.perform(json))
        .and_then(|output| {
            if !output.is_empty() {
                writeln!(io::stdout().lock(), "{}", safe(&output)).map_err(|e| e.to_string())?;
            }
            Ok(())
        });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            if json {
                eprintln!("{}", serde_json::json!({ "error":error }));
            } else {
                eprintln!("Globe ADE: {}", safe(&error));
            }
            ExitCode::FAILURE
        }
    }
}

fn format_json(value: &impl serde::Serialize, compact: bool) -> Result<String, String> {
    if compact {
        serde_json::to_string(value)
    } else {
        serde_json::to_string_pretty(value)
    }
    .map_err(|e| e.to_string())
}

fn timer_line(timer: &Timer) -> String {
    let next = match timer.next_ms {
        _ if timer.paused => "paused".into(),
        None => "finished".into(),
        Some(ms) => Timestamp::from_millisecond(ms)
            .map(|at| {
                at.to_zoned(TimeZone::system())
                    .strftime("%Y-%m-%d %H:%M")
                    .to_string()
            })
            .unwrap_or_else(|_| "unknown".into()),
    };
    let last = timer
        .last_run_id
        .as_deref()
        .map(|id| format!("  last run {id}"))
        .unwrap_or_default();
    let warning = timer
        .error
        .as_deref()
        .map(|error| format!("  {error}"))
        .unwrap_or_default();
    format!(
        "{}  {} v{}  {next}{last}{warning}",
        timer.id, timer.workflow, timer.version
    )
}

impl Options<'_> {
    fn project(&self) -> Result<Option<String>, String> {
        Ok(match self.get("--project") {
            Some(value) => Some(match super::threads::project(value)? {
                ProjectRef::Id(id) => id,
                ProjectRef::Path(path) => path.to_string_lossy().into_owned(),
            }),
            None => std::env::current_dir()
                .ok()
                .and_then(|path| path.canonicalize().ok())
                .and_then(|path| path.to_str().map(str::to_owned)),
        })
    }

    fn timing(&self) -> Result<Schedule, String> {
        let days = self
            .get("--weekdays")
            .map(|days| {
                days.split(',')
                    .map(str::parse::<u8>)
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()
            .map_err(|_| "Use comma-separated weekday numbers from 0 to 6.")?;
        let minutes = self
            .get("--every")
            .map(str::parse::<u32>)
            .transpose()
            .map_err(|_| "Enter a positive number of minutes.")?;
        Schedule::choose(
            self.get("--once"),
            minutes,
            self.get("--daily"),
            days.as_deref(),
        )
    }

    fn schedules(&self, json: bool) -> Result<String, String> {
        let (id, action) = match self.positional.as_slice() {
            ["list"] => {
                let timers = request(Action::List)?.timers;
                return if json {
                    format_json(&timers, true)
                } else {
                    Ok(timers.iter().map(timer_line).collect::<Vec<_>>().join("\n"))
                };
            }
            ["create", name] => {
                let id = self
                    .get("--id")
                    .map(Uuid::try_parse)
                    .transpose()
                    .map_err(|_| "Use a UUID for the schedule ID.")?
                    .unwrap_or_else(Uuid::new_v4)
                    .to_string();
                let spec = ScheduleRequest {
                    id: id.clone(),
                    workflow: (*name).into(),
                    version: self.version()?,
                    reviewed_source: None,
                    schedule: self.timing()?,
                    project: self.project()?,
                    input: input(self.get("--input").unwrap_or("{}"))?,
                    subject: self.get("--subject").map(str::to_owned),
                };
                (id, Action::Schedule(spec))
            }
            [verb @ ("pause" | "resume" | "remove"), id] => {
                let snapshot = request(Action::List)?;
                let timer = snapshot
                    .timers
                    .iter()
                    .find(|timer| timer.id == *id)
                    .ok_or("Use a schedule ID from globe workflow schedule list.")?;
                let change = match *verb {
                    "pause" => TimerChange::Pause,
                    "resume" => TimerChange::Resume,
                    _ => TimerChange::Remove,
                };
                (timer.id.clone(), timer.change(change))
            }
            _ => return Err(HELP.into()),
        };
        let snapshot = request(action)?;
        if self.positional[0] == "remove" {
            return if json {
                format_json(&serde_json::json!({"id":id, "removed":true}), true)
            } else {
                Ok(format!("Removed schedule {id}."))
            };
        }
        let timer = snapshot
            .timers
            .iter()
            .find(|timer| timer.id == id)
            .ok_or("Schedule unavailable.")?;
        if json {
            format_json(timer, true)
        } else {
            Ok(timer_line(timer))
        }
    }

    fn hooks(&self, json: bool) -> Result<String, String> {
        use globe_engine::engine::cli::workflows::HookChange;
        let hooks = match (self.verb, self.positional.as_slice()) {
            ("hooks", []) => request(Action::Hooks { id: None })?.hooks,
            ("hook", ["list"]) => request(Action::List)?.hooks,
            ("hook", ["create", workflow, name]) => {
                let mut snapshot = request(Action::CreateHook {
                    workflow: (*workflow).into(),
                    version: self.version()?,
                    project: self
                        .project()?
                        .ok_or("Choose an open project with --project.")?,
                    name: (*name).into(),
                })?;
                snapshot.hooks.truncate(1);
                snapshot.hooks
            }
            ("hook", [verb @ ("pause" | "resume" | "rotate" | "remove"), id]) => {
                let snapshot = request(Action::List)?;
                let hook = snapshot
                    .hooks
                    .iter()
                    .find(|hook| hook.id == *id)
                    .ok_or("Use an ID from globe workflow hook list.")?;
                let change = match *verb {
                    "pause" => HookChange::Pause,
                    "resume" => HookChange::Resume,
                    "rotate" => HookChange::Rotate,
                    _ => HookChange::Remove,
                };
                let snapshot = request(hook.change(change))?;
                if *verb == "remove" {
                    return if json {
                        format_json(&serde_json::json!({"id":id, "removed":true}), true)
                    } else {
                        Ok(format!("Removed trigger {id}."))
                    };
                }
                snapshot.hooks.into_iter().filter(|h| h.id == *id).collect()
            }
            _ => return Err(HELP.into()),
        };
        if json {
            return format_json(&hooks, true);
        }
        Ok(hooks
            .iter()
            .map(|hook| {
                let status = if hook.paused { "paused" } else { "active" };
                let mut path = hook
                    .path
                    .as_ref()
                    .map(|path| format!("\n  {}", path.expose()))
                    .unwrap_or_default();
                if let Some(event) = &hook.opened {
                    let tracker = hook
                        .tracker
                        .as_deref()
                        .map(safe)
                        .unwrap_or_else(|| "Waiting for the first check".into());
                    path = format!("\n  {}.opened · {tracker}", safe(event));
                    if let Some(error) = &hook.error {
                        path.push_str(&format!("\n  {}", safe(error)));
                    }
                }
                format!(
                    "{}  {} v{} · {}  {}  {}{}",
                    hook.id, hook.workflow, hook.version, hook.name, status, hook.project, path
                )
            })
            .collect::<Vec<_>>()
            .join("\n"))
    }

    fn perform(&self, json: bool) -> Result<String, String> {
        if matches!(self.verb, "hooks" | "hook") {
            return self.hooks(json);
        }
        if self.verb == "schedule" {
            return self.schedules(json);
        }
        let value = |key: &str| self.get(key).map(str::to_owned);
        let required = |key: &str| value(key).ok_or_else(|| format!("Supply {key}."));
        let change = |id: String, change: Change| -> Result<Action, String> {
            let snapshot = request(Action::Show { run_id: id })?;
            Ok(snapshot
                .detail
                .ok_or("Workflow run unavailable.")?
                .run
                .change(change))
        };
        let action = match (self.verb, self.positional.as_slice()) {
            ("store", ["list"]) => Action::Store {
                prefix: String::new(),
            },
            ("store", ["list" | "get", key]) => Action::Store {
                prefix: (*key).to_owned(),
            },
            ("store", ["set", key, value]) => Action::Put {
                key: (*key).to_owned(),
                value: input(value)?,
                revision: None,
            },
            ("store", ["delete", key]) => Action::Remove {
                key: (*key).to_owned(),
                revision: None,
            },
            ("validate" | "define", [file]) => {
                let source = if *file == "-" {
                    read(io::stdin().lock())?
                } else {
                    Definition::read_source(Path::new(file))?
                };
                let definition = Definition::parse(&source)?;
                if self.verb == "validate" {
                    return if json {
                        format_json(&definition, true)
                    } else {
                        Ok(format!(
                            "Valid workflow {} v{} · {} steps",
                            definition.name,
                            definition.version,
                            definition.step_count()
                        ))
                    };
                }
                Action::Define { source }
            }
            ("definitions" | "list" | "questions", []) => Action::List,
            ("definition", [name]) => Action::Get {
                name: (*name).into(),
                version: self.version()?,
            },
            ("delete", [name]) => Action::Delete {
                name: (*name).into(),
                version: self
                    .version()?
                    .ok_or("Specify the version to delete with --version.")?,
            },
            ("start", [name]) => Action::Start {
                workflow: (*name).into(),
                version: self.version()?,
                project: self.project()?,
                input: input(self.get("--input").unwrap_or("{}"))?,
                key: value("--key"),
                subject: value("--subject"),
            },
            ("show", [run]) => Action::Show {
                run_id: (*run).into(),
            },
            ("signal", [payload]) => {
                let address =
                    match (
                        value("--run"),
                        value("--wait"),
                        value("--workflow"),
                        value("--channel"),
                    ) {
                        (Some(run_id), Some(name), None, None) => Address::Run { run_id, name },
                        (None, None, Some(workflow), Some(channel)) => {
                            Address::Channel { workflow, channel }
                        }
                        _ => return Err(
                            "Use --run and --wait together, or --workflow and --channel together."
                                .into(),
                        ),
                    };
                Action::Send {
                    address,
                    id: value("--id"),
                    value: input(payload)?,
                }
            }
            ("withdraw", []) => change(
                required("--run")?,
                Change::Withdraw {
                    name: required("--wait")?,
                    reason: value("--reason"),
                },
            )?,
            ("resume", [id]) => change((*id).into(), Change::Resume)?,
            ("retry", [id]) => change((*id).into(), Change::Retry)?,
            ("cancel", [id]) => change(
                (*id).into(),
                Change::Cancel {
                    reason: value("--reason"),
                },
            )?,
            ("forget", [id]) => change((*id).into(), Change::Forget)?,
            ("enable" | "disable", []) => Action::Enable(self.verb == "enable"),
            _ => return Err(HELP.to_owned()),
        };
        let mut snapshot = request(action)?;
        if self.verb == "store" {
            match self.positional.as_slice() {
                ["get", key] => {
                    let entry = snapshot
                        .entries
                        .iter()
                        .find(|entry| entry.key == *key)
                        .ok_or("No such store key.")?;
                    return format_json(&entry.value, json);
                }
                ["set" | "delete", key, ..] => {
                    let removed = self.positional[0] == "delete";
                    return if json {
                        format_json(&serde_json::json!({"key":key,"deleted":removed}), true)
                    } else {
                        Ok(format!(
                            "{} {key}.",
                            if removed { "Deleted" } else { "Set" }
                        ))
                    };
                }
                _ if json => return format_json(&snapshot.entries, true),
                _ => {
                    return Ok(snapshot
                        .entries
                        .iter()
                        .map(|entry| format!("{}  {}", entry.key, entry.value))
                        .collect::<Vec<_>>()
                        .join("\n"));
                }
            }
        }
        if let Some(signal) = &snapshot.signal {
            return if json {
                format_json(signal, true)
            } else if signal.already_delivered {
                Ok("Already delivered.".into())
            } else if signal.delivery == Delivery::Buffered {
                Ok("Saved until a run waits for this channel.".into())
            } else {
                Ok("Delivered.".into())
            };
        }
        if let Some(definition) = &snapshot.definition {
            return if json {
                format_json(definition, true)
            } else {
                definition.source()
            };
        }
        if let Some(detail) = &snapshot.detail {
            if self.verb == "show" {
                return format_json(detail, json);
            }
            return if json {
                format_json(&detail.run, true)
            } else {
                Ok(format!(
                    "{}  {}  {} v{}",
                    detail.run.run_id,
                    detail.run.status.label(),
                    detail.run.workflow,
                    detail.run.version
                ))
            };
        }
        match self.verb {
            "definitions" | "delete" | "define" => {
                if json {
                    return format_json(&snapshot.workflows, true);
                }
                Ok(snapshot
                    .workflows
                    .iter()
                    .map(|def| {
                        format!(
                            "{}  v{}  {} steps  {} agents",
                            def.name, def.version, def.steps, def.agents
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n"))
            }
            "questions" => {
                if let Some(kind) = self.get("--kind") {
                    snapshot
                        .questions
                        .retain(|q| q.kind.as_deref() == Some(kind));
                }
                if json {
                    return format_json(&snapshot.questions, true);
                }
                Ok(snapshot
                    .questions
                    .iter()
                    .map(|q| {
                        let kind = q
                            .request
                            .kind_label
                            .as_ref()
                            .map(|s| format!("  {s}"))
                            .unwrap_or_default();
                        let mut text = format!(
                            "{}  {}{kind}  {}\n  {}",
                            q.run_id,
                            q.name,
                            q.request.title,
                            q.request
                                .choices
                                .iter()
                                .map(|c| c.value())
                                .collect::<Vec<_>>()
                                .join(" · ")
                        );
                        for link in &q.request.links {
                            if let Some(url) = link.web_url() {
                                text.push_str(&format!("\n  {}  {url}", link.label));
                            }
                        }
                        text
                    })
                    .collect::<Vec<_>>()
                    .join("\n"))
            }
            "enable" | "disable" => {
                if json {
                    return Ok(serde_json::json!({"enabled":snapshot.enabled}).to_string());
                }
                Ok(if snapshot.enabled {
                    "Workflows enabled."
                } else {
                    "Workflows disabled."
                }
                .into())
            }
            _ => {
                if let Some(status) = self.get("--status") {
                    if !matches!(
                        status,
                        "running"
                            | "waiting"
                            | "paused"
                            | "stopped"
                            | "skipped"
                            | "completed"
                            | "cancelled"
                    ) {
                        return Err("Unknown run status.".into());
                    }
                    snapshot.runs.retain(|run| run.status.label() == status);
                } else {
                    snapshot.runs.retain(|run| run.status != Status::Skipped);
                }
                if let Some(tag) = self.get("--tag") {
                    snapshot
                        .runs
                        .retain(|run| run.tags.iter().any(|t| t == tag));
                }
                if let Some(subject) = self.get("--subject") {
                    snapshot
                        .runs
                        .retain(|run| run.subject.as_deref() == Some(subject));
                }
                if json {
                    return format_json(&snapshot.runs, true);
                }
                Ok(snapshot
                    .runs
                    .iter()
                    .map(|run| {
                        format!(
                            "{}  {:10}  {} v{}  {}/{}  {}",
                            run.run_id,
                            run.status.label(),
                            run.workflow,
                            run.version,
                            run.progress.done,
                            run.progress.total,
                            run.title
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn schedules_accept_the_same_weekday_clock_as_prompt_schedules() {
        let args = [
            "schedule",
            "create",
            "build",
            "--daily",
            "09:30",
            "--weekdays",
            "1,5",
        ]
        .map(OsString::from);
        let parsed = Options::parse(&args).unwrap();
        assert_eq!(
            parsed.timing().unwrap(),
            Schedule::Fixed {
                hour: 9,
                minute: 30,
                weekdays: 34
            }
        );
        for flags in [
            vec!["--daily", "09:30", "--weekdays", "7"],
            vec!["--every", "0"],
            vec!["--every", "5", "--daily", "02:00"],
            vec!["--once", "not a date"],
            vec!["--every", "1", "--weekdays", "2"],
            vec![],
        ] {
            let args = ["schedule", "create", "build"]
                .into_iter()
                .chain(flags)
                .map(OsString::from)
                .collect::<Vec<_>>();
            assert!(Options::parse(&args).unwrap().timing().is_err());
        }
        let args = ["schedule", "list", "--every", "5"].map(OsString::from);
        assert!(Options::parse(&args).is_err());
    }

    #[test]
    fn workflow_validation_is_offline_and_does_not_run_a_definition() {
        let profile = tempfile::tempdir().unwrap();
        let source = r#"{"name":"build","version":1,"steps":[
            {"kind":"wait","name":"ci","channel":"build"},
            {"kind":"step","name":"show","value":"{{steps.ci.status}}"}
        ]}"#;
        let release = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/workflows/release.ts"
        ));
        for (name, source) in [("build", source), ("release", release)] {
            let file = globe_engine::saved_file::prepare(profile.path(), |writer| {
                writer.write_all(source.as_bytes())
            })
            .unwrap();
            let args = [
                "validate".into(),
                file.path().as_os_str().to_owned(),
                "--json".into(),
            ];
            let options = Options::parse(&args).unwrap();
            let result = options.perform(true).unwrap();
            let saved = serde_json::from_str::<Value>(&result).unwrap();
            assert_eq!(saved["name"], name);
            assert_eq!(
                options.perform(false).unwrap(),
                format!("Valid workflow {name} v1 · 2 steps")
            );
            if name == "release" {
                assert_eq!(saved["source"], source);
            }
            assert_eq!(std::fs::read_dir(profile.path()).unwrap().count(), 1);
        }
    }

    #[test]
    fn invalid_signal_addresses_and_duplicate_flags_stop_before_connecting() {
        for bad in [
            vec!["signal", "{}", "--run", "abc", "--channel", "build"],
            vec![
                "signal",
                "{}",
                "--workflow",
                "sync",
                "--channel",
                "build",
                "--run",
                "abc",
                "--wait",
                "gate",
            ],
            vec!["signal", "{}", "--wait", "gate"],
            vec!["start", "sync", "--version", "2", "--version", "3"],
            vec!["delete", "sync", "--version", "0"],
            vec!["start", "sync", "--input", "["],
            vec!["cancel", "r", "--reason"],
        ] {
            let args = bad.into_iter().map(OsString::from).collect::<Vec<_>>();
            assert!(
                Options::parse(&args)
                    .and_then(|options| options.perform(true))
                    .is_err(),
                "{args:?}"
            );
        }
    }
}
