//! The form subset of ACP elicitation. Session and request routing live in acp::turn.
use crate::readable::visible;
use crate::session::{Ask, Choice, Decision, Question};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::HashSet;

#[cfg(test)]
mod tests;

const FIELDS: usize = 16;
const OPTIONS: usize = 64;
const TEXT: usize = 4096;
const SAFE_INTEGER: i64 = 9_007_199_254_740_991;
const MARKER: &str = "_orbitAcpForm";

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Form {
    prompt: String,
    fields: Vec<Field>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Field {
    id: String,
    title: String,
    description: String,
    required: bool,
    kind: Kind,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Kind {
    Text {
        min: usize,
        max: usize,
    },
    Integer {
        min: Option<i64>,
        max: Option<i64>,
    },
    Number {
        min: Option<f64>,
        max: Option<f64>,
    },
    Boolean,
    Single(Vec<Pick>),
    Multiple {
        picks: Vec<Pick>,
        min: usize,
        max: usize,
    },
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pick {
    label: String,
    description: Option<String>,
    value: String,
}

impl Form {
    pub fn parse(params: &Value) -> Option<Self> {
        only(
            params,
            &[
                "mode",
                "message",
                "requestedSchema",
                "requestId",
                "sessionId",
                "toolCallId",
            ],
        )?;
        let schema = &params["requestedSchema"];
        only(
            schema,
            &["type", "properties", "title", "description", "required"],
        )?;
        if params["mode"] != "form" || schema.get("type").is_some_and(|ty| ty != "object") {
            return None;
        }
        let message = prose(&params["message"], TEXT)?;
        if message.is_empty() {
            return None;
        }
        let mut prompt = message.to_owned();
        for part in [
            prose(&schema["title"], 256)?,
            prose(&schema["description"], TEXT)?,
        ] {
            if !part.is_empty() && part != message {
                prompt.push('\n');
                prompt.push_str(part);
            }
        }
        let properties = schema["properties"].as_object()?;
        if !(1..=FIELDS).contains(&properties.len()) {
            return None;
        }
        let mut required = HashSet::new();
        if !schema["required"].is_null() {
            for id in schema["required"].as_array()? {
                let id = id.as_str()?;
                if !properties.contains_key(id) || !required.insert(id) {
                    return None;
                }
            }
        }
        let mut fields = Vec::new();
        for (id, property) in properties {
            if id.len() > 128 {
                return None;
            }
            fields.push(Field {
                id: id.clone(),
                required: required.contains(id.as_str()),
                title: prose(&property["title"], 256)?.to_owned(),
                description: prose(&property["description"], TEXT)?.to_owned(),
                kind: Kind::parse(property)?,
            });
        }
        Self { prompt, fields }.validated()
    }

    fn validated(self) -> Option<Self> {
        let mut ids = HashSet::new();
        let mut options = 0;
        if !(1..=FIELDS).contains(&self.fields.len())
            || self.prompt.trim().is_empty()
            || !displayable(&self.prompt, TEXT * 2 + 258)
        {
            return None;
        }
        let sensitive_prompt = self.prompt.lines().any(credential_label);
        for field in &self.fields {
            options += field.kind.picks().len();
            if !identifier(&field.id)
                || !ids.insert(&field.id)
                || !displayable(&field.title, 256)
                || !displayable(&field.description, TEXT)
                || (field.kind.typed()
                    && (sensitive_prompt
                        || credential_label(&field.title)
                        || credential_label(&field.description)))
                || !field.kind.valid()
                || options > 128
            {
                return None;
            }
        }
        Some(self)
    }

    pub fn ask(&self) -> Ask {
        let questions = self
            .fields
            .iter()
            .enumerate()
            .map(|(i, field)| Question {
                text: self.text(i, field),
                header: Some(field.name().to_owned()),
                options: field.kind.options(),
                multi_select: matches!(field.kind, Kind::Multiple { .. }),
                allow_custom_answer: matches!(field.kind, Kind::Text { .. }),
            })
            .collect();
        Ask::Question {
            questions,
            input: json!({(MARKER): self}),
        }
    }

    fn text(&self, index: usize, field: &Field) -> String {
        let mut text = String::new();
        if index == 0 {
            text.push_str(&self.prompt);
            text.push('\n');
        }
        text.push_str(&format!("{}. ", index + 1));
        if let Some(owner) = field.custom_for(&self.fields) {
            text.push_str(&format!("Custom answer for {}", owner.name()));
            if !field.title.is_empty() && field.title != owner.title {
                text.push_str(&format!(" ({})", field.title));
            }
        } else {
            text.push_str(field.name());
        }
        if !field.description.is_empty() && field.description != field.name() {
            text.push('\n');
            text.push_str(&field.description);
        }
        text.push_str(if field.required {
            "\nRequired"
        } else {
            "\nOptional"
        });
        if let Some(hint) = field.kind.hint() {
            text.push_str(" · ");
            text.push_str(&hint);
        }
        text
    }

    pub fn from_input(input: &Value) -> Option<Self> {
        let marker = input.get(MARKER)?;
        if input.as_object()?.len() != 1 || marker["fields"].as_array()?.len() > FIELDS {
            return None;
        }
        let form = Self::deserialize(marker).ok()?.validated()?;
        (json!(&form) == *marker).then_some(form)
    }

    pub fn check(&self, choices: &[Vec<String>]) -> Result<(), String> {
        self.content(choices).map(|_| ())
    }

    fn content(&self, choices: &[Vec<String>]) -> Result<Map<String, Value>, String> {
        if choices.len() > self.fields.len() {
            return Err("This form has fewer questions than answers.".into());
        }
        let mut content = Map::new();
        for (index, field) in self.fields.iter().enumerate() {
            let selected = choices.get(index).map_or(&[][..], Vec::as_slice);
            let blank = selected.is_empty()
                || (field.kind.typed() && matches!(selected, [s] if s.is_empty()));
            if blank {
                if field.required {
                    return Err(format!("Answer question {} to continue.", index + 1));
                }
                continue;
            }
            let answer = field
                .kind
                .encode(selected)
                .map_err(|why| format!("Question {} · {why}", index + 1))?;
            content.insert(field.id.clone(), answer);
        }
        Ok(content)
    }

    // The transcript uses joined labels for display. Never split them to answer an agent.
    fn answered(&self, choices: &[Vec<String>]) -> Value {
        let answers: Map<_, _> = self
            .fields
            .iter()
            .enumerate()
            .zip(choices)
            .map(|((i, field), selected)| (self.text(i, field), Value::String(selected.join(", "))))
            .collect();
        json!({ (MARKER): self, "choices": choices, "answers": answers })
    }

    pub fn decision(&self, choices: &[Vec<String>]) -> Option<Decision> {
        self.check(choices).ok()?;
        Some(Decision::Allow {
            input: self.answered(choices),
        })
    }

    pub fn response(&self, decision: &Decision) -> Option<Value> {
        match decision {
            Decision::Deny { .. } => Some(json!({"action": "decline"})),
            Decision::AllowForSession { .. } => None,
            Decision::Allow { input } => {
                let raw = input["choices"].as_array()?;
                if raw.len() > self.fields.len()
                    || raw.iter().any(|a| {
                        a.as_array().is_none_or(|v| {
                            v.len() > OPTIONS
                                || v.iter()
                                    .any(|s| s.as_str().is_none_or(|s| s.len() > TEXT * 4))
                        })
                    })
                {
                    return None;
                }
                let choices = Vec::<Vec<String>>::deserialize(&input["choices"]).ok()?;
                let content = self.content(&choices).ok()?;
                (*input == self.answered(&choices))
                    .then(|| json!({"action": "accept", "content": content}))
            }
        }
    }
}

impl Field {
    fn name(&self) -> &str {
        if self.title.is_empty() {
            &self.id
        } else {
            &self.title
        }
    }

    fn custom_for<'a>(&self, fields: &'a [Field]) -> Option<&'a Field> {
        let id = self.id.strip_suffix("_custom")?;
        let n = id.strip_prefix('q')?;
        if self.required
            || !matches!(self.kind, Kind::Text { .. })
            || n.is_empty()
            || !n.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        fields
            .iter()
            .find(|other| other.id == id && !other.kind.picks().is_empty())
    }
}

impl Kind {
    fn parse(raw: &Value) -> Option<Self> {
        let property = |extra: &[&str]| {
            let mut keys = vec!["type", "title", "description", "default"];
            keys.extend_from_slice(extra);
            only(raw, &keys)
        };
        let kind = match raw["type"].as_str()? {
            "string" => {
                property(&[
                    "minLength",
                    "maxLength",
                    "pattern",
                    "format",
                    "enum",
                    "oneOf",
                ])?;
                if !raw["pattern"].is_null() || !raw["format"].is_null() {
                    return None;
                }
                let min = count(&raw["minLength"], 0)?;
                let max = count(&raw["maxLength"], TEXT)?.min(TEXT);
                let picks = match (&raw["enum"], &raw["oneOf"]) {
                    (Value::Null, Value::Null) => None,
                    (plain, Value::Null) => Some(Pick::list(plain, false)?),
                    (Value::Null, titled) => Some(Pick::list(titled, true)?),
                    _ => return None,
                };
                if let Some(picks) = picks {
                    if picks
                        .iter()
                        .any(|p| !(min..=max).contains(&p.value.chars().count()))
                    {
                        return None;
                    }
                    Self::Single(picks)
                } else {
                    Self::Text { min, max }
                }
            }
            "array" => {
                property(&["items", "minItems", "maxItems"])?;
                let items = &raw["items"];
                let picks = match items.get("type") {
                    Some(ty) if ty == "string" => {
                        only(items, &["type", "enum"])?;
                        Pick::list(&items["enum"], false)?
                    }
                    None => {
                        only(items, &["anyOf"])?;
                        Pick::list(&items["anyOf"], true)?
                    }
                    _ => return None,
                };
                let min = count(&raw["minItems"], 0)?;
                let max = count(&raw["maxItems"], picks.len())?.min(picks.len());
                Self::Multiple { picks, min, max }
            }
            "boolean" => {
                property(&[])?;
                Self::Boolean
            }
            "integer" => {
                property(&["minimum", "maximum"])?;
                Self::Integer {
                    min: Option::<i64>::deserialize(&raw["minimum"]).ok()?,
                    max: Option::<i64>::deserialize(&raw["maximum"]).ok()?,
                }
            }
            "number" => {
                property(&["minimum", "maximum"])?;
                Self::Number {
                    min: Option::<f64>::deserialize(&raw["minimum"]).ok()?,
                    max: Option::<f64>::deserialize(&raw["maximum"]).ok()?,
                }
            }
            _ => return None,
        };
        let default = &raw["default"];
        let valid = default.is_null()
            || match &kind {
                Self::Text { .. } => default.as_str().is_some_and(|s| s.len() <= TEXT * 4),
                Self::Boolean => default.is_boolean(),
                Self::Integer { .. } => default.as_i64().is_some_and(safe_integer),
                Self::Number { .. } => default.is_number(),
                Self::Single(picks) => picks
                    .iter()
                    .any(|p| default.as_str() == Some(p.value.as_str())),
                Self::Multiple { picks, .. } => default.as_array().is_some_and(|a| {
                    a.len() <= picks.len()
                        && a.iter()
                            .all(|v| picks.iter().any(|p| v.as_str() == Some(p.value.as_str())))
                }),
            };
        valid.then_some(kind)
    }

    fn picks(&self) -> &[Pick] {
        match self {
            Self::Single(picks) | Self::Multiple { picks, .. } => picks,
            _ => &[],
        }
    }

    fn valid(&self) -> bool {
        match self {
            Self::Text { min, max } => *max > 0 && min <= max && *max <= TEXT,
            Self::Integer { min, max } => {
                min.is_none_or(safe_integer)
                    && max.is_none_or(safe_integer)
                    && min.zip(*max).is_none_or(|(lo, hi)| lo <= hi)
            }
            Self::Number { min, max } => min.zip(*max).is_none_or(|(lo, hi)| lo <= hi),
            Self::Boolean => true,
            Self::Single(picks) => Pick::valid(picks),
            Self::Multiple { picks, min, max } => {
                *max > 0 && min <= max && *max <= picks.len() && Pick::valid(picks)
            }
        }
    }

    fn options(&self) -> Vec<Choice> {
        if matches!(self, Self::Boolean) {
            return ["Yes", "No"]
                .map(|label| Choice {
                    label: label.to_owned(),
                    description: None,
                })
                .into();
        }
        self.picks()
            .iter()
            .map(|p| Choice {
                label: p.label.clone(),
                description: p.description.clone(),
            })
            .collect()
    }

    fn typed(&self) -> bool {
        matches!(
            self,
            Self::Text { .. } | Self::Number { .. } | Self::Integer { .. }
        )
    }

    fn hint(&self) -> Option<String> {
        Some(match self {
            Self::Text { min: 0, max: TEXT } | Self::Boolean | Self::Single(_) => return None,
            Self::Text { min: 0, max } => format!("Up to {max} characters"),
            Self::Text { min, max } => format!("{min} to {max} characters"),
            Self::Integer { min, max } => range("Whole number", *min, *max),
            Self::Number { min, max } => range("Number", *min, *max),
            Self::Multiple { min, max, .. } if min == max => format!("Choose {max}"),
            Self::Multiple { min: 0, max, .. } => format!("Choose up to {max}"),
            Self::Multiple { min, max, .. } => format!("Choose {min} to {max}"),
        })
    }

    fn encode(&self, answers: &[String]) -> Result<Value, &'static str> {
        if let Self::Multiple { picks, min, max } = self {
            if !(*min..=*max).contains(&answers.len()) {
                return Err("Check how many options you selected.");
            }
            let mut seen = HashSet::new();
            let mut values = Vec::new();
            for label in answers {
                if !seen.insert(label) {
                    return Err("Select each option only once.");
                }
                values.push(Pick::lookup(picks, label)?);
            }
            return Ok(Value::Array(values));
        }
        let [answer] = answers else {
            return Err("Give one answer.");
        };
        match self {
            Self::Text { min, max } => {
                if answer.len() > TEXT * 4 || !(*min..=*max).contains(&answer.chars().count()) {
                    return Err("Check the length of your answer.");
                }
                Ok(Value::String(answer.clone()))
            }
            Self::Integer { min, max } => {
                let n =
                    integer(answer).ok_or("Enter a whole number within the safe integer range.")?;
                if min.is_some_and(|x| n < x) || max.is_some_and(|x| n > x) {
                    return Err("Enter a whole number within the given range.");
                }
                Ok(n.into())
            }
            Self::Number { min, max } => {
                let n = number(answer).ok_or("Enter a finite number.")?;
                if min.is_some_and(|x| n < x) || max.is_some_and(|x| n > x) {
                    return Err("Enter a number within the given range.");
                }
                Ok(n.into())
            }
            Self::Boolean if answer == "Yes" => Ok(Value::Bool(true)),
            Self::Boolean if answer == "No" => Ok(Value::Bool(false)),
            Self::Single(picks) => Pick::lookup(picks, answer),
            _ => Err("Choose a listed option."),
        }
    }
}

impl Pick {
    fn list(raw: &Value, titled: bool) -> Option<Vec<Self>> {
        let entries = raw.as_array()?;
        if !(1..=OPTIONS).contains(&entries.len()) {
            return None;
        }
        let mut picks = Vec::new();
        for entry in entries {
            let (value, title, description) = if titled {
                only(entry, &["const", "title", "description"])?;
                (
                    entry["const"].as_str()?,
                    entry["title"].as_str().filter(|s| s.len() <= 256)?.trim(),
                    prose(&entry["description"], 1024)?,
                )
            } else {
                (entry.as_str()?, "", "")
            };
            if value.len() > 512 {
                return None;
            }
            let label = if !title.is_empty() {
                title.to_owned()
            } else if value.trim() != value || value.is_empty() {
                Value::String(value.to_owned()).to_string()
            } else {
                value.to_owned()
            };
            picks.push(Self {
                label,
                value: value.to_owned(),
                description: (!description.is_empty()).then(|| description.to_owned()),
            });
        }
        Some(picks)
    }

    fn valid(picks: &[Self]) -> bool {
        let mut labels = HashSet::new();
        let mut values = HashSet::new();
        (1..=OPTIONS).contains(&picks.len())
            && picks.iter().all(|pick| {
                !pick.label.trim().is_empty()
                    && !pick.label.contains(['\n', '\t'])
                    && displayable(&pick.label, 512)
                    && displayable(&pick.value, 512)
                    && pick
                        .description
                        .as_deref()
                        .is_none_or(|s| displayable(s, 1024))
                    && labels.insert(&pick.label)
                    && values.insert(&pick.value)
            })
    }

    fn lookup(picks: &[Self], label: &str) -> Result<Value, &'static str> {
        picks
            .iter()
            .find(|p| p.label == label)
            .map(|p| Value::String(p.value.clone()))
            .ok_or("Choose a listed option.")
    }
}

fn range<T: std::fmt::Display>(name: &str, min: Option<T>, max: Option<T>) -> String {
    match (min, max) {
        (Some(a), Some(b)) => format!("{name} from {a} to {b}"),
        (Some(a), None) => format!("{name} at least {a}"),
        (None, Some(b)) => format!("{name} up to {b}"),
        (None, None) => name.to_owned(),
    }
}

fn safe_integer(n: i64) -> bool {
    (-SAFE_INTEGER..=SAFE_INTEGER).contains(&n)
}

fn number(s: &str) -> Option<f64> {
    if s.len() > 128 {
        return None;
    }
    let s = s.trim();
    let n = s.parse::<f64>().ok()?;
    if n == 0.0
        && s.split(['e', 'E'])
            .next()?
            .bytes()
            .any(|b| matches!(b, b'1'..=b'9'))
    {
        return None;
    }
    n.is_finite().then_some(n)
}

fn integer(s: &str) -> Option<i64> {
    let n = number(s)?;
    if n.fract() != 0.0 || !safe_integer(n as i64) {
        return None;
    }
    // A fraction can round to a whole double. Count decimal places before rounding.
    let s = s.trim().trim_start_matches(['-', '+']);
    let (digits, power) = s.split_once(['e', 'E']).unwrap_or((s, "0"));
    let power = power.parse::<i16>().ok()?;
    let point = digits.find('.').unwrap_or(digits.len());
    let digits = digits.replace('.', "");
    let significant = digits.trim_end_matches('0').len();
    (significant == 0 || significant as i32 <= point as i32 + i32::from(power)).then_some(n as i64)
}

fn count(value: &Value, fallback: usize) -> Option<usize> {
    Option::<usize>::deserialize(value)
        .ok()
        .map(|n| n.unwrap_or(fallback))
}

fn prose(value: &Value, limit: usize) -> Option<&str> {
    if value.is_null() {
        return Some("");
    }
    value.as_str().filter(|s| s.len() <= limit).map(str::trim)
}

fn displayable(text: &str, limit: usize) -> bool {
    text.len() <= limit && visible(text) == text
}

fn identifier(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        && id
            .split('.')
            .all(|part| !part.is_empty() && !reserved(part))
}

fn reserved(name: &str) -> bool {
    let name = name.to_ascii_lowercase().replace(['-', '_'], "");
    name.starts_with("mcptoolcallapproval")
        || credential(&name)
        || matches!(
            name.as_str(),
            "proto"
                | "prototype"
                | "constructor"
                | "meta"
                | "jsonrpc"
                | "method"
                | "url"
                | "uri"
                | "elicitationid"
                | "codexapprovalkind"
                | "approval"
                | "requestpermission"
                | "permissions"
                | "issecret"
        )
}

fn credential_label(label: &str) -> bool {
    credential(
        &label
            .to_ascii_lowercase()
            .replace(['-', '_', ' ', ':', '?'], ""),
    )
}

fn credential(name: &str) -> bool {
    matches!(
        name,
        "secret"
            | "password"
            | "passphrase"
            | "token"
            | "credential"
            | "credentials"
            | "apikey"
            | "accesstoken"
            | "privatekey"
    )
}

fn only(raw: &Value, keys: &[&str]) -> Option<()> {
    let obj = raw.as_object()?;
    for (key, value) in obj {
        if key == "_meta" && !value.is_null() {
            value.as_object()?;
            metadata(value, 8, &mut 16_384)?;
        } else if key != "_meta" && !keys.contains(&key.as_str()) {
            return None;
        }
    }
    Some(())
}

fn metadata(value: &Value, depth: u8, budget: &mut usize) -> Option<()> {
    let depth = depth.checked_sub(1)?;
    *budget = budget.checked_sub(1 + value.as_str().map_or(0, str::len))?;
    match value {
        Value::Object(map) => {
            for (key, value) in map {
                *budget = budget.checked_sub(key.len())?;
                if key.len() > 256 || key.split(['/', '.', ':']).any(reserved) {
                    return None;
                }
                metadata(value, depth, budget)?;
            }
        }
        Value::Array(items) => {
            for item in items {
                metadata(item, depth, budget)?;
            }
        }
        _ => {}
    }
    Some(())
}
