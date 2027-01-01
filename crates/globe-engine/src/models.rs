//! The models each provider offers. The provider's own CLI is the only source, so nothing here
//! lists a model by name.
mod acp;
use crate::accounts::Provider;
pub use acp::LocalAgent;
use globe_core::{
    claude::{self, ListedCommand},
    login_shell, policy,
    process::stop_group,
    runtime::{CLAUDE_EFFORTS, Own, Permissions, codex},
    usage::Limits,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::process::CommandExt,
    path::PathBuf,
    process::Stdio,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

/// How long a CLI may take to list its models.
const LIST_TIMEOUT: Duration = Duration::from_secs(10);
/// How long it may then take to report the effort of each one, and the user's plan.
const REST_TIMEOUT: Duration = Duration::from_secs(40);

/// A model choice. Without an `id`, it means whatever the provider's CLI is set to use.
#[derive(Clone, Debug, Default, Hash, PartialEq, Eq, Serialize, Deserialize)]
pub struct Model {
    pub provider: Provider,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub backend: Option<String>,
}

impl Model {
    pub fn validate(&self) -> Result<(), String> {
        if self.provider == Provider::Acp
            && !self
                .backend
                .as_deref()
                .is_some_and(|id| uuid::Uuid::try_parse(id).is_ok())
        {
            return Err("Select a local ACP agent from the model picker.".into());
        }
        if self.provider == Provider::Claude && self.backend.is_some() {
            return Err("Select a Claude model without a Codex provider.".into());
        }
        for value in self.id.iter().chain(&self.backend) {
            if value.is_empty()
                || value.len() > 180
                || value.starts_with('-')
                || value.chars().any(|c| c.is_control() || c.is_whitespace())
            {
                return Err("Enter a valid model or provider ID without spaces.".into());
            }
        }
        Ok(())
    }

    pub fn same_provider(&self, other: &Self) -> bool {
        self.provider == other.provider && self.backend == other.backend
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub name: String,
    /// The effort levels it accepts, weakest first.
    pub efforts: Vec<String>,
    /// The level it runs at when none is chosen. `None` until its CLI has reported it.
    pub level: Option<String>,
    /// The model `id` runs today, as a reply reports it. An alias such as `opus` moves over time.
    pub resolved: String,
    pub older: bool,
}

const NOT_INSTALLED: &str = "Not installed. Open Settings → Accounts.";
const NOT_LOADED: &str =
    "Couldn’t load models. Check the sign-in in Settings → Accounts, or type an ID above.";

/// A name for `&'static str` that keeps serde from borrowing it from the input.
type Reason = &'static str;

/// Reads a reason back as the one it was. There are only two.
fn reason<'de, D: serde::Deserializer<'de>>(data: D) -> Result<Reason, D::Error> {
    let text = String::deserialize(data)?;
    Ok(if text == NOT_INSTALLED {
        NOT_INSTALLED
    } else {
        NOT_LOADED
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum State {
    Loading,
    Ready,
    Failed(#[serde(deserialize_with = "reason")] Reason),
}

/// The models reached through one provider, or through one Codex backend.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    pub provider: Provider,
    pub backend: Option<String>,
    pub name: String,
    pub entries: Vec<Entry>,
    /// What the CLI runs when it is not given a model.
    pub configured: Option<String>,
    pub state: State,
    /// What a message can start with, after a `/`.
    pub commands: Vec<ListedCommand>,
}

impl Group {
    fn new(provider: Provider, state: State) -> Self {
        Self {
            provider,
            backend: None,
            name: provider.name().into(),
            entries: Vec::new(),
            configured: None,
            state,
            commands: Vec::new(),
        }
    }

    pub fn model(&self, id: &str) -> Model {
        Model {
            provider: self.provider,
            id: (self.provider != Provider::Acp || !id.is_empty()).then(|| id.into()),
            backend: self.backend.clone(),
        }
    }

    /// `running` is what the CLI reports, which need not be one of the ids it lists.
    fn configure(&mut self, running: Option<String>) {
        self.configured = running
            .map(|id| match self.entries.iter().find(|e| e.resolved == id) {
                Some(entry) => entry.id.clone(),
                None => id,
            })
            .filter(|id| self.model(id).validate().is_ok());
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Catalog {
    groups: Vec<Group>,
    #[serde(default)]
    local_agents: Vec<LocalAgent>,
    /// What the user lets Claude Code have of their own setup. It is here because
    /// every prompt is checked against the catalog, wherever it comes from.
    own: Own,
}

impl Catalog {
    pub fn check_policy(&self, model: &Model) -> Result<(), String> {
        if let Some(driver) = model.provider.driver() {
            policy::current().driver(driver)
        } else if let Some(agent) = self.command_for(model) {
            agent.check_policy()
        } else {
            Ok(())
        }
    }

    pub fn own(&self) -> Own {
        self.own
    }

    /// Counts from the next prompt of each thread. The lists are to be read again
    /// for the commands, and until then there are only the ones that are always there.
    pub fn set_own(&mut self, own: Own) {
        if std::mem::replace(&mut self.own, own) != own {
            for group in &mut self.groups {
                if group.provider == Provider::Claude {
                    group.commands.retain(|command| command.builtin);
                }
            }
        }
    }

    /// What a message to this provider can start with, after a `/`.
    pub fn commands(&self, model: &Model) -> &[ListedCommand] {
        self.group(model).map_or(&[], |group| &group.commands)
    }

    pub fn groups(&self) -> &[Group] {
        &self.groups
    }

    pub(crate) fn refresh_entries(&mut self, provider: Provider, mut entries: Vec<Entry>) {
        if let Some(group) = self
            .groups
            .iter_mut()
            .find(|g| g.provider == provider && g.backend.is_none())
        {
            // A model-only probe knows neither per-model Claude effort nor Codex's
            // configured override. Keep a known level while the same model offers it.
            for entry in &mut entries {
                if let Some(old) = group
                    .entries
                    .iter()
                    .find(|old| old.id == entry.id && old.resolved == entry.resolved)
                    && let Some(level) = &old.level
                    && entry.efforts.contains(level)
                {
                    entry.level = Some(level.clone());
                }
            }
            group.entries = entries;
            group.state = State::Ready;
        }
    }

    fn group(&self, model: &Model) -> Option<&Group> {
        self.groups
            .iter()
            .find(|g| g.provider == model.provider && g.backend == model.backend)
    }

    /// Replaces an unset choice with the model the CLI would run for it.
    ///
    /// The choice stays unset until that provider's list has loaded.
    pub fn settle(&self, model: &Model) -> Model {
        let mut model = model.clone();
        if model.id.is_none() {
            model.id = self.group(&model).and_then(|g| g.configured.clone());
        }
        model
    }

    pub fn find(&self, model: &Model) -> Option<&Entry> {
        let model = self.settle(model);
        let id = model.id.as_deref()?;
        let entries = &self.group(&model)?.entries;
        entries
            .iter()
            .find(|e| e.id == id)
            .or_else(|| entries.iter().find(|e| e.resolved == id))
    }

    /// The choice that still runs `resolved`, the model an earlier reply reported.
    pub fn running(&self, provider: &Model, resolved: &str) -> Option<Model> {
        let group = self.group(provider)?;
        let entry = group.entries.iter().find(|e| e.resolved == resolved)?;
        Some(group.model(&entry.id))
    }

    pub fn name(&self, model: &Model) -> String {
        let settled = self.settle(model);
        let name = match (self.find(&settled), settled.id) {
            (Some(entry), _) => Some(entry.name.clone()),
            (None, id) => id,
        };
        if model.provider == Provider::Acp {
            let Some(group) = self.group(model) else {
                return match self.turned_off(model) {
                    Some(agent) => format!("{agent} · turned off"),
                    None => "Unavailable ACP agent".into(),
                };
            };
            return name.map_or_else(
                || group.name.clone(),
                |model| format!("{} · {model}", group.name),
            );
        }
        match (&model.backend, name) {
            (None, Some(name)) => name,
            (None, None) => model.provider.name().into(),
            (Some(backend), Some(name)) => format!("{backend} · {name}"),
            (Some(backend), None) => backend.clone(),
        }
    }

    /// The entry a choice stands for, with its group. `None` for an id the provider does not list.
    pub fn listed(&self, model: &Model) -> Option<(&Group, &Entry)> {
        Some((self.group(model)?, self.find(model)?))
    }

    /// Names the model that wrote a reply. An alias is no evidence of that once it has moved, so
    /// only the model the provider reported gets a versioned name.
    pub fn author(&self, model: &Model, resolved: &str) -> String {
        if model.provider == Provider::Acp {
            return self.name(model);
        }
        let ran = match (resolved, &model.id) {
            ("", Some(id)) => id,
            ("", None) => return model.provider.name().into(),
            _ => resolved,
        };
        self.running(model, ran)
            .and_then(|model| self.find(&model))
            .map_or(ran, |entry| &entry.name)
            .to_owned()
    }

    /// The effort levels to offer for a model, weakest first, or why there are none.
    pub fn efforts(&self, model: &Model) -> Result<Vec<String>, String> {
        let listed = self.find(model).map(|entry| entry.efforts.clone());
        match (model.provider, listed) {
            (Provider::Acp, _) => Ok(Vec::new()),
            (Provider::Claude, None) => Ok(CLAUDE_EFFORTS.iter().map(|v| v.to_string()).collect()),
            (Provider::Codex, None) => Err(format!(
                "Codex hasn’t listed effort levels for {}.",
                self.name(model)
            )),
            (_, Some(efforts)) if efforts.is_empty() => {
                Err(format!("{} has no effort setting.", self.name(model)))
            }
            (_, Some(efforts)) => Ok(efforts),
        }
    }

    /// The effort a prompt to `model` runs at. The button shows it and the launch passes it on.
    ///
    /// `chosen` counts only while the model supports it. `None` means there is nothing to say yet.
    pub fn level(&self, model: &Model, chosen: Option<&str>) -> Option<String> {
        let Ok(offered) = self.efforts(model) else {
            let loading = self.group(model).is_none_or(|g| g.state == State::Loading);
            return chosen.filter(|_| loading).map(String::from);
        };
        chosen
            .filter(|level| offered.iter().any(|o| o == level))
            .map(String::from)
            .or_else(|| self.find(model)?.level.clone())
    }

    /// Both providers, before either has answered.
    pub fn loading() -> Self {
        Self {
            local_agents: Vec::new(),
            groups: [Provider::Claude, Provider::Codex]
                .into_iter()
                .filter(|provider| {
                    provider
                        .driver()
                        .is_some_and(|driver| policy::current().driver(driver).is_ok())
                })
                .map(|provider| Group::new(provider, State::Loading))
                .collect(),
            own: Own::default(),
        }
    }

    /// A failed refresh keeps the list from the last one that worked.
    pub fn accept(&mut self, provider: Provider, loaded: Result<Vec<Group>, &'static str>) {
        if let Some(driver) = provider.driver()
            && policy::current().driver(driver).is_err()
        {
            self.groups.retain(|g| g.provider != provider);
            return;
        }
        match loaded {
            Ok(groups) => {
                let at = self.groups.iter().position(|g| g.provider == provider);
                self.groups.retain(|g| g.provider != provider);
                let at = at.unwrap_or(self.groups.len());
                self.groups.splice(at..at, groups);
            }
            Err(reason) => {
                for group in &mut self.groups {
                    if group.provider == provider && group.entries.is_empty() {
                        group.state = State::Failed(reason);
                    }
                }
            }
        }
    }
}

/// What a CLI says without a prompt.
pub enum Answer {
    Models(Vec<Group>),
    /// Every limit of the user's plan. An account without a plan has none.
    Limits(Limits),
}

pub type Answers = async_channel::Sender<Answer>;

/// Asks a provider's CLI, so call it off the thread that owns the lists. It publishes the
/// list as soon as it is known, and again as the levels of its models come in. What is used
/// of the plan comes last, because the CLI asks its service for that.
///
/// With `own`, the commands include the user's. Nothing of theirs that is a program starts
/// only for a list.
pub fn load(
    provider: Provider,
    own: Own,
    known: Vec<Entry>,
    publish: &Answers,
) -> Result<(), &'static str> {
    if provider == Provider::Acp {
        return Ok(());
    }
    login_shell::wait();
    let program = provider.program().ok_or(NOT_INSTALLED)?;
    let own = match own {
        Own::Nothing => Own::Nothing,
        Own::Skills | Own::All => Own::Skills,
    };
    ask(provider, program, Probe::Desktop { own, known }, publish)
}

enum Probe {
    Desktop { own: Own, known: Vec<Entry> },
    Builtin,
}

pub(crate) fn builtin_entries(
    provider: Provider,
    program: PathBuf,
) -> Result<Vec<Entry>, &'static str> {
    let (publish, answers) = async_channel::bounded(1);
    ask(provider, program, Probe::Builtin, &publish)?;
    let Ok(Answer::Models(groups)) = answers.try_recv() else {
        return Err(NOT_LOADED);
    };
    groups
        .into_iter()
        .find(|g| g.provider == provider && g.backend.is_none() && !g.entries.is_empty())
        .map(|group| group.entries)
        .ok_or(NOT_LOADED)
}

fn ask(
    provider: Provider,
    program: PathBuf,
    probe: Probe,
    publish: &Answers,
) -> Result<(), &'static str> {
    let failed = NOT_LOADED;
    let mut command = provider.command(program).map_err(|_| failed)?;
    let (own, timeout) = match &probe {
        Probe::Desktop { own, .. } => (*own, LIST_TIMEOUT),
        Probe::Builtin => (Own::Nothing, Duration::from_secs(4)),
    };
    let models_only = matches!(probe, Probe::Builtin);
    match provider {
        Provider::Claude => command
            .args(claude::args(own, Permissions::Manual, None))
            .arg("--no-session-persistence"),
        Provider::Codex => command.args(["app-server", "--listen", "stdio://"]),
        Provider::Acp => return Err(NOT_INSTALLED),
    };
    let mut child = command
        .process_group(0)
        .env_remove("CODEX_THREAD_ID")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| failed)?;
    let stdin = child.stdin.take().expect("piped stdin");
    let stdout = child.stdout.take().expect("piped stdout");
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let stdout = BufReader::new(stdout);
        let send = |answer| {
            let _ = tx.send(answer);
        };
        match (provider, probe) {
            (Provider::Claude, Probe::Desktop { known, .. }) => {
                let _ = survey(stdin, stdout, &known, &send);
            }
            (Provider::Claude, Probe::Builtin) => {
                if let Ok(list) = claude::list_models(stdin, stdout) {
                    send(Answer::Models(vec![claude_group(list)]));
                }
            }
            (Provider::Codex, probe) => {
                let _ = discover(stdin, stdout, &probe, &send);
            }
            (Provider::Acp, _) => unreachable!(),
        }
    });
    let mut result = Err(failed);
    let mut deadline = Instant::now() + timeout;
    while let Ok(answer) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        if result.is_err() {
            result = Ok(());
            deadline = Instant::now() + REST_TIMEOUT;
        }
        let _ = publish.try_send(answer);
        if models_only {
            break;
        }
    }
    let _ = stop_group(&mut child);
    result
}

/// Lists Claude's models, then asks for the effort of each one it has not reported before,
/// and for the user's plan.
fn survey(
    mut stdin: impl Write,
    mut stdout: impl BufRead,
    known: &[Entry],
    publish: &dyn Fn(Answer),
) -> io::Result<()> {
    let list = claude::list_models(&mut stdin, &mut stdout)?;
    let mut group = claude_group(list);
    for entry in &mut group.entries {
        if entry.level.is_none()
            && let Some(before) = known
                .iter()
                .find(|k| k.id == entry.id && k.resolved == entry.resolved)
        {
            entry.level = before.level.clone();
        }
    }
    publish(Answer::Models(vec![group.clone()]));

    let mut unknown: Vec<usize> = (0..group.entries.len())
        .filter(|&i| group.entries[i].level.is_none() && !group.entries[i].efforts.is_empty())
        .collect();
    unknown.sort_by_key(|&i| group.entries[i].older);
    for i in unknown {
        let entry = &mut group.entries[i];
        let level = claude::model_effort(&mut stdin, &mut stdout, &entry.id)?;
        entry.level = level.filter(|level| entry.efforts.contains(level));
        publish(Answer::Models(vec![group.clone()]));
    }
    if let Some(limits) = claude::plan_limits(stdin, stdout)? {
        publish(Answer::Limits(limits));
    }
    Ok(())
}

fn one_line(text: &str) -> String {
    text.replace(char::is_control, " ")
}

/// Nobody reads more of it in a list, and some skills have pages of it.
const DESCRIPTION: usize = 300;

fn claude_group(list: claude::ModelList) -> Group {
    let mut group = Group::new(Provider::Claude, State::Ready);
    group.commands = list.commands;
    for command in &mut group.commands {
        let start: String = command.description.chars().take(DESCRIPTION).collect();
        command.description = one_line(&start);
        command.hint = one_line(&command.hint);
    }
    for model in list.models {
        if group.model(&model.value).validate().is_ok() {
            group.entries.push(Entry {
                id: model.value,
                name: one_line(&model.name),
                efforts: model
                    .efforts
                    .into_iter()
                    .filter(|e| CLAUDE_EFFORTS.contains(&e.as_str()))
                    .collect(),
                level: None,
                resolved: model.resolved,
                older: model.older,
            });
        }
    }
    group.configure(list.configured);
    let configured = group.configured.clone();
    if let Some(entry) = group
        .entries
        .iter_mut()
        .find(|entry| Some(&entry.id) == configured.as_ref())
    {
        entry.level = list
            .configured_effort
            .filter(|level| entry.efforts.contains(level));
    }
    group
}

/// Why Codex didn't answer a question.
enum Failed {
    /// It said no, with this code.
    Refused(i64),
    /// What came was no answer.
    Silent,
}

/// JSON-RPC's code for a question that makes no sense, here for this account.
const INVALID_REQUEST: i64 = -32600;

/// Lists the models of Codex, then asks for the user's plan.
fn discover(
    mut stdin: impl Write,
    mut stdout: impl BufRead,
    probe: &Probe,
    publish: &dyn Fn(Answer),
) -> Result<(), Failed> {
    let mut id = 0;
    let mut rpc = |method: &str, params: Value| -> Result<Value, Failed> {
        id += 1;
        writeln!(
            stdin,
            "{}",
            json!({"id":id,"method":method,"params":params})
        )
        .map_err(|_| Failed::Silent)?;
        stdin.flush().map_err(|_| Failed::Silent)?;
        loop {
            let mut line = String::new();
            if stdout
                .by_ref()
                .take(2 * 1024 * 1024)
                .read_line(&mut line)
                .map_err(|_| Failed::Silent)?
                == 0
                || !line.ends_with('\n')
            {
                return Err(Failed::Silent);
            }
            let mut reply: Value = serde_json::from_str(&line).map_err(|_| Failed::Silent)?;
            if reply["id"] == id {
                if method == "initialize" {
                    writeln!(stdin, "{}", json!({"method":"initialized","params":{}}))
                        .map_err(|_| Failed::Silent)?;
                }
                let code = reply["error"]["code"].as_i64();
                let refused = Failed::Refused(code.unwrap_or_default());
                return reply.get_mut("result").map(Value::take).ok_or(refused);
            }
        }
    };
    rpc(
        "initialize",
        json!({"clientInfo":{"name":"globe","version":env!("CARGO_PKG_VERSION")}}),
    )?;
    let (config, backends) = match probe {
        Probe::Desktop { .. } => (
            rpc("config/read", json!({"includeLayers":false})).unwrap_or(Value::Null),
            rpc("modelProvider/list", json!({})).unwrap_or(Value::Null),
        ),
        Probe::Builtin => (Value::Null, Value::Null),
    };
    let setting = |key: &str| config["config"][key].as_str().map(String::from);
    let configured = setting("model");
    let configured_effort = setting("model_reasoning_effort");
    let default = backends["defaultProviderId"].as_str();
    let mut groups = vec![Group::new(Provider::Codex, State::Ready)];
    for p in backends["data"].as_array().into_iter().flatten() {
        let Some(key) = p["id"].as_str() else {
            continue;
        };
        let group = Group {
            backend: Some(key.into()),
            name: format!("Codex · {}", one_line(p["name"].as_str().unwrap_or(key))),
            ..Group::new(Provider::Codex, State::Ready)
        };
        let choice = Model {
            id: None,
            ..group.model("")
        };
        if Some(key) != default && choice.validate().is_ok() {
            groups.push(group);
        }
    }
    for group in &mut groups {
        let mut recommended = None;
        let mut cursor = Value::Null;
        for _ in 0..20 {
            let mut params = json!({"limit":100,"includeHidden":false,"cursor":cursor});
            if let Some(backend) = &group.backend {
                params["modelProvider"] = json!(backend);
            }
            let response = match rpc("model/list", params) {
                Ok(r) => r,
                Err(_) if group.backend.is_some() => break,
                Err(failed) => return Err(failed),
            };
            for item in response["data"].as_array().ok_or(Failed::Silent)? {
                let Some(value) = item["model"].as_str() else {
                    continue;
                };
                if item["hidden"] == true
                    || group.model(value).validate().is_err()
                    || group.entries.iter().any(|e| e.id == value)
                {
                    continue;
                }
                if item["isDefault"] == true {
                    recommended = Some(value.to_owned());
                }
                let efforts: Vec<String> = item["supportedReasoningEfforts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|e| e["reasoningEffort"].as_str())
                    .filter(|e| !e.is_empty() && e.len() <= 32 && !e.contains(char::is_control))
                    .take(12)
                    .map(String::from)
                    .collect();
                // Codex applies the configured effort to every model that takes it.
                let level = [
                    configured_effort.as_deref(),
                    item["defaultReasoningEffort"].as_str(),
                ]
                .into_iter()
                .flatten()
                .find(|level| efforts.iter().any(|e| e == level))
                .map(String::from);
                group.entries.push(Entry {
                    id: value.into(),
                    name: one_line(item["displayName"].as_str().unwrap_or(value)),
                    efforts,
                    level,
                    resolved: value.into(),
                    older: false,
                });
            }
            let Some(next) = response["nextCursor"].as_str().filter(|s| !s.is_empty()) else {
                break;
            };
            cursor = json!(next);
        }
        // Codex applies the configured model to every backend.
        group.configure(configured.clone().or(recommended));
    }
    if matches!(probe, Probe::Builtin) {
        publish(Answer::Models(groups));
        return Ok(());
    }
    publish(Answer::Models(groups.clone()));
    match rpc("account/rateLimits/read", Value::Null) {
        Ok(plan) => publish(Answer::Limits(codex_limits(&plan))),
        // The account has no plan. Any other error says nothing about it.
        Err(Failed::Refused(INVALID_REQUEST)) => publish(Answer::Limits(Limits::default())),
        Err(_) => {}
    }
    // The discovery process runs outside the project. Only enabled skills
    // the CLI exposes there are appropriate in a shared model catalog.
    if let Ok(result) = rpc("skills/list", json!({"cwds":[]})) {
        let commands = codex_skills(&result);
        if !commands.is_empty() {
            for group in &mut groups {
                group.commands.clone_from(&commands);
            }
            publish(Answer::Models(groups));
        }
    }
    Ok(())
}

fn codex_skills(reply: &Value) -> Vec<ListedCommand> {
    let mut seen = std::collections::HashSet::new();
    reply["data"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|entry| entry["skills"].as_array().into_iter().flatten())
        .filter_map(|skill| {
            let name = skill["name"].as_str()?.trim();
            if skill["enabled"] != true
                || !matches!(skill["scope"].as_str(), Some("user" | "system" | "admin"))
                || name.is_empty()
                || name.len() > 160
                || name
                    .chars()
                    .any(|c| c.is_control() || c.is_whitespace() || "$/".contains(c))
                || !seen.insert(name)
            {
                return None;
            }
            let description = skill["description"].as_str().unwrap_or("");
            Some(ListedCommand {
                name: name.into(),
                description: one_line(&description.chars().take(DESCRIPTION).collect::<String>()),
                hint: String::new(),
                builtin: false,
            })
        })
        .take(1024)
        .collect()
}

/// Every limit of the plan. An older Codex names only the main one.
fn codex_limits(plan: &Value) -> Limits {
    let mut limits = codex::limits(&plan["rateLimits"]);
    let named = plan["rateLimitsByLimitId"].as_object();
    for limit in named.into_iter().flat_map(|named| named.values()) {
        limits.merge(codex::limits(limit));
    }
    limits
}

#[cfg(any(test, feature = "test-support"))]
const CODEX_LEVELS: [&str; 7] = [
    "low",
    "medium",
    "high",
    "xhigh",
    "max",
    "ultra",
    "persistent",
];

impl Catalog {
    /// Claude's list as recorded, set to Fable at high effort, beside a short Codex list set to its
    /// second model at extra high. Claude has not reported the effort of Haiku yet.
    #[cfg(any(test, feature = "test-support"))]
    pub fn sample() -> Self {
        let mut list = recorded();
        list.configured = Some("claude-fable-5-2".into());
        list.configured_effort = Some("high".into());
        let mut claude = claude_group(list);
        for entry in &mut claude.entries {
            if entry.name.starts_with("Opus") || entry.name.starts_with("Sonnet") {
                entry.level = Some("medium".into());
            }
        }
        let mut codex = Group::new(Provider::Codex, State::Ready);
        for (id, name) in [
            ("gpt-6.3-astra", "GPT-6.3-Astra"),
            ("gpt-6.2-sol", "GPT-6.2-Sol"),
        ] {
            codex.entries.push(Entry {
                id: id.into(),
                name: name.into(),
                efforts: CODEX_LEVELS.map(String::from).into(),
                level: Some("xhigh".into()),
                resolved: id.into(),
                older: false,
            });
        }
        codex.configure(Some("gpt-6.2-sol".into()));
        let mut catalog = Self::loading();
        catalog.accept(Provider::Codex, Ok(vec![codex]));
        catalog.accept(Provider::Claude, Ok(vec![claude]));
        catalog
    }
}

#[cfg(any(test, feature = "test-support"))]
fn recorded() -> claude::ModelList {
    let answers: String = include_str!("../../../fixtures/claude-code/models.jsonl")
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("the recorded list"))
        .filter(|line| line["dir"] == "out")
        .map(|line| format!("{}\n", line["msg"]))
        .collect();
    claude::list_models(Vec::new(), answers.as_bytes()).expect("the recorded list")
}

#[cfg(test)]
mod tests;
