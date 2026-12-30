use crate::claude::ListedCommand;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashSet,
    sync::{Arc, Mutex, OnceLock},
};

#[derive(Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Commands {
    pub slash: Vec<ListedCommand>,
    pub skills: Vec<ListedCommand>,
}

/// Another session of the same binary can advertise different capabilities.
#[derive(Default)]
pub(in crate::runtime) struct Session {
    commands: Mutex<Arc<Commands>>,
    pub(in crate::runtime) images: OnceLock<bool>,
}

impl Session {
    pub(in crate::runtime) fn commands(&self) -> Arc<Commands> {
        self.commands.lock().expect("ACP commands").clone()
    }
    pub(super) fn set_commands(&self, commands: Commands) {
        *self.commands.lock().expect("ACP commands") = Arc::new(commands);
    }
}

impl Commands {
    pub(super) fn update(update: &Value) -> Option<Self> {
        if update["sessionUpdate"] != "available_commands_update" {
            return None;
        }
        let list = update["availableCommands"].as_array()?;
        let mut seen = HashSet::new();
        let mut result = Self::default();
        for item in list.iter().take(512) {
            let Some(raw) = item["name"].as_str() else {
                continue;
            };
            let skill = raw.starts_with('$') || item["_meta"]["cognition.ai/category"] == "Skills";
            let name = raw.strip_prefix(['$', '/']).unwrap_or(raw);
            if name.is_empty()
                || name.len() > 180
                || name.starts_with(['$', '/'])
                || name.chars().any(|c| c.is_control() || c.is_whitespace())
                || !seen.insert((skill, name.to_lowercase()))
            {
                continue;
            }
            let choices = if skill {
                &mut result.skills
            } else {
                &mut result.slash
            };
            choices.push(ListedCommand {
                name: name.into(),
                description: label(&item["description"]),
                hint: label(&item["input"]["hint"]),
                builtin: !skill,
            });
        }
        Some(result)
    }
}

fn label(value: &Value) -> String {
    value
        .as_str()
        .unwrap_or_default()
        .chars()
        .take(256)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}
