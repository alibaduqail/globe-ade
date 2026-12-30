use super::Connection;
use crate::{
    runtime::{
        Protocol, Update,
        acp::{self, AcpModels, Auth, Check, Report},
        emit, launch,
    },
    session::{Event, SessionId, SessionInfo},
};
use async_channel::Sender;
use serde_json::{Value, json};
use std::{
    cell::Cell,
    io::{self, Error, ErrorKind, Write},
    path::Path,
    process::Command as Process,
};

const HOOK: &str = r#"
export default function (pi) {
  pi.on("tool_call", async (event, ctx) => {
    const {toolCallId, toolName, input} = event;
    if (["read", "grep", "find", "ls"].includes(toolName) &&
        pi.getAllTools?.().some(tool => tool.name === toolName &&
          tool.sourceInfo?.source === "builtin" &&
          ["builtin:" + toolName, "<builtin:" + toolName + ">"].includes(tool.sourceInfo.path))) return;
    const message = JSON.stringify({toolCallId, toolName, input});
    if (message.length <= 262144 &&
        await ctx.ui.confirm("Globe tool request", message, {signal: ctx.signal}) === true) return;
    return {block: true, reason: "Globe did not approve this tool call."};
  });
  pi.on("session_start", (_event, ctx) => ctx.ui.setStatus("globe-approval", "ready"));
}
"#;

pub(in crate::runtime) fn configure(
    process: &mut Process,
    launch: &acp::Launch,
    probe: bool,
) -> io::Result<tempfile::NamedTempFile> {
    let mut hook = tempfile::Builder::new()
        .prefix("globe-pi-")
        .suffix(".ts")
        .tempfile()?;
    hook.write_all(HOOK.as_bytes())?;
    process
        .args([
            "--offline",
            "--no-extensions",
            "--no-skills",
            "--no-prompt-templates",
            "--no-context-files",
            "--extension",
        ])
        .arg(hook.path());
    if probe {
        process.args(["--no-session", "--no-tools"]);
    } else if let Some(session) = &launch.resume {
        if !valid_session(session.as_str()) {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "Invalid saved Pi session ID. Start fresh to continue.",
            ));
        }
        process.args(["--session", session.as_str()]);
    }
    Ok(hook)
}

// Pi accepts paths and even partial session IDs. Only pass back a full native UUID.
fn valid_session(id: &str) -> bool {
    id.len() == 36 && uuid::Uuid::parse_str(id).is_ok()
}

pub(super) struct Ready {
    pub info: SessionInfo,
    pub images: bool,
    pub window: Option<u64>,
}

fn model_name(model: &Value) -> Option<String> {
    let provider = model["provider"].as_str().filter(|s| !s.is_empty())?;
    let id = model["id"].as_str().filter(|s| !s.is_empty())?;
    let name = format!("{provider}/{id}");
    AcpModels::valid_id(&name).then_some(name)
}

fn images(model: &Value) -> bool {
    model["input"]
        .as_array()
        .is_some_and(|inputs| inputs.iter().any(|kind| kind == "image"))
}

impl Connection<'_> {
    async fn state(&mut self) -> io::Result<Value> {
        let state = self.call(json!({"type":"get_state"})).await?;
        if !self.supervised {
            return Err(Error::other(
                "Pi did not load Globe’s approval hook. No prompt was sent.",
            ));
        }
        Ok(state)
    }

    async fn models(&mut self) -> io::Result<Vec<Value>> {
        let mut available = self.call(json!({"type":"get_available_models"})).await?;
        match available["models"].take() {
            Value::Array(models) => Ok(models),
            _ => Err(Error::other("Pi did not return its model list.")),
        }
    }

    async fn select(&mut self, current: Value, requested: Option<&str>) -> io::Result<Value> {
        let Some(name) =
            requested.filter(|name| !name.is_empty() && !name.eq_ignore_ascii_case("default"))
        else {
            return Ok(current);
        };
        if model_name(&current).as_deref() == Some(name) {
            return Ok(current);
        }
        // Both provider and model IDs can contain slashes. Pi owns the split.
        let models = self.models().await?;
        let mut matches = models
            .iter()
            .filter(|model| model_name(model).as_deref() == Some(name));
        let Some(model) = matches.next() else {
            return Err(Error::other(
                "The selected Pi model is unavailable. Check /login and refresh the model list.",
            ));
        };
        if matches.next().is_some() {
            return Err(Error::other("More than one Pi model has this ID."));
        }
        let chosen = self
            .call(json!({"type":"set_model","provider":model["provider"],"modelId":model["id"]}))
            .await?;
        if chosen["provider"] != model["provider"] || chosen["id"] != model["id"] {
            return Err(Error::other("Pi selected a different model."));
        }
        Ok(chosen)
    }

    pub(super) async fn open(
        &mut self,
        launch: &acp::Launch,
        output: &Sender<Update>,
    ) -> io::Result<Ready> {
        let mut state = match self.state().await {
            Err(error) if launch.resume.is_some() && error.kind() == ErrorKind::UnexpectedEof => {
                emit(output, Event::ResumeFailed).await?;
                return Err(error);
            }
            result => result?,
        };
        let id = state["sessionId"].as_str().filter(|id| valid_session(id));
        if launch
            .resume
            .as_ref()
            .is_some_and(|saved| Some(saved.as_str()) != id)
        {
            emit(output, Event::ResumeFailed).await?;
            return Err(Error::other(
                "Pi opened a different session. Start fresh to continue.",
            ));
        }
        let id = SessionId::new(
            id.ok_or_else(|| Error::other("Pi did not return a valid session ID."))?,
        );
        if state["isStreaming"] == true || state["isCompacting"] == true {
            return Err(Error::other("The Pi session is already busy."));
        }
        let model = self
            .select(state["model"].take(), launch.settings.model.as_deref())
            .await?;
        let name = model_name(&model)
            .ok_or_else(|| Error::other("Pi has no model. Run pi and sign in with /login."))?;
        Ok(Ready {
            info: SessionInfo {
                id,
                model: name,
                cwd: launch.cwd.to_string_lossy().into_owned(),
            },
            images: images(&model),
            window: model["contextWindow"].as_u64().filter(|n| *n > 0),
        })
    }
}

pub(in crate::runtime) async fn probe(
    executable: &Path,
    config: acp::Launch,
    action: Check,
) -> io::Result<Report> {
    if matches!(action, Check::SignIn(_)) {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "Run pi and use /login in Terminal.",
        ));
    }
    let cwd = config.cwd.clone();
    let protocol = Protocol::Pi {
        launch: config,
        probe: true,
    };
    let (mut child, _hook) = launch(executable, &cwd, &protocol, || false)?;
    let (stdin, stdout) = child.channels()?;
    let exited = Cell::new(false);
    let mut pi = Connection::new(stdin, stdout, &exited);
    pi.state().await?;
    let models = pi.models().await?;
    let mut ids = Vec::new();
    let mut partial = false;
    let mut has_images = false;
    for model in &models {
        let Some(id) = model_name(model) else {
            partial = true;
            continue;
        };
        has_images |= images(model);
        if !ids.contains(&id) {
            if ids.len() == AcpModels::LIMIT {
                partial = true;
                break;
            }
            ids.push(id);
        }
    }
    Ok(Report {
        auth: if ids.is_empty() {
            Auth::SignedOut
        } else {
            Auth::SignedIn
        },
        methods: Vec::new(),
        resume: true,
        images: has_images,
        models: matches!(action, Check::Models).then_some(AcpModels {
            ids,
            partial,
            plan: false,
        }),
    })
}
