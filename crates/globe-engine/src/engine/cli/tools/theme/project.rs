use super::{ROLES, ROW_ITEMS, Read, TOKENS, appearance::Preferences};
use crate::engine::Engine;
use globe_core::policy::{self, Capability};
use serde_json::Value;
use std::io;

impl Engine {
    pub fn can_read_project_theme(&self, project: &str) -> bool {
        self.0.linked.is_none()
            && self.0.archive.is_some()
            && policy::current().allows(Capability::Desktop)
            && policy::current().allows(Capability::McpGateway)
            && self.service_ready(project)
    }

    pub fn project_theme(&self, project: &str, query: Read) -> io::Result<Option<Value>> {
        if !self.can_read_project_theme(project) {
            return Ok(None);
        }
        let Some(archive) = &self.0.archive else {
            return Ok(None);
        };
        let prefs = Preferences::saved(archive.root())?;
        let Some(mut result) =
            prefs.describe_saved(query.theme_id.as_ref().map(|id| id.0.as_str()))
        else {
            return Ok(None);
        };
        result["guide"] = Value::String(format!(
            "Read-only saved Globe appearance. In system mode the live tone is unavailable. Check selection.light and selection.dark. When these differ in system mode, current is empty. Custom theme aliases follow the saved order and can change. Pass a listed themeId for its palette. Color roles are {}. Syntax tokens are {}. Sidebar items are {}. A spacer separates items on a line.",
            ROLES.join(", "),
            TOKENS.join(", "),
            ROW_ITEMS.join(", ")
        ));
        Ok(self.can_read_project_theme(project).then_some(result))
    }
}
