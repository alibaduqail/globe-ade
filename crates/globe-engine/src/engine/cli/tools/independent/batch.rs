use super::{
    Checkout, InteractionMode, Launch, Model, Reply, Selection, SupervisedId, Thread, ThreadHandle,
    actor, builtin, can_launch, link, owned, prompt, receipt,
};
use crate::{
    engine::cli::tools::{controls, timeline},
    thread::State,
};
use globe_core::git::{RepositoryStatus, Workspace};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(crate) const LIMIT: usize = 20;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Batch {
    client_request_id: Option<String>,
    threads: Vec<Request>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    prompt: Option<String>,
    title: Option<String>,
    target: Option<Target>,
    runtime_mode: Option<String>,
    interaction_mode: Option<String>,
    workspace_strategy: Option<Value>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Target {
    driver_kind: Option<String>,
    provider_instance_id: Option<String>,
    model: Option<String>,
    environment_id: Option<String>,
    project_id: Option<String>,
}

pub(crate) fn available(thread: &Thread) -> bool {
    can_launch(thread) && thread.record().worktree().is_none()
}

pub(super) fn matches(command: &str, item: &str) -> bool {
    item.strip_prefix(command)
        .is_some_and(|s| s.starts_with(".batch."))
}

impl Target {
    fn selection(self, current: &Model, project: &str) -> Result<Selection, String> {
        controls::local(self.environment_id.as_deref())?;
        if self.project_id.as_deref().is_some_and(|id| id != project) {
            return Err(super::MISSING.into());
        }
        let driver = self.driver_kind.as_deref().map(builtin).transpose()?;
        let instance = self
            .provider_instance_id
            .as_deref()
            .map(builtin)
            .transpose()?;
        if driver.is_some() && instance.is_some() && driver != instance {
            return Err("Choose a provider instance that matches the driver.".into());
        }
        let selected = instance.or(driver).unwrap_or(current.provider);
        let inherited = selected == current.provider && current.backend.is_none();
        if instance.is_none() && driver.is_none() && !inherited {
            return Err("Select built-in Claude Code or Codex.".into());
        }
        Ok(Selection {
            instance_id: controls::instance(selected, None).to_owned(),
            model: self
                .model
                .or_else(|| current.id.clone().filter(|_| inherited))
                .unwrap_or_else(|| "default".into()),
        })
    }
}

fn first_line(text: &str) -> String {
    let line = text
        .trim()
        .split(['\r', '\n', '\u{2028}', '\u{2029}'])
        .next()
        .unwrap_or_default()
        .trim();
    if line.encode_utf16().take(81).count() <= 80 {
        return line.to_owned();
    }
    let mut units = 0;
    let mut title: String = line
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= 77
        })
        .collect();
    title.push_str("...");
    title
}

impl Request {
    fn prepare(
        self,
        current: &Model,
        parent: &ThreadHandle,
        parent_title: &str,
        index: usize,
    ) -> Result<(Launch, Option<Model>), String> {
        let workspace_strategy = self
            .workspace_strategy
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| "Invalid workspace strategy.")?;
        if let Some(text) = &self.prompt {
            prompt(text)?;
            if text.encode_utf16().count() > 120_000 {
                return Err("Use at most 120,000 characters per prompt.".into());
            }
        }
        if self
            .title
            .as_ref()
            .is_some_and(|s| s.encode_utf16().count() > 512)
        {
            return Err("Use at most 512 characters per title.".into());
        }
        let title = self
            .title
            .as_deref()
            .or(self.prompt.as_deref())
            .map(first_line)
            .unwrap_or_else(|| format!("{} thread {}", first_line(parent_title), index + 1));
        let launch = Launch {
            title,
            message: self.prompt.unwrap_or_default(),
            project_id: None,
            client_request_id: None,
            runtime_mode: self.runtime_mode.filter(|m| m != "inherit"),
            interaction_mode: match self.interaction_mode.as_deref() {
                None | Some("inherit" | "default") => InteractionMode::Default,
                Some("plan") => InteractionMode::Plan,
                _ => return Err("Choose default or plan mode.".into()),
            },
            workspace_strategy,
            output_schema: None,
            model_selection: Some(
                self.target
                    .unwrap_or_default()
                    .selection(current, &parent.slot.space)?,
            ),
        };
        let model = launch.validate(parent)?;
        Ok((launch, model))
    }
}

fn created(parent: &ThreadHandle, handle: &ThreadHandle) -> Result<Value, String> {
    let row = handle.read_open(|thread| {
        owned(parent, thread, false)?;
        let record = thread.record();
        let model = thread.active_choice();
        let status = record.last_turn().map_or("idle", |state| {
            timeline::run_status(state, thread.state() == State::Waiting)
        });
        Some(json!({
            "threadId":handle.id(), "link":link(&parent.slot.space, handle.id()),
            "runId":record.turn_count().checked_sub(1).map(|i| record.run_id(i)),
            "status":status, "title":record.heading(), "createdBy":"agent","creationSource":"mcp",
            "providerInstanceId":controls::instance(model.provider, model.backend.as_deref()),
            "model":model.id.as_deref().unwrap_or("default")
        }))
    });
    row.flatten().ok_or_else(|| super::MISSING.into())
}

impl Batch {
    pub(crate) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        change: &str,
    ) -> Result<Reply, String> {
        if !(1..=LIMIT).contains(&self.threads.len()) {
            return Err(format!("Choose 1 to {LIMIT} threads."));
        }
        super::require_history(parent)?;
        let space = super::project(parent, None)?;
        {
            let lists = super::lock(&parent.engine.0.lists);
            if !parent.in_project(&lists, &space) || lists.damaged.contains(&space.root) {
                return Err(
                    "Globe cannot verify prior launches until the project history is readable."
                        .into(),
                );
            }
        }
        let context = parent.read_open(|t| {
            if !can_launch(t) || !t.permits_tools(key) {
                return Err(super::INACTIVE);
            }
            if t.record().worktree().is_some() {
                return Err("Globe cannot share this worktree with independent threads. Use t3_thread_launch to choose a checkout.");
            }
            Ok((t.active_choice().clone(), t.record().heading().into_owned()))
        });
        let (current, title) = context.ok_or(super::INACTIVE)??;

        // Every item binds the entire ordered request. A changed or appended suffix
        // must conflict at the first accepted item, even after a host restart.
        let request = self.client_request_id.as_deref().unwrap_or(change);
        let batch = receipt(parent, request, true, &self.threads)?;
        let launches = self
            .threads
            .into_iter()
            .enumerate()
            .map(|(index, item)| {
                let (launch, model) = item
                    .prepare(&current, parent, &title, index)
                    .map_err(|why| format!("Invalid thread {}. {why}", index + 1))?;
                let command = format!("{}.batch.{index}", batch.command);
                let id = SupervisedId {
                    message: (!launch.message.is_empty()).then(|| format!("{command}.message")),
                    command,
                    ..batch.clone()
                };
                Ok((launch, model, id))
            })
            .collect::<Result<Vec<_>, String>>()?;

        // A saved launch survives a renamed or deleted base. Only new worktrees
        // need a preflight, before the first item can create a thread.
        let mut bases = None;
        for (index, (launch, _, id)) in launches.iter().enumerate() {
            let Some(strategy) = &launch.workspace_strategy else {
                continue;
            };
            let Checkout::Worktree {
                base_ref: Some(base),
                start_from_origin: false,
            } = strategy
            else {
                return Err(format!(
                    "Invalid thread {}. Choose a worktree with HEAD or a local branch as baseRef.",
                    index + 1
                ));
            };
            if parent.engine.supervised_outcome(id).is_some() {
                continue;
            }
            let branches = match &mut bases {
                Some(names) => names,
                None => {
                    let repo = RepositoryStatus::read(&Workspace::repository(&space.root)?)?;
                    if repo.head.is_none() {
                        return Err("Make the first commit before creating a worktree.".into());
                    }
                    let mut names = repo.local_branches()?;
                    names.extend(repo.branch);
                    bases.insert(names)
                }
            };
            if base.len() > 1024
                || base.starts_with('-')
                || (base != "HEAD" && !branches.contains(base))
            {
                return Err(format!(
                    "Invalid thread {}. Choose HEAD or a local base branch.",
                    index + 1
                ));
            }
        }
        let mut threads = Vec::with_capacity(launches.len());
        for (index, (launch, model, id)) in launches.into_iter().enumerate() {
            let row = launch.launch(parent, key, &id, model)
                .and_then(|handle| created(parent, &handle))
                .map_err(|why| {
                    let number = index + 1;
                    format!("Thread {number} could not be confirmed. {why} Check t3_thread_list with clientRequestId {request:?}. Retry only the unchanged batch with that ID.")
                })?;
            threads.push(row);
        }
        actor(parent, key)?;
        Ok(Reply::Tool(json!({"threads":threads})))
    }
}
