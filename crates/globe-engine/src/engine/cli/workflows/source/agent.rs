use super::super::{Driver, Returns};
use super::*;
use std::path::Path;
use uuid::Uuid;

impl Parser<'_> {
    pub(super) fn agent(&mut self, name: &str, catch: bool) -> Result<Step> {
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
                            "instanceId" => instance = Some(p.fixed_string()?),
                            "model" => model = Some(p.fixed_string()?),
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
                    if p.fixed_string()? != "approval-required" {
                        return Err("Native workflow agents require approval-required mode.".into());
                    }
                }
                "interactionMode" => {
                    plan = match p.fixed_string()?.as_str() {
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
                        kind = Some(p.fixed_string()?);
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
        let returns = shape.agent_returns();
        let json = returns.is_none() && shape != Schema::String;
        let shape = if catch { Schema::attempt(shape) } else { shape };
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
            json,
            catch,
        })
    }

    fn project(&mut self) -> Result<()> {
        let value = self.fixed_string()?;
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
    // A flat object keeps the native check, which also rejects duplicate
    // keys. Program::check_output checks every other shape.
    fn agent_returns(&self) -> Option<Returns> {
        let Self::Struct(fields) = self else {
            return None;
        };
        let mut shape = serde_json::Map::new();
        for (key, field) in fields {
            let kind = match field {
                Self::String => "string",
                Self::Boolean => "boolean",
                Self::Number => "number",
                _ => return None,
            };
            shape.insert(key.clone(), Value::from(kind));
        }
        serde_json::from_value(Value::Object(shape)).ok()
    }
}
