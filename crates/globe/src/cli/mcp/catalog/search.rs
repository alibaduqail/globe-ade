use serde_json::{Value, json};

pub(super) fn tool() -> Value {
    json!({
        "name":"t3_thread_search",
        "description":"Search saved messages and titles in this conversation, its delegated tasks and threads it launched. Use the returned links when citing a match. Pass nextOffset as offset for more matches.",
        "inputSchema":{
            "type":"object","additionalProperties":false,"required":["query"],
            "properties":{
                "query":{"type":"string","minLength":2,"maxLength":200},
                "limit":{"type":"integer","minimum":1,"maximum":50},
                "offset":{"type":"integer","minimum":0},
                "environmentId":{"type":"string","enum":["local"]},
                "projectId":{"type":"string","minLength":1,"description":"Current conversation’s project only."}
            }
        },
        "annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}
    })
}
