use jsonschema::{Draft, PatternOptions, Validator};
use serde_json::Value;

const INVALID: &str = "The output schema is not a usable JSON Schema.";
const LOCAL: &str = "Use local JSON Pointer references in the output schema.";

// T3 permits recursion through a property or an array item. A reference
// through a union alone would ask us to validate the same value forever.
fn references<'a>(
    root: &'a Value,
    node: &'a Value,
    depth: usize,
    path: &mut Vec<(&'a Value, usize)>,
    remaining: &mut usize,
) -> Result<(), &'static str> {
    let Some(schema) = node.as_object() else {
        return Ok(());
    };
    if let Some((_, start)) = path.iter().find(|(p, _)| std::ptr::eq(*p, node)) {
        return if depth > *start {
            Ok(())
        } else {
            Err("Recursive output schema needs a property or array item.")
        };
    }
    if path.len() >= 64 || *remaining == 0 {
        return Err("The output schema is too complex.");
    }
    *remaining -= 1;
    path.push((node, depth));
    let mut visit = |v, d| references(root, v, d, path, remaining);
    for (key, value) in schema {
        match key.as_str() {
            "$ref" => {
                let pointer = value
                    .as_str()
                    .and_then(|r| r.strip_prefix('#'))
                    .ok_or(LOCAL)?;
                if pointer.contains('%') {
                    return Err(LOCAL);
                }
                visit(root.pointer(pointer).ok_or(LOCAL)?, depth)?;
            }
            "$dynamicRef" | "$recursiveRef" => return Err(LOCAL),
            "properties" | "patternProperties" | "dependentSchemas" => {
                let next = depth + usize::from(key != "dependentSchemas");
                for sub in value.as_object().ok_or(INVALID)?.values() {
                    visit(sub, next)?;
                }
            }
            "allOf" | "anyOf" | "oneOf" | "prefixItems" => {
                let next = depth + usize::from(key == "prefixItems");
                for sub in value.as_array().ok_or(INVALID)? {
                    visit(sub, next)?;
                }
            }
            "if" | "then" | "else" | "not" => visit(value, depth)?,
            "items"
            | "additionalProperties"
            | "contains"
            | "propertyNames"
            | "unevaluatedProperties"
            | "unevaluatedItems" => visit(value, depth + 1)?,
            _ => {}
        }
    }
    path.pop();
    Ok(())
}

fn compile(schema: &Value) -> Result<Validator, String> {
    if !schema.is_object() {
        return Err(INVALID.into());
    }
    if schema.to_string().encode_utf16().count() > 32_000 {
        return Err("The output schema exceeds 32,000 characters.".into());
    }
    references(schema, schema, 0, &mut vec![], &mut 4096)?;
    // The crate's HTTP and file resolvers are disabled in Cargo.toml.
    jsonschema::options()
        .with_draft(Draft::Draft202012)
        .with_pattern_options(
            PatternOptions::regex()
                .size_limit(1 << 20)
                .dfa_size_limit(1 << 20),
        )
        .build(schema)
        .map_err(|_| INVALID.into())
}

impl crate::history::LaunchOutput {
    pub fn for_outside_grant(schema: Value, grant: uuid::Uuid) -> Result<Self, String> {
        check_schema(&schema)?;
        Ok(Self {
            schema,
            submitted: None,
            outside_grant: Some(grant),
        })
    }
}

pub(super) fn check_schema(schema: &Value) -> Result<(), String> {
    compile(schema).map(drop)
}

pub(super) fn check_output(schema: &Value, json: &str) -> Result<Value, String> {
    if json.encode_utf16().count() > 200_000 {
        return Err("The output exceeds 200,000 characters.".into());
    }
    let value = serde_json::from_str(json).map_err(|_| "Provide valid JSON text.")?;
    compile(schema)?.validate(&value).map_err(|err| {
        format!(
            "The result does not match the schema at {}. {}",
            err.instance_path(),
            err.masked()
        )
        .chars()
        .take(2000)
        .collect::<String>()
    })?;
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validates_results_without_changing_them_or_echoing_their_contents() {
        let mut schema = json!({"type":"object","properties":{"answer":{"type":"integer"}},"required":["answer"]});
        let result = json!({"answer":42,"explanation":"included"});
        assert_eq!(
            check_output(&schema, &result.to_string()).expect("open schema"),
            result
        );
        schema["additionalProperties"] = json!(false);
        assert!(check_output(&schema, &result.to_string()).is_err());
        let err = check_output(&schema, r#"{"answer":"do-not-print"}"#).expect_err("wrong type");
        assert!(err.contains("/answer") && !err.contains("do-not-print"));
        assert!(check_output(&schema, "not json").is_err());
    }

    #[test]
    fn enforces_t3_utf16_limits_and_rejects_unusable_schemas() {
        assert!(check_schema(&json!([])).is_err());
        assert!(check_schema(&json!({"type":"unknown"})).is_err());
        let mut schema = json!({"description":""});
        let room = 32_000 - schema.to_string().len();
        schema["description"] = json!("x".repeat(room));
        assert!(check_schema(&schema).is_ok());
        schema["description"] = json!("🦀".repeat(room / 2 + 1));
        assert!(check_schema(&schema).is_err());
        assert!(check_output(&json!({}), &json!("🦀".repeat(99_999)).to_string()).is_ok());
        assert!(check_output(&json!({}), &json!("🦀".repeat(100_000)).to_string()).is_err());
    }

    #[test]
    fn references_are_offline_and_recursion_must_consume_input() {
        for path in [
            "https://example.invalid/schema",
            "file:///missing",
            "#",
            "#/$defs/absent",
        ] {
            assert!(check_schema(&json!({"$ref":path})).is_err(), "{path}");
        }
        let cycle = json!({"$defs":{"a":{"$ref":"#/$defs/b"},"b":{"anyOf":[{"$ref":"#/$defs/a"}]}},"$ref":"#/$defs/a"});
        assert!(check_schema(&cycle).is_err());
        let tree = json!({"type":"object","properties":{"child":{"$ref":"#"}}});
        assert!(check_output(&tree, r#"{"child":{}}"#).is_ok());
        assert!(check_output(&tree, r#"{"child":false}"#).is_err());
    }
}
