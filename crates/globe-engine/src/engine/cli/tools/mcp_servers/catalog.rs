use serde_json::{Value, json};

pub fn tools() -> Vec<Value> {
    let environment = json!({"type":"string","enum":["local"]});
    let project = json!({"type":"string","minLength":1,"description":"This chat’s local project ID from t3_project_list. Omit for all projects."});
    let references = |pattern: &str| {
        json!({
            "type":"object","maxProperties":64,
            "additionalProperties":{"anyOf":[
                {"type":"string","pattern":pattern},
                {"type":"object","required":["stored"],"additionalProperties":false,"properties":{"stored":{"enum":[true]}}}
            ]}
        })
    };
    let server = json!({"anyOf":[
        {"type":"null"},
        {"type":"object","additionalProperties":false,"required":["enabled"],"properties":{"enabled":{"type":"boolean"}}},
        {"type":"object","additionalProperties":false,"required":["command"],"properties":{
            "command":{"type":"string","minLength":1,"maxLength":4096},
            "args":{"type":"array","maxItems":64,"items":{"type":"string","maxLength":4096}},
            "env":references(r"^\$\{(env:)?[A-Za-z_][A-Za-z0-9_]{0,127}\}$"),
            "enabled":{"type":"boolean"}
        }},
        {"type":"object","additionalProperties":false,"required":["url"],"properties":{
            "url":{"type":"string","minLength":1},
            "headers":references(r"^(Bearer |Basic )?\$\{(env:)?[A-Za-z_][A-Za-z0-9_]{0,127}\}$"),
            "enabled":{"type":"boolean"}
        }}
    ]});
    vec![
        json!({
            "name":"t3_mcp_servers_read",
            "description":"List Globe’s shared MCP servers or, with projectId, just this project’s overrides. Returns enabled status and reference keys as {stored:true}. Commands, arguments, URLs, reference values and sign-in credentials stay private.",
            "inputSchema":{"type":"object","additionalProperties":false,"properties":{
                "environmentId":environment,"projectId":project
            }},
            "annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}
        }),
        json!({
            "name":"t3_mcp_server_update",
            "description":"Propose adding, replacing or removing (server: null) an Globe MCP server for local user review. Full access outside plan mode required. With projectId, {enabled} alone switches a shared server for this project. Otherwise give command with args and env, or url with headers. Only environment references such as ${NAME} or Bearer ${NAME} or {stored:true} for the same destination and key. Never include secrets in arguments or URLs. Manage OAuth in Tools and skills. Saving runs nothing. Changes apply to future sessions.",
            "inputSchema":{"type":"object","additionalProperties":false,"required":["name","server"],"properties":{
                "environmentId":environment,"projectId":project,
                "name":{"type":"string","pattern":"^[a-z][a-z0-9_-]{0,47}$"},"server":server
            }},
            "annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":true,"openWorldHint":false}
        }),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_server_schemas_offer_project_switches_and_references_but_never_approval() {
        let list = tools();
        let schema = |name: &str| {
            jsonschema::validator_for(
                &list.iter().find(|tool| tool["name"] == name).unwrap()["inputSchema"],
            )
            .unwrap()
        };
        let read = schema("t3_mcp_servers_read");
        assert!(read.is_valid(&json!({"environmentId":"local","projectId":"here"})));
        assert!(!read.is_valid(&json!({"environmentId":"remote"})));
        let update = schema("t3_mcp_server_update");
        for server in [
            Value::Null,
            json!({"enabled":false}),
            json!({"command":"docs","args":["serve"],"env":{"KEY":{"stored":true}}}),
            json!({"url":"https://example.test","headers":{"Authorization":"Bearer ${KEY}"}}),
        ] {
            assert!(update.is_valid(&json!({"projectId":"here","name":"docs","server":server})));
        }
        for args in [
            json!({"name":"docs","server":null,"approved":true}),
            json!({"name":"docs","server":{"url":"https://example.test","headers":{"Authorization":"Bearer raw"}}}),
            json!({"name":"docs","server":{"command":"docs","url":"https://example.test"}}),
            json!({"name":"docs"}),
        ] {
            assert!(!update.is_valid(&args));
        }
    }
}
