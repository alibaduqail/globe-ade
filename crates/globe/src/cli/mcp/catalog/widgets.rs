use globe_engine::engine::cli::widgets;
use serde_json::{Value, json};

pub(super) fn tools() -> Vec<Value> {
    vec![
        json!({
            "name":"t3_widget_list",
            "description":"List Home Screen widgets for visible threads in this project, including IDs and the latest content synced to this host.",
            "inputSchema":{"type":"object","additionalProperties":false,"properties":{}},
            "annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}
        }),
        json!({
            "name":"t3_widget_set",
            "description":"Create or update a Home Screen widget for the user’s own phone in this thread’s project. Gather the data first. Omit id to create or pass an ID from t3_widget_list to replace the title and elements. A compatible T3 Code mobile app syncs with this host. List again before replacing checklists or counters to keep synced edits. Buttons can open HTTPS links or request a prompt in this thread. Never include credentials.",
            "inputSchema":widgets::set_schema(),
            "annotations":{"readOnlyHint":false,"destructiveHint":false,"idempotentHint":false,"openWorldHint":false}
        }),
        json!({
            "name":"t3_widget_delete",
            "description":"Delete a Home Screen widget from this thread’s project only when the user asks. Use an ID from t3_widget_list.",
            "inputSchema":{"type":"object","additionalProperties":false,"required":["id"],"properties":{"id":widgets::id_schema()}},
            "annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":false}
        }),
    ]
}

#[cfg(test)]
mod tests {
    use crate::cli::mcp::{catalog, invocation};
    use serde_json::json;

    #[test]
    fn widget_tools_round_trip_the_catalog_inputs_and_classify_writes() {
        let catalog = catalog::tools();
        let id = "home-widget:4c2b323f-2e72-4e42-8b4e-0d194ad03299";
        let set = json!({
            "id":id, "title":"Release", "elements":[
                {"type":"text","text":"v2","style":"title","tone":"accent"},
                {"type":"gauge","label":"Tests","value":0.5,"valueText":"2 of 4"},
                {"type":"list","toggleable":true,"items":[{"text":"Ship","detail":"Friday","done":false}]},
                {"type":"counter","label":"Builds","value":-1,"step":2},
                {"type":"button","label":"Refresh","action":{"type":"prompt","text":"Check the build"}},
                {"type":"row","items":[
                    {"type":"text","text":"Docs"},
                    {"type":"button","label":"Read","action":{"type":"url","url":"https://example.org/docs"}},
                    {"type":"button","label":"Run","action":{"type":"runTask","scheduledTaskId":"b4fea3c1-e1bf-4e02-a740-0aad1634893b"}}
                ]}
            ]
        });
        for (name, args, read, destructive) in [
            ("t3_widget_list", json!({}), true, false),
            ("t3_widget_set", set, false, false),
            ("t3_widget_delete", json!({"id":id}), false, true),
        ] {
            let entry = catalog.iter().find(|t| t["name"] == name).expect(name);
            assert_eq!(entry["annotations"]["readOnlyHint"], read);
            assert_eq!(entry["annotations"]["destructiveHint"], destructive);
            assert_eq!(entry["inputSchema"]["additionalProperties"], false);
            let tool = invocation(name, args.clone()).expect(name);
            assert_eq!(
                serde_json::to_value(tool).expect("tool wire format"),
                json!({"name":name,"arguments":args})
            );
            for field in ["threadId", "projectId", "environmentId"] {
                let mut scoped = args.clone();
                scoped[field] = json!("other");
                assert!(
                    invocation(name, scoped).is_none(),
                    "{name} accepted {field}"
                );
            }
        }
    }

    #[test]
    fn widget_invocation_rejects_unsafe_or_malformed_nested_content() {
        let set = |element| {
            invocation(
                "t3_widget_set",
                json!({"title":"Build","elements":[element]}),
            )
        };
        assert!(set(json!({"type":"text","text":"Ready"})).is_some());
        for element in [
            json!({"type":"text","text":"  "}),
            json!({"type":"text","text":"Ready","style":null}),
            json!({"type":"text","text":"Ready","tone":"unrecognized"}),
            json!({"type":"gauge","label":"Tests","value":1.01}),
            json!({"type":"counter","label":"Tests","value":1,"step":0}),
            json!({"type":"list","items":[{"text":"Check","threadId":"foreign"}]}),
            json!({"type":"list","items":vec![json!({"text":"x"});9]}),
            json!({"type":"row","items":[{"type":"counter","label":"Build","value":1}]}),
            json!({"type":"row","items":[{"type":"text","text":"Ready","url":"https://example.org"}]}),
        ] {
            assert!(set(element).is_none());
        }
        for action in [
            json!({"type":"prompt","text":"Update","threadId":"other"}),
            json!({"type":"runTask","scheduledTaskId":"task","projectId":"other"}),
            json!({"type":"url","url":"javascript:alert(1)"}),
            json!({"type":"url","url":"http://example.org"}),
            json!({"type":"url","url":"https://user:pass@example.org"}),
            json!({"type":"url","url":"https://example.org/?token=private"}),
            json!({"type":"url","url":"https://example.org","headers":{"Authorization":"private"}}),
            json!({"type":"prompt","text":"Authorization: Bearer fixture"}),
        ] {
            assert!(
                set(json!({"type":"row","items":[
                    {"type":"button","label":"Open","action":action}
                ]}))
                .is_none()
            );
        }
        for args in [
            json!({"title":"Build","elements":[]}),
            json!({"title":"Build","elements":[{"type":"text","text":"Ready"}],"id":null}),
            json!({"title":"Build","elements":vec![json!({"type":"text","text":"Ready"});13]}),
        ] {
            assert!(invocation("t3_widget_set", args).is_none());
        }
        for args in [json!({}), json!({"id":""}), json!({"id":"   "})] {
            assert!(invocation("t3_widget_delete", args).is_none());
        }
    }
}
