use serde_json::{Value, json};

pub(super) fn tool() -> Value {
    json!({
        "name":"t3_project_clone",
        "description":"Clone a public repository after desktop review. Requires full access outside plan mode. Supply either remoteUrl or provider and repository. Globe uses anonymous HTTPS only. Register the returned cwd separately with t3_project_create. Reuse clientRequestId to retry the same clone.",
        "inputSchema":{
            "type":"object","additionalProperties":false,"required":["destinationPath"],
            "properties":{
                "environmentId":{"type":"string","enum":["local"]},
                "remoteUrl":{"type":"string","minLength":1,"maxLength":1024,"pattern":"^https://","description":"Direct HTTPS Git URL without credentials, query parameters or redirects."},
                "provider":{"type":"string","enum":["github","gitlab"]},
                "repository":{"type":"string","minLength":1,"maxLength":1024,"description":"Owner and repository, for example team/app."},
                "protocol":{"type":"string","enum":["auto","https"]},
                "destinationPath":{"type":"string","minLength":1,"maxLength":1024,"description":"Absolute path to a new or empty local directory."},
                "clientRequestId":{"type":"string","minLength":1,"maxLength":256}
            }
        },
        "annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":true,"openWorldHint":true}
    })
}

#[cfg(test)]
mod tests {
    use super::super::super::invocation;
    use super::*;

    #[test]
    fn clone_invocations_are_local_writes_and_carry_no_approval_or_git_options() {
        let entry = tool();
        let name = "t3_project_clone";
        assert_eq!(entry["name"], name);
        assert_eq!(entry["annotations"]["readOnlyHint"], false);
        assert_eq!(entry["annotations"]["openWorldHint"], true);
        for args in [
            json!({"remoteUrl":"https://example.invalid/team/app.git","destinationPath":"/tmp/app"}),
            json!({"provider":"github","repository":"team/app","protocol":"https","destinationPath":"/tmp/app","environmentId":"local","clientRequestId":"copy"}),
        ] {
            let call = invocation(name, args.clone()).unwrap();
            assert_eq!(serde_json::to_value(call).unwrap()["name"], name);
            for (key, value) in [
                ("environmentId", json!("other")),
                ("approved", json!(true)),
                ("scripts", json!([])),
                ("uploadPack", json!("custom")),
                ("protocol", json!("ssh")),
                ("force", json!(true)),
            ] {
                let mut invalid = args.clone();
                invalid[key] = value;
                assert!(invocation(name, invalid).is_none());
            }
        }
        assert!(
            invocation(
                name,
                json!({"remoteUrl":"https://example.invalid/team/app.git"})
            )
            .is_none()
        );
    }
}
