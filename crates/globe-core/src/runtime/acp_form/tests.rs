use super::Form;
use crate::session::{Ask, Decision};
use serde_json::{Value, json};

fn request(properties: Value, required: &[&str]) -> Value {
    json!({
        "mode": "form", "sessionId": "test-session", "message": "Choose settings",
        "requestedSchema": {"type": "object", "properties": properties, "required": required}
    })
}

fn one(property: Value) -> Form {
    Form::parse(&request(json!({"q":property}), &["q"])).expect("supported property")
}

fn reply(form: &Form, choices: &[&[&str]]) -> Option<Value> {
    let choices: Vec<Vec<String>> = choices
        .iter()
        .map(|row| row.iter().map(|s| (*s).to_owned()).collect())
        .collect();
    let decision = form.decision(&choices);
    assert_eq!(form.check(&choices).is_ok(), decision.is_some());
    form.response(&decision?)
}

#[test]
fn only_free_text_fields_accept_question_files() {
    let form = Form::parse(&request(
        json!({
            "a":{"type":"boolean"},
            "b":{"type":"number"},
            "c":{"type":"string","enum":["red","blue"]},
            "d":{"type":"string"}
        }),
        &[],
    ))
    .unwrap();
    let Ask::Question { questions, .. } = form.ask() else {
        panic!("expected questions")
    };
    assert_eq!(
        questions
            .iter()
            .map(|q| q.allow_custom_answer)
            .collect::<Vec<_>>(),
        [false, false, false, true]
    );
}

#[test]
fn the_question_round_trip_retains_only_visible_fields_and_validation() {
    let mut params = request(
        json!({
            "q0": {"type":"string", "title":"Color", "description":"Which color?", "default":"rd",
                "oneOf":[{"const":"rd","title":"Red","description":"Warm", "_meta":{"x":"agent data"}},
                         {"const":"bl","title":"Blue"}]},
            "q0_custom": {"type":"string", "description":"Type your own answer", "minLength":1},
            "q1": {"type":"string", "title":"Color", "default":"hidden", "maxLength":5,
                "_meta":{"trace":"private"}}
        }),
        &[],
    );
    params["_meta"] = json!({"debug":"not for the client"});
    params["toolCallId"] = json!("test-call");
    params["requestedSchema"]["title"] = json!("Preferences");
    let form = Form::parse(&params).expect("OpenCode form");
    let saved = serde_json::to_vec(&form.ask()).expect("save question");
    let Ask::Question { questions, input } =
        serde_json::from_slice::<Ask>(&saved).expect("load question")
    else {
        panic!("expected questions");
    };
    assert_eq!(questions.len(), 3);
    assert!(questions[0].text.contains("Choose settings"));
    assert!(questions[0].text.contains("Preferences"));
    assert!(questions[0].text.contains("Which color?"));
    assert!(questions[0].text.contains("Color"));
    assert_eq!(questions[0].options[0].description.as_deref(), Some("Warm"));
    assert!(questions[1].text.contains("Custom answer for Color"));
    assert!(questions[1].text.contains("Optional"));
    assert!(questions[2].text.contains("5 characters"));
    assert_ne!(questions[0].text, questions[2].text);
    for private in [
        "_meta",
        "default",
        "agent data",
        "hidden",
        "test-session",
        "test-call",
        "private",
        "not for the client",
    ] {
        assert!(!input.to_string().contains(private));
    }
    assert!(Form::from_input(&params).is_none());
    let client = Form::from_input(&input).expect("native form");
    assert_eq!(client.ask(), form.ask());
    let decision = client
        .decision(&[vec!["Blue".to_owned()]])
        .expect("choose Blue");
    let saved = serde_json::to_vec(&decision).expect("save answer");
    let loaded = serde_json::from_slice::<Decision>(&saved).expect("load answer");
    assert_eq!(
        form.response(&loaded),
        Some(json!({"action":"accept","content":{"q0":"bl"}}))
    );
    assert_eq!(
        reply(&client, &[]),
        Some(json!({"action":"accept","content":{}}))
    );
    assert_eq!(
        reply(&client, &[&[], &["teal"], &[""]]),
        Some(json!({"action":"accept","content":{"q0_custom":"teal"}}))
    );
    assert_eq!(
        reply(&client, &[&["Red"], &["  茶  "]]),
        Some(json!({"action":"accept","content":{"q0":"rd", "q0_custom":"  茶  "}}))
    );
    assert!(reply(&client, &[&["rd"]]).is_none());
    assert!(reply(&client, &[&["Red", "Blue"]]).is_none());
    assert!(reply(&client, &[&[], &[], &[], &[]]).is_none());
}

#[test]
fn selection_labels_are_never_split_replaced_by_ids_or_deduplicated() {
    let form = one(json!({"type":"array", "minItems":2, "maxItems":2,
        "items":{"anyOf":[{"title":"Red, blue","const":"rb"},{"title":"White","const":"w"},{"title":"Gold","const":"g"}]}}));
    let Ask::Question { questions, .. } = form.ask() else {
        panic!("expected questions");
    };
    assert!(questions[0].multi_select);
    assert_eq!(
        reply(&form, &[&["White", "Red, blue"]]),
        Some(json!({"action":"accept","content":{"q":["w","rb"]}}))
    );
    for invalid in [
        &["Red, blue"][..],
        &["rb", "White"],
        &["White", "White"],
        &["White", "Red, blue", "Gold"],
        &["White, Red, blue"],
        &["", "White"],
    ] {
        assert!(reply(&form, &[invalid]).is_none());
    }
    let plain = one(json!({"type":"array","items":{"type":"string","enum":["a","b"]}}));
    assert_eq!(
        reply(&plain, &[&["b"]]),
        Some(json!({"action":"accept","content":{"q":["b"]}}))
    );
    let single = one(json!({"type":"string","enum":["","  ","other"]}));
    assert_eq!(
        reply(&single, &[&["\"\""]]),
        Some(json!({"action":"accept","content":{"q":""}}))
    );
    assert!(reply(&single, &[&[""]]).is_none());
}

#[test]
fn boolean_number_and_integer_keep_their_wire_types() {
    let form = Form::parse(&request(
        json!({
            "a":{"type":"boolean", "default":true},
            "b":{"type":"integer", "minimum":-2, "maximum":125},
            "c":{"type":"number", "minimum":0.25, "maximum":1.5},
            "d":{"type":"number"}
        }),
        &["a", "b", "c"],
    ))
    .expect("mixed form");
    let Ask::Question { questions, .. } = form.ask() else {
        panic!("expected questions");
    };
    assert_eq!(questions[0].options[0].label, "Yes");
    assert_eq!(questions[0].options[1].label, "No");
    assert!(questions[1].text.contains("-2"));
    assert!(questions[2].text.contains("1.5"));
    assert_eq!(
        reply(&form, &[&["No"], &["12.50e1"], &[" 0.25 "], &[""]]),
        Some(json!({"action":"accept","content":{"a":false,"b":125,"c":0.25}}))
    );
    assert_eq!(
        reply(&form, &[&["Yes"], &["-2"], &["1.5"]]),
        Some(json!({"action":"accept","content":{"a":true,"b":-2,"c":1.5}}))
    );
    assert!(reply(&form, &[&["true"], &["-2"], &["1.5"]]).is_none());
    assert!(reply(&form, &[&["Yes"], &["2"]]).is_none());
    assert!(reply(&form, &[&["Yes"], &["126"], &["0.5"]]).is_none());
    for invalid in ["", " ", "NaN", "-inf", "1e999", "0.24", "1.51"] {
        assert!(reply(&form, &[&["No"], &["0"], &[invalid]]).is_none());
    }
    let number = one(json!({"type":"number"}));
    assert!(reply(&number, &[&["1e-400"]]).is_none());
    assert_eq!(
        reply(&number, &[&["0e-400"]]),
        Some(json!({"action":"accept","content":{"q":0.0}}))
    );
    let integer = one(json!({"type":"integer"}));
    assert_eq!(
        reply(&integer, &[&["9007199254740991"]]),
        Some(json!({"action":"accept","content":{"q":9007199254740991_i64}}))
    );
    for invalid in [
        "1.1",
        "1e-400",
        "1.00000000000000001",
        "-9007199254740992",
        "9007199254740993",
        "1e23",
    ] {
        assert!(reply(&integer, &[&[invalid]]).is_none());
    }
}

#[test]
fn text_is_validated_as_unicode_without_rewriting_the_answer() {
    let form = one(json!({"type":"string","minLength":2,"maxLength":3,"enum":null,"oneOf":null}));
    assert_eq!(
        reply(&form, &[&["🌲茶 "]]),
        Some(json!({"action":"accept","content":{"q":"🌲茶 "}}))
    );
    for invalid in [&[][..], &[""], &["茶"], &["abcd"], &["ab", "cd"]] {
        assert!(reply(&form, &[invalid]).is_none());
    }
    assert!(reply(&form, &[]).is_none());
}

#[test]
fn decline_session_grants_and_modified_or_unrelated_answers_never_accept() {
    let form = one(json!({"type":"string","oneOf":[{"title":"Yes","const":"one"}]}));
    let other = one(json!({"type":"string","oneOf":[{"title":"Yes","const":"two"}]}));
    let decision = form
        .decision(&[vec!["Yes".to_owned()]])
        .expect("valid choice");
    assert!(other.response(&decision).is_none());
    assert_eq!(
        form.response(&Decision::Deny {
            message: "private reason".into()
        }),
        Some(json!({"action":"decline"}))
    );
    let Decision::Allow { mut input } = decision else {
        panic!("expected answer");
    };
    assert!(
        form.response(&Decision::AllowForSession {
            input: input.clone(),
            grants: vec![]
        })
        .is_none()
    );
    assert!(
        form.response(&Decision::Allow {
            input: json!({"answers":{"q":"Yes"}})
        })
        .is_none()
    );
    assert!(Form::from_input(&input).is_none());
    input["choices"] = json!([["one"]]);
    assert!(form.response(&Decision::Allow { input }).is_none());
}

#[test]
fn malformed_unsupported_and_excessive_schemas_fail_closed() {
    for property in [
        json!({"type":"object"}),
        json!({"type":"boolean","default":"true"}),
        json!({"type":"number","minimum":5,"maximum":2}),
        json!({"type":"integer","maximum":1.2}),
        json!({"type":"integer","minimum":"0"}),
        json!({"type":"string","minLength":-1}),
        json!({"type":"string","minLength":5,"maxLength":4}),
        json!({"type":"string","enum":[]}),
        json!({"type":"string","enum":["a",1]}),
        json!({"type":"string","enum":["a","a"]}),
        json!({"type":"string","enum":["a"],"oneOf":[{"title":"B","const":"b"}]}),
        json!({"type":"string","oneOf":[{"title":"A","const":"a"},{"title":"A","const":"b"}]}),
        json!({"type":"string","oneOf":[{"title":"A","const":"a"},{"title":"B","const":"a"}]}),
        json!({"type":"string","format":"uri"}),
        json!({"type":"string","pattern":"a+"}),
        json!({"type":"string","isSecret":true}),
        json!({"type":"string","title":"API key"}),
        json!({"type":"string","description":"Password:"}),
        json!({"type":"string","_meta":{"isSecret":true}}),
        json!({"type":"string","title":"hidden\u{202e}"}),
        json!({"type":"array","items":{"enum":["a"]}}),
        json!({"type":"array","minItems":2,"items":{"type":"string","enum":["a"]}}),
        json!({"type":"array","maxItems":0,"items":{"type":"string","enum":["a"]}}),
        json!({"type":"string","enum":(0..65).map(|i| i.to_string()).collect::<Vec<_>>()}),
    ] {
        assert!(
            Form::parse(&request(json!({"x":property}), &[])).is_none(),
            "{property}"
        );
    }
    let mut params = request(json!({"q":{"type":"string"}}), &[]);
    for required in [json!(["q", "q"]), json!(["missing"]), json!(true)] {
        params["requestedSchema"]["required"] = required;
        assert!(Form::parse(&params).is_none());
    }
    assert!(Form::parse(&request(json!({}), &[])).is_none());
    for id in [
        "",
        " id",
        "q\n",
        "x/y",
        "__proto__",
        "constructor",
        "secret",
        "password",
        "api_key",
        "method",
    ] {
        assert!(Form::parse(&request(json!({(id):{"type":"string"}}), &[])).is_none());
    }
}

#[test]
fn url_and_permission_requests_are_never_ordinary_forms() {
    for (key, value) in [
        ("mode", json!("url")),
        ("url", json!("https://example.invalid")),
        ("method", json!("session/request_permission")),
        ("_meta", json!({"codex_approval_kind":"mcp_tool_call"})),
        ("_meta", json!({"method":"session/request_permission"})),
        (
            "_meta",
            json!({"extra":[{"codex_approval_kind":"mcp_tool_call"}]}),
        ),
        ("_meta", json!({"data":"x".repeat(16384)})),
        ("_meta", json!(false)),
    ] {
        let mut params = request(json!({"q":{"type":"boolean"}}), &[]);
        params[key] = value;
        assert!(Form::parse(&params).is_none());
    }
}
