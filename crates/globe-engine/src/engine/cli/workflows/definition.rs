use super::{
    Returns, Summary, pools,
    source::{self, Access, Control, Program, Text},
};
use crate::{accounts::Provider, models::Model};
use serde::{Deserialize, Serialize, Serializer, ser::SerializeMap};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};

pub const SOURCE_LIMIT: usize = 64 << 10;
pub(super) const TEXT_LIMIT: usize = 64 << 10;
pub(super) const MAX_STEPS: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(try_from = "Document")]
pub struct Definition {
    pub name: String,
    pub version: u32,
    pub title: Option<String>,
    pub tags: Vec<String>,
    pub steps: Vec<Step>,
    pub(super) program: Option<Arc<Program>>,
}

// Keep the source of a T3 definition as the only executable representation on
// disk. Opening it compiles it again and never trusts a second, editable plan.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    name: String,
    version: u32,
    title: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    steps: Option<Vec<Step>>,
    source: Option<String>,
    #[serde(default)]
    modules: BTreeMap<String, String>,
}

impl TryFrom<Document> for Definition {
    type Error = String;

    fn try_from(doc: Document) -> Result<Self, String> {
        if let Some(source) = doc.source {
            let def = source::compile(&source, doc.modules)?;
            if doc.name != def.name
                || doc.version != def.version
                || doc.title.is_some()
                || !doc.tags.is_empty()
                || doc.steps.is_some()
            {
                return Err("The saved name, version or steps disagree with the T3 source.".into());
            }
            return Ok(def);
        }
        if !doc.modules.is_empty() {
            return Err("Only T3 source can import workflow modules.".into());
        }
        Ok(Self {
            name: doc.name,
            version: doc.version,
            title: doc.title,
            tags: doc.tags,
            steps: doc.steps.ok_or("Missing workflow steps.")?,
            program: None,
        })
    }
}

impl Serialize for Definition {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut doc = serializer.serialize_map(None)?;
        doc.serialize_entry("name", &self.name)?;
        doc.serialize_entry("version", &self.version)?;
        if let Some(program) = &self.program {
            doc.serialize_entry("source", &program.text)?;
            if !program.modules.is_empty() {
                doc.serialize_entry("modules", &program.modules)?;
            }
        } else {
            if let Some(title) = &self.title {
                doc.serialize_entry("title", title)?;
            }
            if !self.tags.is_empty() {
                doc.serialize_entry("tags", &self.tags)?;
            }
            doc.serialize_entry("steps", &self.steps)?;
        }
        doc.end()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Step {
    #[serde(rename = "step")]
    Value {
        name: String,
        value: Text,
        // Return a failure as data, as step.try does.
        #[serde(skip)]
        catch: bool,
    },
    #[serde(skip)]
    Control {
        name: String,
        action: Arc<Control>,
    },
    // Wait for a place in a pool. Its Control step gives the place back.
    #[serde(skip)]
    Enter {
        name: String,
        pool: String,
        limit: u32,
    },
    Invoke {
        name: String,
        workflow: String,
        version: u32,
        #[serde(skip_serializing_if = "Option::is_none")]
        from: Option<String>,
        #[serde(skip)]
        item: Option<Arc<serde_json::Value>>,
    },
    Agent {
        name: String,
        brief: Text,
        #[serde(skip)]
        title: Option<Text>,
        provider: Driver,
        #[serde(skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        worktree: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        plan: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        timeout_seconds: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        returns: Option<Returns>,
        // The reply is JSON that only the T3 source describes.
        #[serde(skip)]
        json: bool,
        #[serde(skip)]
        catch: bool,
        // The earlier agent step of this run whose thread this one continues.
        #[serde(skip)]
        thread: Option<String>,
    },
    Ask {
        name: String,
        title: Text,
        choices: Vec<Choice>,
        #[serde(skip_serializing_if = "Option::is_none")]
        question_kind: Option<String>,
        #[serde(skip)]
        kind_label: Option<String>,
        #[serde(skip)]
        data: Option<Arc<source::Expr>>,
        #[serde(skip)]
        links: Option<Arc<source::Expr>>,
        #[serde(skip)]
        timeout_seconds: Option<u32>,
    },
    Stop {
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        unless: Option<Condition>,
        #[serde(skip_serializing_if = "Option::is_none")]
        when: Option<Condition>,
        reason: String,
    },
    Sleep {
        name: String,
        seconds: u32,
    },
    Wait {
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        channel: Option<Text>,
        #[serde(skip)]
        timeout_seconds: Option<u32>,
    },
    Store {
        name: String,
        key: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        from: Option<String>,
        #[serde(skip)]
        access: Option<Access>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Driver {
    Claude,
    Codex,
    #[serde(skip)]
    Project,
}

impl Driver {
    pub(super) fn model(self, id: Option<String>) -> Option<Model> {
        Some(Model {
            provider: match self {
                Self::Claude => Provider::Claude,
                Self::Codex => Provider::Codex,
                Self::Project => return None,
            },
            id,
            backend: None,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Condition {
    pub step: String,
    pub equals: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum Choice {
    Text(String),
    Rich {
        value: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        require_reason: bool,
    },
}

impl Choice {
    pub fn value(&self) -> &str {
        match self {
            Self::Text(value) | Self::Rich { value, .. } => value,
        }
    }

    pub fn requires_reason(&self) -> bool {
        matches!(
            self,
            Self::Rich {
                require_reason: true,
                ..
            }
        )
    }
}

impl Step {
    pub(super) fn wait_deadline(&self, start: jiff::Timestamp) -> Option<i64> {
        match self {
            Self::Ask {
                timeout_seconds, ..
            }
            | Self::Wait {
                timeout_seconds, ..
            } => timeout_seconds.map(|s| start.as_millisecond() + i64::from(s) * 1000),
            _ => None,
        }
    }

    fn produces_value(&self) -> bool {
        matches!(
            self,
            Self::Value { .. }
                | Self::Invoke { .. }
                | Self::Agent { .. }
                | Self::Ask { .. }
                | Self::Wait { .. }
                | Self::Store { .. }
        )
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Value { name, .. }
            | Self::Control { name, .. }
            | Self::Enter { name, .. }
            | Self::Invoke { name, .. }
            | Self::Agent { name, .. }
            | Self::Ask { name, .. }
            | Self::Wait { name, .. }
            | Self::Store { name, .. }
            | Self::Stop { name, .. }
            | Self::Sleep { name, .. } => name,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Self::Control { .. } => "body",
            Self::Enter { .. } => pools::KIND,
            Self::Value { .. } | Self::Stop { .. } => "step",
            Self::Invoke { .. } => "invoke",
            Self::Agent { .. } => "agent",
            Self::Ask { .. } => "ask",
            Self::Sleep { .. } => "sleep",
            Self::Wait { .. } => "wait",
            Self::Store { .. } => "store",
        }
    }
}

pub(super) fn label(value: &str, limit: usize) -> bool {
    !value.trim().is_empty() && value.len() <= limit && !value.chars().any(char::is_control)
}

pub(super) fn web_address(value: &str) -> bool {
    label(value, 2048)
        && url::Url::parse(value).is_ok_and(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.has_host()
                && url.username().is_empty()
                && url.password().is_none()
        })
}

pub(super) fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

// Substitute each reference once. An input or model reply that looks like
// another reference is ordinary text.
pub(super) fn render(
    text: &str,
    mut lookup: impl FnMut(&[&str]) -> Result<String, String>,
) -> Result<String, String> {
    let mut rest = text;
    let mut result = String::new();
    while let Some((before, tail)) = rest.split_once("{{") {
        let (reference, after) = tail.split_once("}}").ok_or("Close the template with }}.")?;
        let path = reference.trim().split('.').collect::<Vec<_>>();
        if path.len() > 16 || !path.iter().all(|word| identifier(word)) {
            return Err("Use {{input.key}} or {{steps.name}} in templates.".into());
        }
        result.push_str(before);
        result.push_str(&lookup(&path)?);
        if result.len() > TEXT_LIMIT {
            return Err("The expanded text exceeds 64 KiB.".into());
        }
        rest = after;
    }
    result.push_str(rest);
    if result.len() > TEXT_LIMIT || result.contains('\0') {
        return Err("Use up to 64 KiB of text without NUL characters.".into());
    }
    Ok(result)
}

impl Definition {
    pub fn parse(source: &str) -> Result<Self, String> {
        if source.len() > SOURCE_LIMIT {
            return Err("The workflow definition exceeds 64 KiB.".into());
        }
        let definition: Self = if source.trim_start().starts_with('{') {
            serde_json::from_str(source).map_err(|e| format!("Invalid workflow JSON. {e}"))?
        } else {
            source::compile(source, BTreeMap::new())?
        };
        definition.validate()?;
        Ok(definition)
    }

    pub fn source(&self) -> Result<String, String> {
        self.source_for_version(self.version)
    }

    pub fn source_for_version(&self, version: u32) -> Result<String, String> {
        let mut def = self.clone();
        def.version = version;
        if let Some(program) = &mut def.program {
            if version != self.version {
                let program = Arc::make_mut(program);
                program
                    .text
                    .replace_range(program.version.clone(), &version.to_string());
            }
            if program.modules.is_empty() {
                return Ok(program.text.clone());
            }
        }
        serde_json::to_string_pretty(&def).map_err(|e| e.to_string())
    }

    pub fn step_count(&self) -> usize {
        self.steps
            .iter()
            .filter(|step| !matches!(step, Step::Control { .. }))
            .count()
    }

    pub(super) fn summary(&self, agents: usize) -> Summary {
        Summary {
            name: self.name.clone(),
            version: self.version,
            steps: self.step_count(),
            agents,
            tags: self.tags.clone(),
        }
    }

    pub(super) fn validate(&self) -> Result<(), String> {
        if !identifier(&self.name) || self.version == 0 {
            return Err(
                "Choose a name with 1 to 64 letters, digits, - or _ and a positive version.".into(),
            );
        }
        if self.steps.is_empty() || self.steps.len() > MAX_STEPS {
            return Err(format!("Use 1 to {MAX_STEPS} steps."));
        }
        if self.calls().count() > super::children::MAX_CALLS {
            return Err("A workflow can invoke up to four children.".into());
        }
        if self.tags.len() > 16 || self.tags.iter().any(|tag| !label(tag, 64)) {
            return Err("Use up to 16 short, single-line tags.".into());
        }
        let mut names = HashMap::new();
        let check = |text: &str, names: &HashMap<&str, &Step>| -> Result<(), String> {
            if text.trim().is_empty() {
                return Err("Provide nonempty workflow text.".into());
            }
            render(text, |path| match path {
                ["input", ..] => Ok(String::new()),
                ["steps", name] if names.get(name).is_some_and(|step| step.produces_value()) => {
                    Ok(String::new())
                }
                ["steps", name, "choice" | "reason"]
                    if matches!(names.get(name), Some(Step::Ask { .. })) =>
                {
                    Ok(String::new())
                }
                ["steps", name, key] if matches!(names.get(name), Some(Step::Agent {returns: Some(shape), ..}) if shape.contains(key)) => {
                    Ok(String::new())
                }
                ["steps", name, "outcome" | "reason"] | ["steps", name, "value", ..]
                    if matches!(names.get(name), Some(Step::Invoke { .. })) =>
                {
                    Ok(String::new())
                }
                ["steps", name, _, ..]
                    if matches!(
                        names.get(name),
                        Some(Step::Wait { .. } | Step::Store { .. })
                    ) =>
                {
                    Ok(String::new())
                }
                _ => Err(format!(
                    "Unknown reference {}. Use input or an earlier step's output.",
                    path.join(".")
                )),
            })?;
            Ok(())
        };
        if let Some(title) = &self.title {
            check(title, &names)?;
        }
        for step in &self.steps {
            let named = match step {
                Step::Enter { name, pool, limit } => {
                    pools::valid_step(name) && pools::valid_pool(pool) && *limit > 0
                }
                _ => identifier(step.name()),
            };
            if !named || names.contains_key(step.name()) {
                return Err(
                    "Give each step a unique name with 1 to 64 letters, digits, - or _.".into(),
                );
            }
            match step {
                Step::Control { .. } | Step::Enter { .. } => {}
                Step::Value { value, .. } => {
                    if let Text::Native(value) = value {
                        check(value, &names)?;
                    }
                }
                Step::Invoke {
                    workflow,
                    version,
                    from,
                    ..
                } => {
                    if !identifier(workflow) || workflow == &self.name || *version == 0 {
                        return Err(
                            "Invoke a different workflow by its name and positive version.".into(),
                        );
                    }
                    if from
                        .as_deref()
                        .is_some_and(|name| !names.get(name).is_some_and(|s| s.produces_value()))
                    {
                        return Err("A child input must name an earlier output in from.".into());
                    }
                }
                Step::Store { key, from, .. } => {
                    if !label(key, 256) || key.contains("{{") {
                        return Err(
                            "Choose a fixed store key of up to 256 bytes without templates.".into(),
                        );
                    }
                    if from
                        .as_deref()
                        .is_some_and(|name| !names.get(name).is_some_and(|s| s.produces_value()))
                    {
                        return Err("A store write must name an earlier output in from.".into());
                    }
                }
                Step::Agent {
                    brief,
                    provider,
                    model,
                    timeout_seconds,
                    ..
                } => {
                    if let Text::Native(brief) = brief {
                        check(brief, &names)?;
                    }
                    if let Some(model) = provider.model(model.clone()) {
                        model.validate()?;
                    }
                    if timeout_seconds.is_some_and(|s| !(1..=604_800).contains(&s)) {
                        return Err(
                            "Use an agent timeout between one second and seven days.".into()
                        );
                    }
                }
                Step::Ask {
                    title,
                    choices,
                    question_kind,
                    ..
                } => {
                    if let Text::Native(title) = title {
                        check(title, &names)?;
                    }
                    let mut values = HashSet::new();
                    if !(1..=12).contains(&choices.len())
                        || choices.iter().any(|choice| !label(choice.value(), 100)
                            || !values.insert(choice.value())
                            || matches!(choice, Choice::Rich { description: Some(text), .. } if !label(text, 500)))
                    {
                        return Err("Provide up to 12 distinct, nonempty choices with short descriptions.".into());
                    }
                    if question_kind
                        .as_deref()
                        .is_some_and(|kind| !identifier(kind))
                    {
                        return Err("Use a short question kind without spaces.".into());
                    }
                }
                Step::Stop {
                    unless,
                    when,
                    reason,
                    ..
                } => {
                    check(reason, &names)?;
                    if unless.is_some() && when.is_some() {
                        return Err("Use either when or unless on a stop step.".into());
                    }
                    if let Some(condition) = unless.as_ref().or(when.as_ref())
                        && !names
                            .get(condition.step.as_str())
                            .is_some_and(|step| step.produces_value())
                    {
                        return Err("A stop condition must name an earlier output.".into());
                    }
                }
                Step::Sleep { seconds, .. } => {
                    if !(1..=2_592_000).contains(seconds) {
                        return Err("Sleep for between one second and 30 days.".into());
                    }
                }
                Step::Wait { channel, .. } => {
                    if let Some(Text::Native(text)) = channel {
                        check(text, &names)?;
                    }
                }
            }
            names.insert(step.name(), step);
        }
        Ok(())
    }
}
