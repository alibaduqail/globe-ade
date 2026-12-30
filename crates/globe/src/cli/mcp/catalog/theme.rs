use globe_engine::engine::cli::theme::{ROLES, TOKENS};
use serde_json::{Value, json};

pub(super) fn tools() -> Vec<Value> {
    let id = json!({
        "type":"string","pattern":"^[a-z0-9][a-z0-9-]{0,47}$",
        "description":"An ID from t3_theme_read or a new lowercase ID. The names light, dark and system are reserved."
    });
    let color = json!({"type":"string","pattern":"^#([0-9a-fA-F]{3}|[0-9a-fA-F]{6})$"});
    let colors = json!({
        "type":"object","minProperties":1,"additionalProperties":false,
        "properties":Value::from_iter(ROLES.map(|role| (role, color.clone())))
    });
    let style = json!({"type":"object","additionalProperties":false,"required":["color"],"properties":{"color":color}});
    let syntax = json!({
        "type":"object","minProperties":1,"additionalProperties":false,
        "properties":Value::from_iter(TOKENS.map(|token| (token, style.clone())))
    });
    let file = json!({
        "type":"object","additionalProperties":false,"required":["name","appearance"],
        "description":"A native color palette. Supply canvas, accent or colors. Only the opposite tone belongs in variants.",
        "properties":{
            "version":{"type":"integer","enum":[1]},
            "name":{"type":"string","minLength":1,"maxLength":48},
            "appearance":{"type":"string","enum":["light","dark"]},
            "canvas":color,"accent":color,"colors":colors,
            "variants":{"type":"object","minProperties":1,"maxProperties":1,"additionalProperties":false,
                "properties":{"light":colors,"dark":colors}},
            "syntax":{"type":"object","minProperties":1,"additionalProperties":false,
                "properties":{"light":syntax,"dark":syntax}}
        }
    });
    vec![
        json!({
            "name":"t3_theme_read",
            "description":"Read this Mac’s Globe appearance, sidebar thread rows, built-in and saved themes, and native guide before t3_theme_set. Give themeId to read one palette.",
            "inputSchema":{"type":"object","additionalProperties":false,"properties":{"themeId":id}},
            "annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false}
        }),
        json!({
            "name":"t3_theme_set",
            "description":"Only when the user asks to restyle Globe itself, offer a theme, appearance or sidebar thread row change for local review. Use themeId to select a theme. Add theme to create or replace that ID. Full access outside plan mode is required. The user can decline or undo. Project files and colors stay unchanged.",
            "inputSchema":{"type":"object","minProperties":1,"additionalProperties":false,
                "dependencies":{"theme":["themeId"]},
                "properties":{
                    "themeId":id,"theme":file,"appearance":{"type":"string","enum":["light","dark","system"]},
                    "sidebarRowLayout":{
                        "type":"object","description":"Start with t3_theme_read’s current layout. Specify all thread row items or use {} to reset.",
                        "propertyNames":{"enum":["top","middle","bottom","hidden","keep"]},
                        "additionalProperties":{"type":"array","maxItems":17,"items":{"type":"string"}}
                    }
                }},
            "annotations":{"readOnlyHint":false,"destructiveHint":true,"idempotentHint":false,"openWorldHint":false}
        }),
    ]
}

#[cfg(test)]
mod tests {
    use super::super::super::invocation;
    use super::*;

    #[test]
    fn the_model_can_inspect_and_propose_but_cannot_answer_the_review() {
        let list = super::super::tools();
        let read = list
            .iter()
            .find(|entry| entry["name"] == "t3_theme_read")
            .unwrap();
        let set = list
            .iter()
            .find(|entry| entry["name"] == "t3_theme_set")
            .unwrap();
        assert_eq!(read["annotations"]["readOnlyHint"], true);
        assert_eq!(set["annotations"]["readOnlyHint"], false);
        for (name, args) in [
            ("t3_theme_read", json!({})),
            ("t3_theme_read", json!({"themeId":"t3-chat"})),
            ("t3_theme_set", json!({"appearance":"dark"})),
            ("t3_theme_set", json!({"sidebarRowLayout":{}})),
            (
                "t3_theme_set",
                json!({"themeId":"terminal","theme":{
                    "name":"Terminal","appearance":"dark","canvas":"#050806","accent":"#47d789"
                }}),
            ),
        ] {
            let tool = invocation(name, args.clone()).expect(name);
            assert_eq!(
                serde_json::to_value(tool).unwrap(),
                json!({"name":name,"arguments":args})
            );
        }
        assert!(invocation("t3_theme_set", json!({"themeId":"grove","approved":true})).is_none());
        assert!(invocation("t3_theme_apply", json!({"review":"any"})).is_none());
        assert!(set["inputSchema"]["properties"]["sidebarRowLayout"].is_object());
    }
}
