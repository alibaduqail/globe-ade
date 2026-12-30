use super::{Connection, Frame, Launch, SessionPolicy, frame, v2};
use crate::claude::Image;
use crate::runtime::{InteractionMode, Order, Update, emit};
use crate::session::{Event, SessionId, SessionInfo};
use async_channel::Sender;
use async_io::Timer;
use futures_lite::future::FutureExt;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::io::{self, Error};
use std::time::Duration;

pub(super) struct Ready {
    pub info: SessionInfo,
    pub plan: Option<Plan>,
    images: bool,
}

pub(super) enum Plan {
    Config {
        id: String,
        category: String,
        value: String,
    },
    Mode(String),
}

fn plan_id(id: &Value) -> Option<&str> {
    id.as_str()
        .filter(|id| matches!(id.rsplit('#').next(), Some("plan" | "architect")))
}

fn mode_option(option: &Value) -> bool {
    matches!(
        option["category"].as_str(),
        Some("mode" | "collaboration_mode")
    )
}

impl Plan {
    fn offered(setup: &Value) -> Option<Self> {
        if !setup["configOptions"].is_null() && !setup["configOptions"].is_array() {
            return None;
        }
        let mut modes = setup["configOptions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|o| mode_option(o));
        if let Some(option) = modes.next() {
            let id = option["id"].as_str().filter(|s| !s.trim().is_empty())?;
            option["currentValue"].as_str().filter(|s| !s.is_empty())?;
            if modes.next().is_some() || select(setup, id).is_none() {
                return None;
            }
            let value = choices(option).find_map(plan_id)?;
            return Some(Self::Config {
                id: id.to_owned(),
                category: option["category"].as_str()?.to_owned(),
                value: value.to_owned(),
            });
        }
        let modes = &setup["modes"];
        modes["currentModeId"].as_str().filter(|s| !s.is_empty())?;
        modes["availableModes"]
            .as_array()?
            .iter()
            .find_map(|m| plan_id(&m["id"]))
            .map(|id| Self::Mode(id.to_owned()))
    }

    fn check_config(&self, config: &Value, model: &str) -> io::Result<()> {
        if let Some(active) = model_option(config)
            && active["currentValue"] != model
        {
            return Err(Error::other(
                "The ACP agent changed the selected model in Plan mode.",
            ));
        }
        let options = config["configOptions"]
            .as_array()
            .ok_or_else(|| Error::other("The ACP agent omitted its configuration in Plan mode."))?;
        let mut modes = options.iter().filter(|o| mode_option(o));
        let confirmed = match self {
            Self::Config {
                id,
                category,
                value,
            } => {
                select(config, id).is_some_and(|option| {
                    option["category"] == category.as_str()
                        && option["currentValue"] == value.as_str()
                }) && modes.count() == 1
            }
            Self::Mode(_) => modes.next().is_none(),
        };
        if !confirmed {
            return Err(Error::other("The ACP agent did not confirm Plan mode."));
        }
        Ok(())
    }

    pub(super) fn check_update(&self, update: &Value, model: &str) -> io::Result<()> {
        match update["sessionUpdate"].as_str() {
            Some("config_option_update") => self.check_config(update, model),
            Some("current_mode_update") => {
                let (Self::Mode(value) | Self::Config { value, .. }) = self;
                if update["currentModeId"] != value.as_str() {
                    return Err(Error::other("The ACP agent left Plan mode."));
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

pub(super) fn reopen(caps: &Value) -> Option<&'static str> {
    if caps["loadSession"] == true {
        Some("session/load")
    } else if caps["sessionCapabilities"]["resume"].is_object() {
        Some("session/resume")
    } else {
        None
    }
}

/// Only selectable, single-line IDs are safe to copy into an editable profile.
pub struct AcpModels {
    pub ids: Vec<String>,
    pub partial: bool,
    pub plan: bool,
}

impl AcpModels {
    pub const LIMIT: usize = 100;

    pub fn valid_id(id: &str) -> bool {
        !id.is_empty()
            && id.len() <= 180
            && !id.starts_with('-')
            && !id.chars().any(|c| c.is_control() || c.is_whitespace())
    }

    pub(super) fn offered(setup: &Value, can_plan: bool) -> Self {
        let mut ids = Vec::new();
        let mut seen = HashSet::new();
        let mut partial = false;
        let mut add = |value: &Value| {
            let Some(model) = value.as_str().filter(|id| Self::valid_id(id)) else {
                partial = true;
                return;
            };
            if ids.len() < Self::LIMIT {
                if seen.insert(model.to_owned()) {
                    ids.push(model.to_owned());
                }
            } else if !seen.contains(model) {
                partial = true;
            }
        };
        if let Some(option) = model_option(setup) {
            if !option["currentValue"].is_null() {
                add(&option["currentValue"]);
            }
            choices(option).for_each(add);
        } else {
            let models = &setup["models"];
            if !models["currentModelId"].is_null() {
                add(&models["currentModelId"]);
            }
            if let Some(options) = models["availableModels"].as_array() {
                for option in options {
                    add(&option["modelId"]);
                }
            }
        }
        Self {
            ids,
            partial,
            plan: can_plan && Plan::offered(setup).is_some(),
        }
    }
}

impl Ready {
    pub fn prompt(&self, order: &Order, text: &str) -> io::Result<Value> {
        if !self.images && order.has_images() {
            return Err(Error::other(
                "This ACP agent does not accept pictures. Remove the picture and send again.",
            ));
        }
        let mut prompt = Vec::new();
        for file in order.image_paths()? {
            let Image::Base64 { media_type, data } = Image::read(&file)?;
            prompt.push(json!({"type":"image","mimeType":media_type,"data":data}));
        }
        if prompt.is_empty() || !text.trim().is_empty() {
            prompt.push(json!({"type":"text","text":text}));
        }
        Ok(json!({"sessionId":self.info.id,"prompt":prompt}))
    }
}

impl Connection<'_> {
    pub(super) async fn initialize(&mut self, suggestions: bool) -> io::Result<Value> {
        let mut capabilities = json!({"elicitation":{"form":{}}});
        if suggestions {
            capabilities["session"] = json!({"promptSuggestions":{}});
        }
        let info = json!({"name":"globe","title":"Globe ADE","version":env!("CARGO_PKG_VERSION")});
        let mut hello = self
            .call(
                "initialize",
                json!({
                    "protocolVersion":2, "capabilities":capabilities, "info":info,
                    "clientCapabilities":capabilities, "clientInfo":info
                }),
            )
            .await?;
        self.v2 = v2::negotiate(&mut hello)?;
        Ok(hello)
    }

    pub(super) async fn new_session(&mut self, params: Value) -> io::Result<(SessionId, Value)> {
        let setup = self.call("session/new", params).await?;
        let id = setup["sessionId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| Error::other("The agent omitted its ACP session ID."))?;
        Ok((SessionId::new(id), setup))
    }

    pub(super) async fn open(
        &mut self,
        launch: &Launch,
        output: &Sender<Update>,
    ) -> io::Result<Ready> {
        let cwd = launch
            .cwd
            .to_str()
            .ok_or_else(|| Error::other("ACP requires a UTF-8 project path."))?;
        let hello = self.initialize(launch.settings.prompt_suggestions).await?;
        let caps = &hello["agentCapabilities"];
        let client = crate::runtime::servers::Client::Acp {
            http: caps["mcpCapabilities"]["http"] == true,
        };
        let mut servers = launch
            .settings
            .mcp_servers(client, &launch.cwd)
            .into_values()
            .collect::<Vec<_>>();
        if let Some(bridge) = &launch.settings.bridge {
            let command = bridge
                .command
                .to_str()
                .filter(|_| bridge.command.is_absolute())
                .ok_or_else(|| {
                    Error::other("The Globe MCP bridge requires an absolute UTF-8 path.")
                })?;
            let env = bridge
                .env
                .iter()
                .map(|(name, value)| json!({"name":name,"value":value}))
                .collect::<Vec<_>>();
            servers.push(json!({"name":"globe","command":command,"args":bridge.args,"env":env}));
        }
        if self.v2.is_some() {
            servers.retain_mut(|server| {
                if server["type"] == "http" {
                    return true;
                }
                server["type"] = json!("stdio");
                caps["mcpCapabilities"]["stdio"] == true
            });
        }
        let mut params = json!({"cwd":cwd,"mcpServers":servers});
        let (id, mut setup) = if let Some(id) = &launch.resume {
            let Some(method) = reopen(caps).filter(|_| !id.as_str().is_empty()) else {
                emit(output, Event::ResumeFailed).await?;
                return Err(Error::other(
                    "This agent cannot reload the saved ACP session. Start fresh to continue.",
                ));
            };
            params["sessionId"] = json!(id);
            let setup = match self.call(method, params).await {
                Ok(setup)
                    if setup
                        .get("sessionId")
                        .is_none_or(|actual| actual == id.as_str()) =>
                {
                    setup
                }
                result => {
                    emit(output, Event::ResumeFailed).await?;
                    return Err(result.err().unwrap_or_else(|| {
                        Error::other("The agent loaded a different ACP session.")
                    }));
                }
            };
            (id.clone(), setup)
        } else {
            self.new_session(params).await?
        };
        let requested = launch
            .settings
            .model
            .as_deref()
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"));
        let (model, plan) = match launch.policy {
            SessionPolicy::AgentManaged => {
                let model = self.select_model(&id, &mut setup, requested).await?;
                let plan = if launch.settings.interaction == InteractionMode::Plan {
                    Some(self.enter_plan(&id, &setup, &model).await?)
                } else {
                    None
                };
                (model, plan)
            }
            SessionPolicy::KiroSupervised => {
                (self.supervise_kiro(&id, setup, requested).await?, None)
            }
        };
        let images = caps["promptCapabilities"]["image"] == true;
        let _ = launch.session.images.set(images);
        Ok(Ready {
            info: SessionInfo {
                id,
                cwd: cwd.to_owned(),
                model,
            },
            plan,
            images,
        })
    }

    // session/load replays the provider's old messages before its response.
    // The local transcript already has them. No prompt is live in this phase.
    pub(super) async fn call(&mut self, method: &str, params: Value) -> io::Result<Value> {
        self.call_with_updates(method, params, |_| Ok(())).await
    }

    async fn call_with_updates(
        &mut self,
        method: &str,
        mut params: Value,
        mut observe: impl FnMut(&Value) -> io::Result<()>,
    ) -> io::Result<Value> {
        if self.v2.is_some() && method == "session/set_config_option" {
            params["type"] = json!("id");
        }
        let session = params["sessionId"].clone();
        let asked = self.request(method, &params).await?;
        let read = async {
            while let Some(super::Incoming::Line(line)) =
                self.reader.next(None, self.exited).await?
            {
                match frame(&line, self.hide_errors)? {
                    Frame::Response { id, result } if asked == id => {
                        let mut response = result.map_err(|error| {
                            Error::new(error.kind(), format!("ACP {method} failed. {error}"))
                        })?;
                        if self.v2.is_some() {
                            v2::config(&mut response);
                            if let Some(fields) = response.as_object_mut() {
                                fields.remove("models");
                                fields.remove("modes");
                            }
                        }
                        return Ok(response);
                    }
                    Frame::Request { id, method, .. } => self.reject(id, &method).await?,
                    Frame::Notification {
                        method: event,
                        params,
                    } if event == "session/update"
                        && (method == "session/new" || params["sessionId"] == session)
                        && params["update"]["sessionUpdate"] == "available_commands_update" =>
                    {
                        if let Some(id) = params["sessionId"].as_str()
                            && let Some(commands) = super::Commands::update(&params["update"])
                        {
                            self.pending_commands = Some((id.to_owned(), commands));
                        }
                    }
                    Frame::Notification { method, mut params }
                        if method == "session/update" && params["sessionId"] == session =>
                    {
                        let update = &mut params["update"];
                        if let Some(v2) = &mut self.v2 {
                            v2.user_message(update, None);
                            v2::config(update);
                        }
                        if matches!(
                            update["sessionUpdate"].as_str(),
                            Some("config_option_update" | "current_mode_update")
                        ) {
                            observe(update)?;
                        }
                    }
                    _ => {}
                }
            }
            Err(Error::other(format!(
                "The agent closed its connection during ACP {method}."
            )))
        };
        read.or(async {
            let seconds = if matches!(method, "authenticate" | "auth/login") {
                600
            } else {
                30
            };
            Timer::after(Duration::from_secs(seconds)).await;
            Err(Error::other(format!(
                "The agent did not reply to ACP {method} within {seconds} seconds."
            )))
        })
        .await
    }

    async fn supervise_kiro(
        &mut self,
        id: &SessionId,
        mut config: Value,
        requested: Option<&str>,
    ) -> io::Result<String> {
        let option = kiro_model(&config);
        let current = option.and_then(|o| o["currentValue"].as_str());
        let mut model = requested.or(current).map(str::to_owned);
        // Kiro v3 accepts unlisted models and can omit the model option
        // until after the write succeeds. Never fall back to session/set_model.
        if let Some(value) = requested
            && Some(value) != current
        {
            let key = option.and_then(|o| o["id"].as_str()).unwrap_or("model");
            config = self
                .call(
                    "session/set_config_option",
                    json!({"sessionId":id,"configId":key,"value":value}),
                )
                .await?;
        }
        if !select(&config, "autopilot").is_some_and(|o| offers(o, "off")) {
            return Err(Error::other(
                "Kiro did not offer Supervised mode (Autopilot off).",
            ));
        }

        let mut check_model = |options: &Value| {
            if let Some(active) = kiro_model(options) {
                let actual = active["currentValue"]
                    .as_str()
                    .ok_or_else(|| Error::other("Kiro omitted the active model."))?;
                if model.get_or_insert_with(|| actual.to_owned()) != actual {
                    return Err(Error::other(
                        "Kiro changed the selected model during setup.",
                    ));
                }
            }
            Ok(())
        };
        check_model(&config)?;
        let confirmed = self
            .call_with_updates(
                "session/set_config_option",
                json!({"sessionId":id,"configId":"autopilot","value":"off"}),
                &mut check_model,
            )
            .await?;
        if !select(&confirmed, "autopilot").is_some_and(|o| o["currentValue"] == "off") {
            return Err(Error::other(
                "Kiro did not confirm Supervised mode (Autopilot off).",
            ));
        }
        check_model(&confirmed)?;
        Ok(model.unwrap_or_else(|| "ACP agent".to_owned()))
    }

    async fn enter_plan(&mut self, id: &SessionId, setup: &Value, model: &str) -> io::Result<Plan> {
        let plan = Plan::offered(setup)
            .ok_or_else(|| Error::other("This ACP session did not offer native Plan mode."))?;
        let observe = |update: &Value| plan.check_update(update, model);
        match &plan {
            Plan::Config { id: key, value, .. }
                if !select(setup, key).is_some_and(|o| o["currentValue"] == value.as_str()) =>
            {
                let confirmed = self
                    .call_with_updates(
                        "session/set_config_option",
                        json!({"sessionId":id,"configId":key,"value":value}),
                        observe,
                    )
                    .await?;
                if let Some(original) = model_option(setup)
                    && model_option(&confirmed).is_none_or(|o| o["id"] != original["id"])
                {
                    return Err(Error::other(
                        "The ACP agent did not confirm the selected model in Plan mode.",
                    ));
                }
                plan.check_config(&confirmed, model)?;
            }
            Plan::Config { .. } => plan.check_config(setup, model)?,
            Plan::Mode(value) if setup["modes"]["currentModeId"] != value.as_str() => {
                // ACP v1 acknowledges session/set_mode with an empty result.
                let result = self
                    .call_with_updates(
                        "session/set_mode",
                        json!({"sessionId":id,"modeId":value}),
                        observe,
                    )
                    .await?;
                if !result
                    .as_object()
                    .is_some_and(|fields| fields.keys().all(|key| key == "_meta"))
                {
                    return Err(Error::other("The ACP agent did not confirm Plan mode."));
                }
            }
            Plan::Mode(_) => {}
        }
        Ok(plan)
    }

    async fn select_model(
        &mut self,
        id: &SessionId,
        setup: &mut Value,
        requested: Option<&str>,
    ) -> io::Result<String> {
        let option = model_option(setup);
        let models = &setup["models"];
        let current = option.map_or(&models["currentModelId"], |o| &o["currentValue"]);
        let Some(model) = requested else {
            return Ok(current.as_str().unwrap_or("ACP agent").to_owned());
        };
        if current == model {
            return Ok(model.to_owned());
        }
        let unavailable = || {
            Error::other(format!(
                "The selected model '{model}' is unavailable in this ACP session."
            ))
        };
        let mut mode = None;
        if let Some(option) = option {
            if !offers(option, model) {
                return Err(unavailable());
            }
            let selected = self
                .call_with_updates(
                    "session/set_config_option",
                    json!({
                        "sessionId":id,"configId":option["id"],"value":model
                    }),
                    |update| {
                        if update["sessionUpdate"] == "current_mode_update" {
                            mode = Some(update["currentModeId"].clone());
                        }
                        Ok(())
                    },
                )
                .await?;
            if !model_option(&selected).is_some_and(|active| {
                active["currentValue"] == model && active["id"] == option["id"]
            }) {
                return Err(Error::other(
                    "The agent did not apply the selected ACP model.",
                ));
            }
            setup["configOptions"] = selected["configOptions"].clone();
        } else {
            if !models["availableModels"]
                .as_array()
                .is_some_and(|all| all.iter().any(|o| o["modelId"] == model))
            {
                return Err(unavailable());
            }
            self.call_with_updates(
                "session/set_model",
                json!({"sessionId":id,"modelId":model}),
                |update| {
                    if update["sessionUpdate"] == "config_option_update" {
                        setup["configOptions"] = update["configOptions"].clone();
                    } else {
                        mode = Some(update["currentModeId"].clone());
                    }
                    Ok(())
                },
            )
            .await?;
        }
        if let Some(mode) = mode
            && let Some(modes) = setup["modes"].as_object_mut()
        {
            modes.insert("currentModeId".into(), mode);
        }
        Ok(model.to_owned())
    }
}

fn offers(option: &Value, value: &str) -> bool {
    choices(option).any(|choice| choice == value)
}

fn choices(option: &Value) -> impl Iterator<Item = &Value> {
    option["options"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|choice| {
            choice["options"]
                .as_array()
                .map_or_else(|| std::slice::from_ref(choice), Vec::as_slice)
        })
        .map(|choice| &choice["value"])
}

fn select<'a>(config: &'a Value, id: &str) -> Option<&'a Value> {
    let mut matching = config["configOptions"]
        .as_array()?
        .iter()
        .filter(|o| o["id"] == id);
    let option = matching.next()?;
    (option["type"] == "select" && matching.next().is_none()).then_some(option)
}

fn kiro_model(config: &Value) -> Option<&Value> {
    select(config, "model").or_else(|| model_option(config))
}

fn model_option(response: &Value) -> Option<&Value> {
    response["configOptions"]
        .as_array()?
        .iter()
        .find(|o| {
            o["category"] == "model"
                && o["type"] == "select"
                && o["id"].as_str().is_some_and(|id| !id.trim().is_empty())
        })
        .or_else(|| select(response, "model").filter(|option| option["category"].is_null()))
}
