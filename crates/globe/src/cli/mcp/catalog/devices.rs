use serde_json::{Value, json};

pub(in crate::cli::mcp) fn screenshot_result(value: Value) -> Result<Value, String> {
    let shot = &value["screenshot"];
    if !value["device"].is_object()
        || shot["mimeType"] != "image/png"
        || shot["data"].as_str().is_none_or(str::is_empty)
        || ["width", "height"]
            .iter()
            .any(|&key| shot[key].as_u64().unwrap_or(0) == 0)
    {
        return Err("The device did not return a usable PNG.".into());
    }
    let metadata = json!({"device":value["device"],"screenshot":{
        "mimeType":"image/png","width":shot["width"],"height":shot["height"]
    }});
    Ok(
        json!({"isError":false,"structuredContent":metadata,"content":[
            {"type":"text","text":metadata.to_string()},
            {"type":"image","mimeType":"image/png","data":shot["data"]}
        ]}),
    )
}

pub(super) fn tools() -> Vec<Value> {
    let tool = |name: &str, title: &str, description: &str, properties: Value, read_only: bool| {
        json!({
            "name":name, "description":description,
            "inputSchema":{"type":"object","additionalProperties":false,"properties":properties},
            "annotations":{
                "title":title,"readOnlyHint":read_only,"destructiveHint":name == "device_close",
                "idempotentHint":true,"openWorldHint":name != "device_list"
            }
        })
    };
    let host = json!({"type":"string","enum":["local","This machine"],"description":"The local Globe desktop."});
    let device = json!({"type":"string","minLength":1,"maxLength":256,
        "description":"Pass the id from device_list as deviceId."});
    vec![
        tool(
            "device_list",
            "List devices",
            "Ask the user to share this computer's iOS simulators, Android emulators and connected Android devices, including which are open in this chat. Call before device_open when you need an id.",
            json!({"hostId":host}),
            true,
        ),
        tool(
            "device_open",
            "Open device",
            "Ask the user to choose and open a device for this chat in Globe. Pass hostId and deviceId from device_list if known. The user confirms any start. Opening shares no screen or input access.",
            json!({"hostId":host,"deviceId":device,
                "platform":{"type":"string","enum":["ios","android"],"description":"Limit the user's choices to this platform."}}),
            false,
        ),
        tool(
            "device_screenshot",
            "Screenshot device",
            "Request one fresh PNG of a device opened in this chat. The user captures and reviews the image before sharing it. Omit deviceId for the last device opened here. Respect a refusal.",
            json!({"hostId":host,"deviceId":device}),
            true,
        ),
        tool(
            "device_close",
            "Close device",
            "Ask the user to close a device for this chat, or all devices opened here when deviceId is omitted. Leave devices running by default.",
            json!({"hostId":host,"deviceId":device,
                "shutdown":{"type":"boolean","default":false,"description":"Also request shutdown of the named simulator or emulator. Physical devices cannot be shut down."}}),
            false,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use crate::cli::mcp::{catalog, invocation, respond};
    use globe_engine::engine::cli::{Reply, devices};
    use serde_json::json;

    #[test]
    fn only_the_host_can_supply_device_consent_and_thread_scope() {
        let tools = catalog::tools();
        for (name, args, read) in [
            ("device_list", json!({"hostId":"local"}), true),
            (
                "device_open",
                json!({"platform":"ios","deviceId":"sim-42"}),
                false,
            ),
            (
                "device_screenshot",
                json!({"deviceId":"emulator-5554"}),
                true,
            ),
            (
                "device_close",
                json!({"shutdown":true,"deviceId":"sim-42"}),
                false,
            ),
        ] {
            let mut matches = tools.iter().filter(|t| t["name"] == name);
            let tool = matches.next().expect("advertised device tool");
            assert!(matches.next().is_none());
            assert_eq!(tool["annotations"]["readOnlyHint"], read);
            assert_eq!(
                tool["annotations"]["destructiveHint"],
                name == "device_close"
            );
            assert!(invocation(name, args).is_some());
            assert!(invocation(name, json!({})).is_some());
            for forbidden in [
                json!({"hostId":"another-host"}),
                json!({"hostId":{"local":null}}),
                json!({"threadId":"other"}),
                json!({"approved":true}),
                json!({"id":"sim-42"}),
                json!({"path":"photo.png"}),
            ] {
                assert!(invocation(name, forbidden).is_none());
            }
        }
        assert!(invocation("device_open", json!({"platform":"other"})).is_none());
        assert!(invocation("device_open", json!({"platform":{"ios":null}})).is_none());
        assert!(invocation("device_close", json!({"deviceId":null,"shutdown":true})).is_none());
        assert!(invocation("device_screenshot", json!({"deviceId":"  "})).is_none());
    }

    #[test]
    fn approved_photo_reaches_the_model_once_as_an_image() {
        let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
            "name":"device_screenshot","arguments":{"hostId":"local","deviceId":"sim-42"}}});
        let device = json!({"hostId":"local","id":"sim-42"});
        let response = respond(request, &mut true, None, &mut |_| {
            Ok(Reply::Tool(devices::screenshot(
                device.clone(),
                b"abc",
                (180, 320),
            )))
        })
        .expect("tool result");
        let metadata = json!({"device":device,
            "screenshot":{"mimeType":"image/png","width":180,"height":320}});
        assert_eq!(
            response["result"],
            json!({"isError":false,"structuredContent":metadata,"content":[
                {"type":"text","text":metadata.to_string()},
                {"type":"image","mimeType":"image/png","data":"YWJj"}
            ]})
        );
    }

    #[test]
    fn incomplete_captures_never_turn_into_text_or_images() {
        for image in [
            json!({"mimeType":"image/png","data":"YWJj","width":0,"height":1}),
            json!({"mimeType":"image/png","data":"","width":2,"height":1}),
            json!({"mimeType":"image/jpeg","data":"YWJj","width":2,"height":1}),
        ] {
            let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
                "name":"device_screenshot","arguments":{}}});
            let response = respond(request, &mut true, None, &mut |_| {
                Ok(Reply::Tool(
                    json!({"device":{"id":"private-device"},"screenshot":image}),
                ))
            })
            .expect("tool error");
            assert_eq!(response["result"]["isError"], true);
            assert_eq!(response["result"]["content"][0]["type"], "text");
            assert!(!response.to_string().contains("private-device"));
            assert!(!response.to_string().contains("YWJj"));
        }
    }
}
