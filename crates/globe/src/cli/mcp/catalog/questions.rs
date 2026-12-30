use serde_json::{Value, json};

pub(super) fn tool() -> Value {
    let id = json!({"type":"string","minLength":1});
    json!({
        "name":"t3_pending_request",
        "description":"List pending question IDs in this thread or one of its local tasks or launches. Read a requestId to see its questions. To relay a known answer, respond with answers keyed by each question’s id. Use the offered value, an array of values for multi-select, or text where allowCustomAnswer is true. Ask the user when the answer is unknown. Never send secrets or grant permission here.",
        "inputSchema":{
            "type":"object","additionalProperties":false,"required":["action"],
            "properties":{
                "action":{"type":"string","enum":["list","read","respond"]},
                "environmentId":{"type":"string","enum":["local"]},
                "threadId":id,
                "requestId":id,
                "answers":{"type":"object","minProperties":1,"additionalProperties":{
                    "anyOf":[id,{"type":"array","minItems":1,"uniqueItems":true,"items":id}]
                }}
            }
        },
        "annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":true}
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::mcp::{catalog, invocation};

    #[test]
    fn pending_questions_are_listed_and_parse_as_typed_actions() {
        assert_eq!(
            catalog::tools()
                .iter()
                .filter(|t| t["name"] == "t3_pending_request")
                .count(),
            1
        );
        let invoke = |args| invocation("t3_pending_request", args);
        assert!(invoke(json!({"action":"list"})).is_some());
        assert!(invoke(json!({"action":"read","requestId":"a","threadId":"b"})).is_some());
        assert!(
            invoke(json!({"action":"respond","requestId":"a","answers":{"0":"A","1":["B","C"]}}))
                .is_some()
        );
        assert!(invoke(json!({"action":"respond","requestId":"a","decision":"accept"})).is_none());
        assert!(invoke(json!({"action":"respond","requestId":"a","answers":{"0":true}})).is_none());
    }
}
