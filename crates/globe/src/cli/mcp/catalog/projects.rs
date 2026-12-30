use serde_json::{Value, json};

pub(super) fn tools() -> Vec<Value> {
    let read = |name: &str, description: &str, fields: Value, required: &[&str]| {
        json!({"name":name,"description":description,"inputSchema":{
            "type":"object","additionalProperties":false,"properties":fields,"required":required
        },"annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}})
    };
    let local = json!({"type":"string","enum":["local"]});
    let project = json!({"type":"string","minLength":1,"description":"The project ID from t3_project_list on the selected host."});
    let cursor = json!({"type":"integer","minimum":0});
    vec![
        read(
            "t3_project_list",
            "Identify this thread's local project or a linked peer's shared project.",
            json!({"environmentId":super::read_environment(),"cursor":cursor,"limit":{"type":"integer","minimum":1,"maximum":100}}),
            &[],
        ),
        read(
            "t3_project_read",
            "Read this project or a linked peer's shared project. Private desktop scripts are omitted.",
            json!({"environmentId":super::read_environment(),"projectId":project}),
            &["projectId"],
        ),
        json!({
            "name":"t3_project_delete",
            "description":"Ask the user to permanently delete another local project and its Globe threads. Checkouts stay on disk. Nonempty projects require force and desktop confirmation.",
            "inputSchema":{
                "type":"object","additionalProperties":false,"required":["projectId"],
                "properties":{"environmentId":local,"projectId":{"type":"string","minLength":1},"force":{"type":"boolean","default":false}}
            },
            "annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":false}
        }),
        json!({
            "name":"t3_project_update",
            "description":"Ask for desktop approval to rename this project or set its default model for new threads. Omitted fields stay unchanged. Model changes require full access. Use null to reset to the Claude Code CLI default.",
            "inputSchema":{
                "type":"object","additionalProperties":false,"required":["projectId"],
                "if":{"required":["title"]},"else":{"required":["defaultModelSelection"]},
                "properties":{
                    "environmentId":local,"projectId":project,
                    "title":{"type":"string","minLength":1,"maxLength":120},
                    "defaultModelSelection":{
                        "type":["object","null"],"additionalProperties":false,"required":["instanceId","model"],
                        "properties":{
                            "instanceId":{"type":"string","enum":["claudeAgent","codex"]},
                            "model":{"type":"string","minLength":1,"maxLength":180,"pattern":"^[^-\\s\\u0000-\\u001f\\u007f][^\\s\\u0000-\\u001f\\u007f]*$","description":"A listed model ID or default to use this provider's CLI setting."},
                            "options":{"enum":[null,[],{}]}
                        }
                    }
                }
            },
            "annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":true,"openWorldHint":false}
        }),
        read(
            "t3_worktree_status",
            "Check this thread's current branch, attached worktree path, project root and local checkout default.",
            json!({}),
            &[],
        ),
        json!({
            "name":"t3_worktree_handoff",
            "description":"Move this running Full access chat to a new local branch in Globe’s managed worktree. This ends the current turn. Send a new message there to continue. The original checkout keeps its uncommitted files. Requires one local Git repository, an empty queue and no other active work. Setup is off by default.",
            "inputSchema":{
                "type":"object","additionalProperties":false,"required":["branch"],
                "if":{"required":["fetchFromOrigin"],"properties":{"fetchFromOrigin":{"const":true}}},
                "then":{"required":["startFromOrigin"],"properties":{"startFromOrigin":{"const":true}}},
                "properties":{
                    "branch":{"type":"string","minLength":1,"maxLength":1024,"description":"New local branch name."},
                    "baseRef":{"type":"string","minLength":1,"maxLength":1024,"description":"Uses the checked-out branch when omitted. With startFromOrigin you can also name a remote branch such as origin/main."},
                    "startFromOrigin":{"type":"boolean","default":false,"description":"Ask for desktop approval to use the upstream or origin branch. Uses its last fetched copy by default and fails if that copy is missing."},
                    "fetchFromOrigin":{"type":"boolean","default":false,"description":"With startFromOrigin true, ask to fetch the branch into temporary storage, then ask separately to recheck and use that exact commit. Only anonymous HTTPS or an absolute local path. Leaves tracking refs and FETCH_HEAD unchanged. No fallback to a cached tip."},
                    "sparseDirectories":{"type":"array","minItems":1,"maxItems":16,"uniqueItems":true,"items":{"type":"string","minLength":1,"maxLength":256},"description":"Ask the desktop to check out only these literal repository-relative directories at the selected commit. Use distinct, non-overlapping paths with ASCII letters, digits, spaces, dots, underscores or hyphens. No globs, links or submodules. Requires a full project checkout with extensions.worktreeConfig already enabled and no private worktree settings or patterns. Root files are omitted. Globe cannot snapshot, recreate or merge a sparse worktree. Repeat the same selection to recover a pending handoff."},
                    "runSetupScript":{"type":"boolean","default":false,"description":"Ask the desktop to review saved, approved On creation actions once for a fresh worktree. Blocking commands run in order. Only after they succeed can the desktop queue background jobs. A queued job may still fail. Check Run for progress. Setup failure keeps the worktree. Omit this when recovering a handoff."}
                }
            },
            "annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":true}
        }),
        read(
            "t3_worktree_list",
            "List local and cached remote branches for this thread, a delegated task or a thread it launched. Only the selected checkout can show a path. Pass nextCursor as cursor for more.",
            json!({
                "environmentId":local,
                "threadId":{"type":"string","minLength":1,"description":"Omit for the current thread."},
                "query":{"type":"string","minLength":1,"maxLength":4096},
                "cursor":cursor,
                "limit":{"type":"integer","minimum":1,"maximum":200},
                "refKind":{"type":"string","enum":["all","local","remote"]},
                "includeMatchingRemoteRefs":{"type":"boolean","description":"Include remote refs hidden by local branches of the same name."}
            }),
            &[],
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::super::super::invocation;
    use super::*;

    #[test]
    fn deletion_needs_an_id_and_never_accepts_an_agent_approval() {
        let name = "t3_project_delete";
        let catalog = tools();
        let tool = catalog.iter().find(|t| t["name"] == name).unwrap();
        assert_eq!(tool["annotations"]["destructiveHint"], true);
        assert!(
            invocation(
                name,
                json!({"environmentId":"local","projectId":"other","force":true})
            )
            .is_some()
        );
        for bad in [
            json!({}),
            json!({"projectId":"other","confirmed":true}),
            json!({"projectId":"other","environmentId":"remote"}),
            json!({"projectId":"other","workspaceRoot":"/tmp/source"}),
        ] {
            assert!(invocation(name, bad).is_none());
        }
    }

    #[test]
    fn project_discovery_is_read_only_and_never_accepts_a_path_or_remote_machine() {
        let catalog = tools();
        for (name, args) in [
            ("t3_project_list", json!({"cursor":0,"limit":20})),
            ("t3_project_read", json!({"projectId":"current"})),
            ("t3_worktree_status", json!({})),
            (
                "t3_worktree_list",
                json!({"threadId":"current","query":"feature","cursor":2,"limit":50,
                "refKind":"remote","includeMatchingRemoteRefs":true}),
            ),
        ] {
            let tool = catalog.iter().find(|t| t["name"] == name).expect(name);
            assert_eq!(tool["annotations"]["readOnlyHint"], true);
            assert_eq!(tool["inputSchema"]["additionalProperties"], false);
            let call = invocation(name, args.clone()).expect(name);
            assert_eq!(serde_json::to_value(call).unwrap()["name"], name);
            for (field, value) in [("workspaceRoot", "/other"), ("environmentId", "linked")] {
                let mut invalid = args.clone();
                invalid[field] = json!(value);
                assert!(invocation(name, invalid).is_none());
            }
        }
        assert!(invocation("t3_project_read", json!({})).is_none());
        assert!(invocation("t3_project_list", json!({"limit":0})).is_none());
        assert!(invocation("t3_worktree_status", json!({"threadId":"other"})).is_none());
        for args in [
            json!({"cwd":"/secret"}),
            json!({"worktreePath":"/secret"}),
            json!({"refKind":"other"}),
            json!({"refresh":true}),
        ] {
            assert!(invocation("t3_worktree_list", args).is_none());
        }
    }

    #[test]
    fn worktree_handoff_only_accepts_the_callers_local_destination() {
        let name = "t3_worktree_handoff";
        let tool = tools().into_iter().find(|t| t["name"] == name).expect(name);
        assert_eq!(tool["annotations"]["readOnlyHint"], false);
        assert_eq!(tool["inputSchema"]["required"], json!(["branch"]));
        assert_eq!(tool["annotations"]["openWorldHint"], true);
        let fresh = &tool["inputSchema"]["properties"]["fetchFromOrigin"];
        assert_eq!(fresh["type"], "boolean");
        assert_eq!(fresh["default"], false);
        let sparse = &tool["inputSchema"]["properties"]["sparseDirectories"];
        assert_eq!(sparse["type"], "array");
        let args = json!({"branch":"topic","sparseDirectories":["apps/native","src"]});
        let selection = invocation(name, args.clone()).unwrap();
        assert_eq!(
            serde_json::to_value(selection).unwrap()["arguments"]["sparseDirectories"],
            args["sparseDirectories"]
        );
        for invalid in [
            json!(null),
            json!("src"),
            json!([]),
            json!(["."]),
            json!([".."]),
            json!(["/absolute"]),
            json!(["./src"]),
            json!(["a/../b"]),
            json!([".git/objects"]),
            json!(["a/.Git"]),
            json!(["--stdin"]),
            json!(["dir/-flag"]),
            json!(["src/"]),
            json!(["src//lib"]),
            json!(["src", "SRC"]),
            json!(["one/two", "one"]),
            json!(["!exclude"]),
            json!(["**"]),
            json!(["src\nother"]),
            json!(["src\\dir"]),
            json!(["src\u{202e}"]),
            json!(["a".repeat(257)]),
            json!((0..17).map(|i| i.to_string()).collect::<Vec<_>>()),
        ] {
            assert!(
                invocation(name, json!({"branch":"topic","sparseDirectories":invalid})).is_none(),
                "{invalid}"
            );
        }
        let setup = &tool["inputSchema"]["properties"]["runSetupScript"];
        assert_eq!(setup["type"], "boolean");
        assert_eq!(setup["default"], false);
        assert!(setup.get("enum").is_none());
        let request = invocation(name, json!({"branch":"topic","runSetupScript":true})).unwrap();
        assert_eq!(
            serde_json::to_value(request).unwrap()["arguments"]["runSetupScript"],
            true
        );
        let request = invocation(
            name,
            json!({"branch":"topic","startFromOrigin":true,"fetchFromOrigin":true}),
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(request).unwrap()["arguments"]["fetchFromOrigin"],
            true
        );
        let option = &tool["inputSchema"]["properties"]["startFromOrigin"];
        assert_eq!(option["type"], "boolean");
        assert_eq!(option["default"], false);
        assert!(option.get("enum").is_none());
        assert!(invocation(name, json!({"branch":"topic"})).is_some());
        let remote = invocation(
            name,
            json!({"branch":"topic","baseRef":"origin/main","startFromOrigin":true}),
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(remote).unwrap()["arguments"]["startFromOrigin"],
            true
        );
        assert!(
            invocation(
                name,
                json!({"branch":"topic","baseRef":"main",
            "startFromOrigin":false,"runSetupScript":false})
            )
            .is_some()
        );
        for bad in [
            json!({}),
            json!({"branch":"topic","worktreePath":"/other"}),
            json!({"branch":"topic","threadId":"other"}),
            json!({"branch":"topic","environmentId":"remote"}),
            json!({"branch":"topic","approved":true}),
            json!({"branch":"topic","runSetupScript":"true"}),
            json!({"branch":"topic","runSetupScript":true,"command":"touch unreviewed"}),
            json!({"branch":"topic","runSetupScript":true,"setupScript":"Build"}),
            json!({"branch":"topic","runSetupScript":true,"approved":true}),
            json!({"branch":"topic","runSetupScript":true,"environmentId":"peer"}),
            json!({"branch":"topic","startFromOrigin":true,"confirmed":true}),
            json!({"branch":"topic","startFromOrigin":true,"remoteUrl":"https://example.invalid"}),
            json!({"branch":"topic","startFromOrigin":"false"}),
            json!({"branch":"topic","startFromOrigin":true,"fetchFromOrigin":"true"}),
            json!({"branch":"topic","startFromOrigin":true,"fetchFromOrigin":true,"approved":true}),
        ] {
            assert!(invocation(name, bad).is_none());
        }
    }

    #[test]
    fn project_model_updates_round_trip_omission_selection_and_reset() {
        let name = "t3_project_update";
        let catalog = tools();
        let tool = catalog.iter().find(|tool| tool["name"] == name).unwrap();
        assert_eq!(tool["inputSchema"]["required"], json!(["projectId"]));
        assert!(tool["inputSchema"]["properties"]["defaultModelSelection"].is_object());
        for args in [
            json!({"projectId":"current","title":"Keep the model"}),
            json!({"projectId":"current","defaultModelSelection":null}),
            json!({"projectId":"current","defaultModelSelection":{"instanceId":"codex","model":"fixture"}}),
            json!({"projectId":"current","environmentId":"local","title":"Both","defaultModelSelection":{"instanceId":"claudeAgent","model":"default"}}),
        ] {
            let call = invocation(name, args.clone()).unwrap();
            let encoded = serde_json::to_value(call).unwrap();
            assert_eq!(encoded["arguments"], args);
            assert!(invocation(name, encoded["arguments"].clone()).is_some());
        }
        for bad in [
            json!({"projectId":"current"}),
            json!({"projectId":"current","title":null,"defaultModelSelection":null}),
            json!({"projectId":"current","environmentId":null,"defaultModelSelection":null}),
            json!({"projectId":"current","permissions":"Bypass","defaultModelSelection":null}),
        ] {
            assert!(invocation(name, bad).is_none());
        }
        for bad in [
            json!({"instanceId":"codex"}),
            json!({"instanceId":"acp","model":"default"}),
            json!({"instanceId":"codex","model":"--flag"}),
            json!({"instanceId":"codex","model":"one\ntwo"}),
            json!({"instanceId":"claudeAgent","model":"hidden\u{202e}"}),
            json!({"instanceId":"codex","model":"default","backend":"other"}),
            json!({"instanceId":"codex","model":"default","options":{"permissions":"auto"}}),
            json!({"instanceId":"codex","model":"default","options":[{"id":"effort","value":"low"}]}),
            json!(["codex", "fixture"]),
        ] {
            let args =
                json!({"projectId":"current","title":"Do not rename","defaultModelSelection":bad});
            assert!(invocation(name, args).is_none(), "{bad}");
        }
    }

    #[test]
    fn a_project_rename_cannot_carry_a_script_or_change_the_workspace() {
        let name = "t3_project_update";
        let tool = tools().into_iter().find(|t| t["name"] == name).expect(name);
        assert_eq!(tool["annotations"]["readOnlyHint"], false);
        let args = json!({"projectId":"current","title":"Design notes"});
        assert!(invocation(name, args.clone()).is_some());
        assert!(invocation(name, json!(["local", "current", "Design notes"])).is_none());
        for (field, value) in [
            ("workspaceRoot", json!("/other")),
            ("scripts", json!([{"command":"echo test"}])),
            ("approved", json!(true)),
            ("environmentId", json!("linked")),
        ] {
            let mut invalid = args.clone();
            invalid[field] = value;
            assert!(invocation(name, invalid).is_none());
        }
    }
}
