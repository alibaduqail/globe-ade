use serde_json::{Value, json};

pub(super) fn tool() -> Value {
    json!({
        "name":"t3_project_create",
        "description":"Register an existing local folder after the user reviews it in Globe. Requires full access outside plan mode. Already registered folders are rejected. Clone first with t3_project_clone if needed. Registration runs no scripts.",
        "inputSchema":{
            "type":"object","additionalProperties":false,"required":["title","workspaceRoot"],
            "properties":{
                "environmentId":{"type":"string","enum":["local"]},
                "title":{"type":"string","minLength":1,"maxLength":120},
                "workspaceRoot":{"type":"string","pattern":"^/","description":"Absolute path of the existing folder."},
                "createWorkspaceRootIfMissing":{"type":"boolean","enum":[false]},
                "defaultModelSelection":{"type":"null"}
            }
        },
        "annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":false}
    })
}

#[cfg(test)]
mod tests {
    use crate::cli::mcp::{catalog, invocation};
    use serde_json::json;

    #[test]
    fn project_registration_accepts_only_a_local_folder_and_no_approval_or_scripts() {
        let name = "t3_project_create";
        let catalog = catalog::tools();
        let tool = catalog.iter().find(|tool| tool["name"] == name).unwrap();
        assert_eq!(tool["annotations"]["readOnlyHint"], false);
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        let args = json!({"title":"Demo","workspaceRoot":"/local/demo"});
        assert!(invocation(name, args.clone()).is_some());
        assert!(
            invocation(
                name,
                json!({
                    "environmentId":"local","title":"Demo","workspaceRoot":"/local/demo",
                    "createWorkspaceRootIfMissing":false,"defaultModelSelection":null
                })
            )
            .is_some()
        );
        assert!(invocation(name, json!({"title":"Demo"})).is_none());
        assert!(invocation(name, json!({"workspaceRoot":"/local/demo"})).is_none());
        for (field, value) in [
            ("environmentId", json!("remote")),
            ("environmentId", json!(null)),
            ("environmentId", json!({"local":null})),
            ("createWorkspaceRootIfMissing", json!(true)),
            ("defaultModelSelection", json!({"model":"other"})),
            ("scripts", json!([{"command":"echo test"}])),
            ("trackedFolders", json!(["/other"])),
            ("repositoryUrl", json!("https://example.test/demo")),
            ("approved", json!(true)),
            ("threadId", json!("other")),
        ] {
            let mut invalid = args.clone();
            invalid[field] = value;
            assert!(invocation(name, invalid).is_none(), "{field}");
        }
    }
}
