use crate::engine::cli::widgets::{Id, element_schema, shareable};
use globe_core::portable::shareable_text;
use serde::Deserialize;
use serde_json::Value;
use std::sync::LazyLock;

const INVALID: &str = "Widget content is invalid.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Input {
    pub id: Option<String>,
    pub title: String,
    pub elements: Vec<Value>,
}

pub(super) fn parse(input: Value) -> Result<Input, &'static str> {
    if !input.is_object() || input.get("id").is_some_and(Value::is_null) {
        return Err(INVALID);
    }
    let mut input: Input = serde_json::from_value(input).map_err(|_| INVALID)?;
    if let Some(id) = &input.id {
        Id::try_from(id.clone())?;
    }
    if !trim(&mut input.title, 60)
        || !shareable_text(&input.title)
        || !(1..=12).contains(&input.elements.len())
        || !input.elements.iter_mut().all(element)
    {
        return Err(INVALID);
    }
    Ok(input)
}

fn trim(value: &mut String, max: usize) -> bool {
    // The phone contract measures JavaScript string lengths in UTF-16 code units.
    let text = value.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if text.is_empty() || text.encode_utf16().count() > max {
        return false;
    }
    if text.len() != value.len() {
        *value = text.to_owned();
    }
    true
}

fn normalize(value: &mut Value) -> bool {
    let button = value["type"] == "button";
    let Some(fields) = value.as_object_mut() else {
        return false;
    };
    fields
        .iter_mut()
        .all(|(key, value)| match (key.as_str(), value) {
            ("label", Value::String(text)) if button => trim(text, 40),
            ("text" | "label" | "valueText" | "detail", Value::String(text)) => trim(text, 200),
            ("url", Value::String(url)) => {
                url.encode_utf16().count() <= 2000
                    && !url.chars().any(|c| c.is_whitespace() || c == '\u{feff}')
            }
            ("items", Value::Array(items)) => items.iter_mut().all(normalize),
            ("action", action) => normalize(action),
            _ => true,
        })
}

pub(super) fn element(value: &mut Value) -> bool {
    static SCHEMA: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
        jsonschema::options()
            .should_validate_formats(true)
            .build(&element_schema())
            .expect("Home Screen element schema")
    });
    SCHEMA.is_valid(value) && normalize(value) && shareable(value)
}

pub(super) fn task_ids(elements: &[Value]) -> impl Iterator<Item = &str> {
    elements
        .iter()
        .flat_map(|element| {
            if element["type"] == "row" {
                element["items"].as_array().map_or(&[][..], Vec::as_slice)
            } else {
                std::slice::from_ref(element)
            }
        })
        .filter_map(|button| button["action"]["scheduledTaskId"].as_str())
}

impl Input {
    pub(super) fn tasks(&self) -> impl Iterator<Item = &str> {
        task_ids(&self.elements)
    }
}
