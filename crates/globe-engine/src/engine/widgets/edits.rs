use super::{Widget, content};
use crate::engine::cli::widgets::Id;
use serde::Deserialize;
use serde_json::Value;

const INVALID: &str = "Widget edits are invalid.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Edits {
    pub id: String,
    items: Vec<Toggle>,
    counters: Vec<Count>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Toggle {
    element: i64,
    item: i64,
    text: String,
    done: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Count {
    element: i64,
    label: String,
    value: i64,
}

impl Edits {
    pub(super) fn parse(input: Value) -> Result<Self, &'static str> {
        for name in ["items", "counters"] {
            let edits = input[name].as_array().ok_or(INVALID)?;
            if edits.len() > 256 || !edits.iter().all(Value::is_object) {
                return Err(INVALID);
            }
        }
        let edits: Self = serde_json::from_value(input).map_err(|_| INVALID)?;
        Id::try_from(edits.id.clone())?;
        if edits
            .items
            .iter()
            .any(|edit| edit.text.encode_utf16().count() > 200)
            || edits.counters.iter().any(|edit| {
                edit.label.encode_utf16().count() > 200
                    || edit.value.unsigned_abs() > 9_007_199_254_740_991
            })
        {
            return Err(INVALID);
        }
        Ok(edits)
    }

    pub(super) fn apply(&self, widget: &mut Widget) -> Result<usize, &'static str> {
        let mut applied = 0;
        for (index, element) in widget.elements.iter_mut().enumerate() {
            // Editing a filtered list could move a tap onto a different element.
            if !content::element(element) {
                return Err(INVALID);
            }
            match element["type"].as_str() {
                Some("counter") => {
                    if let Some(edit) = self
                        .counters
                        .iter()
                        .rfind(|tap| tap.element == index as i64 && element["label"] == tap.label)
                    {
                        element["value"] = Value::from(edit.value);
                        applied += 1;
                    }
                }
                Some("list") if element["toggleable"] == true => {
                    let items = element["items"].as_array_mut().ok_or(INVALID)?;
                    for (item_index, item) in items.iter_mut().enumerate() {
                        if let Some(edit) = self.items.iter().rfind(|tap| {
                            tap.element == index as i64
                                && tap.item == item_index as i64
                                && item["text"] == tap.text
                        }) {
                            item["done"] = Value::from(edit.done);
                            applied += 1;
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(applied)
    }
}
