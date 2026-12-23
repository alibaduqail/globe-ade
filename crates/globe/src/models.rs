//! The models each provider offers. The provider's own CLI is the only source, so nothing here
//! lists a model by name.
use crate::accounts::{self, Provider};
use globe_core::{claude, process::stop_group, runtime::CLAUDE_EFFORTS};
use gpui::{App, AppContext, BorrowAppContext, Global};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    io::{BufRead, BufReader, Read, Write},
    os::unix::process::CommandExt,
    process::{ChildStdin, ChildStdout, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

/// How long a CLI may take to list its models.
const LIST_TIMEOUT: Duration = Duration::from_secs(10);
/// How long it may then take to report the effort of each one.
const LEVELS_TIMEOUT: Duration = Duration::from_secs(40);

/// A model choice. Without an `id`, it means whatever the provider's CLI is set to use.
#[derive(Clone, Debug, Default, Hash, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Model {
    pub provider: Provider,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub backend: Option<String>,
}

impl Model {
    pub fn validate(&self) -> Result<(), String> {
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Loading,
    Ready,
    Failed(&'static str),
}

/// The models reached through one provider, or through one Codex backend.
#[derive(Clone, Debug)]
pub(crate) struct Group {
    pub provider: Provider,
    pub backend: Option<String>,
    pub name: String,
    pub entries: Vec<Entry>,
    /// What the CLI runs when it is not given a model.
    pub configured: Option<String>,
    pub state: State,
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
        }
    }

    pub fn model(&self, id: &str) -> Model {
        Model {
            provider: self.provider,
            id: Some(id.into()),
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

pub(crate) struct Catalog {
    groups: Vec<Group>,
    refreshing: HashSet<Provider>,
}

impl Global for Catalog {}

impl Catalog {
    pub fn groups(&self) -> &[Group] {
        &self.groups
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

    fn loading() -> Self {
        Self {
            groups: [Provider::Claude, Provider::Codex]
                .map(|provider| Group::new(provider, State::Loading))
                .into(),
            refreshing: HashSet::new(),
        }
    }

    /// A failed refresh keeps the list from the last one that worked.
    pub fn accept(&mut self, provider: Provider, loaded: Result<Vec<Group>, &'static str>) {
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

pub(crate) fn name(model: &Model, cx: &App) -> String {
    cx.global::<Catalog>().name(model)
}

pub(crate) fn initialize(cx: &mut App) {
    cx.set_global(Catalog::loading());
    #[cfg(test)]
    cx.set_global(Catalog::sample());
    refresh(cx);
}

/// Asks both CLIs again in the background. The current lists stay in use until they answer.
pub(crate) fn refresh(cx: &mut App) {
    if cx.background_executor().is_test() {
        return;
    }
    for provider in [Provider::Claude, Provider::Codex] {
        let catalog = cx.global_mut::<Catalog>();
        if !catalog.refreshing.insert(provider) {
            continue;
        }
        let known = catalog.groups.iter().filter(|g| g.provider == provider);
        let known = known.flat_map(|g| g.entries.clone()).collect();
        cx.spawn(async move |cx| {
            let (publish, lists) = async_channel::unbounded();
            let work = cx.background_spawn(async move { load(provider, known, &publish) });
            while let Ok(groups) = lists.recv().await {
                cx.update(|cx| {
                    cx.update_global(|catalog: &mut Catalog, _| {
                        catalog.accept(provider, Ok(groups))
                    })
                });
            }
            let failed = work.await.err();
            cx.update(|cx| {
                cx.update_global(|catalog: &mut Catalog, _| {
                    catalog.refreshing.remove(&provider);
                    if let Some(reason) = failed {
                        catalog.accept(provider, Err(reason));
                    }
                })
            });
        })
        .detach();
    }
}

type Lists = async_channel::Sender<Vec<Group>>;

/// Publishes the list as soon as it is known, and again as the levels of its models come in.
fn load(provider: Provider, known: Vec<Entry>, publish: &Lists) -> Result<(), &'static str> {
    match provider {
        Provider::Claude => ask(
            provider,
            // Safe mode keeps the user's hooks and plugins from running just to list models.
            &[
                "--print",
                "--safe-mode",
                "--strict-mcp-config",
                "--no-session-persistence",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--verbose",
            ],
            publish,
            move |stdin, stdout, publish| survey(stdin, stdout, &known, publish),
        ),
        Provider::Codex => ask(
            provider,
            &["app-server", "--listen", "stdio://"],
            publish,
            |stdin, stdout, publish| {
                if let Ok(groups) = discover(stdin, stdout) {
                    publish(groups);
                }
            },
        ),
    }
}

fn ask(
    provider: Provider,
    args: &[&str],
    publish: &Lists,
    talk: impl FnOnce(ChildStdin, BufReader<ChildStdout>, &dyn Fn(Vec<Group>)) + Send + 'static,
) -> Result<(), &'static str> {
    let program = provider
        .program()
        .ok_or("Not installed. Open Settings → AI subscriptions.")?;
    let failed = "Couldn’t load models. You can still enter a model ID.";
    let mut child = accounts::command(program)
        .args(args)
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
        talk(stdin, BufReader::new(stdout), &|groups| {
            let _ = tx.send(groups);
        });
    });
    let mut result = Err(failed);
    let mut deadline = Instant::now() + LIST_TIMEOUT;
    while let Ok(groups) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        if result.is_err() {
            result = Ok(());
            deadline = Instant::now() + LEVELS_TIMEOUT;
        }
        let _ = publish.try_send(groups);
    }
    let _ = stop_group(&mut child);
    result
}

/// Lists Claude's models, then asks for the effort of each one it has not reported before.
fn survey(
    mut stdin: impl Write,
    mut stdout: impl BufRead,
    known: &[Entry],
    publish: &dyn Fn(Vec<Group>),
) {
    let Ok(list) = claude::list_models(&mut stdin, &mut stdout) else {
        return;
    };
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
    publish(vec![group.clone()]);

    let mut unknown: Vec<usize> = (0..group.entries.len())
        .filter(|&i| group.entries[i].level.is_none() && !group.entries[i].efforts.is_empty())
        .collect();
    unknown.sort_by_key(|&i| group.entries[i].older);
    for i in unknown {
        let entry = &mut group.entries[i];
        let Ok(level) = claude::model_effort(&mut stdin, &mut stdout, &entry.id) else {
            return;
        };
        entry.level = level.filter(|level| entry.efforts.contains(level));
        publish(vec![group.clone()]);
    }
}

fn one_line(text: &str) -> String {
    text.replace(char::is_control, " ")
}

fn claude_group(list: claude::ModelList) -> Group {
    let mut group = Group::new(Provider::Claude, State::Ready);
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

fn discover(mut stdin: impl Write, mut stdout: impl BufRead) -> Result<Vec<Group>, ()> {
    let mut id = 0;
    let mut rpc = |method: &str, params: Value| -> Result<Value, ()> {
        id += 1;
        writeln!(
            stdin,
            "{}",
            json!({"id":id,"method":method,"params":params})
        )
        .map_err(|_| ())?;
        stdin.flush().map_err(|_| ())?;
        loop {
            let mut line = String::new();
            if stdout
                .by_ref()
                .take(2 * 1024 * 1024)
                .read_line(&mut line)
                .map_err(|_| ())?
                == 0
                || !line.ends_with('\n')
            {
                return Err(());
            }
            let mut reply: Value = serde_json::from_str(&line).map_err(|_| ())?;
            if reply["id"] == id {
                if method == "initialize" {
                    writeln!(stdin, "{}", json!({"method":"initialized","params":{}}))
                        .map_err(|_| ())?;
                }
                return reply.get_mut("result").map(Value::take).ok_or(());
            }
        }
    };
    rpc(
        "initialize",
        json!({"clientInfo":{"name":"globe","version":env!("CARGO_PKG_VERSION")}}),
    )?;
    let config = rpc("config/read", json!({"includeLayers":false})).unwrap_or(Value::Null);
    let setting = |key: &str| config["config"][key].as_str().map(String::from);
    let configured = setting("model");
    let configured_effort = setting("model_reasoning_effort");
    let backends = rpc("modelProvider/list", json!({})).unwrap_or(Value::Null);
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
                Err(_) => return Err(()),
            };
            for item in response["data"].as_array().ok_or(())? {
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
    Ok(groups)
}

#[cfg(test)]
mod tests;
