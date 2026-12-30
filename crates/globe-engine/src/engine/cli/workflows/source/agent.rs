use super::super::{Driver, Returns};
use super::*;
use std::path::Path;
use uuid::Uuid;

impl Parser<'_> {
    pub(super) fn agent(&mut self, name: &str) -> Result<Step> {
        let mut brief = None;
        let mut title = None;
        let mut provider = Driver::Project;
        let mut model = None;
        let mut timeout_seconds = None;
        let mut plan = false;
        let mut worktree = false;
        let mut shape = Schema::String;
        self.fields(|p, key| {
            match key {
                "brief" => brief = Some(Text::source(p.expr(0)?)),
                "title" => title = Some(Text::source(p.expr(0)?)),
                "timeout" => timeout_seconds = Some(p.duration()?),
                "project" => p.project()?,
                "model" => {
                    let mut instance = None;
                    p.fields(|p, field| {
                        match field {
                            "instanceId" => instance = Some(p.string()?),
                            "model" => model = Some(p.string()?),
                            _ => return Err(format!("Unsupported model option {field}.")),
                        }
                        Ok(())
                    })?;
                    provider = match instance.as_deref() {
                        Some("codex") => Driver::Codex,
                        Some("claude" | "claudeAgent") => Driver::Claude,
                        _ => return Err("Use the local codex or claude agent instance.".into()),
                    };
                    if model.is_none() {
                        return Err("Include the model name with the instanceId.".into());
                    }
                }
                "runtimeMode" => {
                    if p.string()? != "approval-required" {
                        return Err("Native workflow agents require approval-required mode.".into());
                    }
                }
                "interactionMode" => {
                    plan = match p.string()?.as_str() {
                        "plan" => true,
                        "default" => false,
                        _ => return Err("Use plan or default for interactionMode.".into()),
                    }
                }
                "workspace" => {
                    let mut kind = None;
                    p.fields(|p, field| {
                        if field != "type" {
                            return Err(format!("Unsupported workspace option {field}."));
                        }
                        kind = Some(p.string()?);
                        Ok(())
                    })?;
                    worktree = match kind.as_deref() {
                        Some("root") => false,
                        Some("worktree") => true,
                        _ => return Err("Use a root or worktree workspace.".into()),
                    };
                }
                "returns" => shape = p.schema(0)?,
                _ => return Err(format!("Unsupported agent option {key}.")),
            }
            Ok(())
        })?;
        let returns = shape.agent_returns()?;
        self.outputs.insert(name.to_owned(), shape);
        Ok(Step::Agent {
            name: name.to_owned(),
            brief: brief.ok_or("Include the agent brief.")?,
            title,
            provider,
            model,
            worktree,
            plan,
            timeout_seconds,
            returns,
        })
    }

    fn project(&mut self) -> Result<()> {
        let value = self.string()?;
        let id = if let Ok(id) = Uuid::try_parse(&value) {
            id.to_string()
        } else if Path::new(&value).is_absolute() && label(&value, 4096) {
            crate::engine::space_id(Path::new(&value))
        } else {
            return Err("Use an absolute project root or a local project ID.".into());
        };
        if self.project.as_ref().is_some_and(|earlier| *earlier != id) {
            return Err("All agents must use the same open local project.".into());
        }
        self.project = Some(id);
        Ok(())
    }
}

impl Schema {
    fn agent_returns(&self) -> Result<Option<Returns>> {
        let fields = match self {
            Self::String => return Ok(None),
            Self::Struct(fields) => fields,
            _ => return Err("An agent can return text or a flat Schema.Struct.".into()),
        };
        let mut shape = serde_json::Map::new();
        for (key, field) in fields {
            let kind = match field {
                Self::String => "string",
                Self::Boolean => "boolean",
                Self::Number => "number",
                _ => return Err("Use String, Boolean or Number for agent output fields.".into()),
            };
            shape.insert(key.clone(), Value::from(kind));
        }
        serde_json::from_value(Value::Object(shape))
            .map(Some)
            .map_err(|e| e.to_string())
    }
}
