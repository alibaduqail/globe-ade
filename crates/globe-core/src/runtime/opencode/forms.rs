use crate::runtime::acp_form::Form;
use serde_json::{Map, Value, json};

/// Reuse the composer's typed questions and its credential and answer validation.
pub(super) fn read(info: &Value) -> Option<Form> {
    let fields = info["fields"].as_array()?;
    if fields.len() > 16 {
        return None;
    }
    let mut properties = Map::new();
    let mut required = Vec::new();
    for field in fields {
        let key = field["key"].as_str()?;
        let kind = field["type"].as_str()?;
        if field["hidden"] == true
            || field["when"].as_array().is_some_and(|v| !v.is_empty())
            || field["custom"] == true
            || kind == "external"
            || properties.contains_key(key)
        {
            return None;
        }
        let mut prop = json!({"type":kind});
        for name in [
            "title",
            "description",
            "minLength",
            "maxLength",
            "pattern",
            "format",
            "minimum",
            "maximum",
            "minItems",
            "maxItems",
        ] {
            if let Some(v) = field.get(name) {
                prop[name] = v.clone();
            }
        }
        if field["required"] == true || field["minItems"].as_u64().is_some_and(|n| n > 0) {
            required.push(key);
        }
        if let Some(options) = field.get("options") {
            let options = options.as_array()?;
            if options.len() > 128 {
                return None;
            }
            let values = options
                .iter()
                .map(|o| {
                    json!({
                        "title":o["label"],"const":o["value"],"description":o["description"]
                    })
                })
                .collect::<Vec<_>>();
            match kind {
                "string" => prop["oneOf"] = Value::Array(values),
                "multiselect" => {
                    prop["type"] = json!("array");
                    prop["items"] = json!({"anyOf":values});
                }
                _ => return None,
            }
        }
        properties.insert(key.to_owned(), prop);
    }
    Form::parse(&json!({"mode":"form","message":info["title"],
        "requestedSchema":{"type":"object","properties":properties,"required":required}}))
}
