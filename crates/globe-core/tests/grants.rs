//! What Claude Code offers to stop asking about, what Globe sends back, and how
//! it reads. The recorded sessions are the ones named `session-*`.

mod common;

use common::{recording, replay};
use globe_core::claude::{self, Decoder};
use globe_core::readable;
use globe_core::session::{Ask, Command, Decision, Event, Grant, RequestId};
use serde_json::{Value, json};

fn rule(tool: &str, rule: &str) -> Grant {
    Grant::Tool {
        tool: tool.into(),
        rule: Some(rule.into()),
    }
}

/// What each request of a recorded session offers.
fn offered(name: &str) -> Vec<Vec<Grant>> {
    let steps = replay(recording(name)).steps.into_iter();
    let asks = steps.filter_map(|step| match step.event {
        Event::RequestOpened {
            ask: Ask::Permission { grants, .. },
            ..
        } => Some(grants),
        _ => None,
    });
    asks.collect()
}

/// What a request carrying these suggestions offers.
fn offered_for(tool: &str, suggestions: Value, blocked_path: Option<&str>) -> Vec<Grant> {
    let mut request = json!({
        "subtype": "can_use_tool",
        "tool_name": tool,
        "input": {},
        "tool_use_id": "t",
        "permission_suggestions": suggestions,
    });
    if let Some(path) = blocked_path {
        request["blocked_path"] = json!(path);
    }
    let line = json!({"type":"control_request","request_id":"r","request":request});
    let events = Decoder::new().decode(claude::parse(&line.to_string()).expect("JSON"));
    match events.into_iter().next() {
        Some(Event::RequestOpened {
            ask: Ask::Permission { grants, .. },
            ..
        }) => grants,
        other => panic!("not a permission request: {other:?}"),
    }
}

/// The permission updates that allowing for the session writes.
fn sent(grants: Vec<Grant>) -> Value {
    let command = Command::Answer {
        request: RequestId::new("r"),
        decision: Decision::AllowForSession {
            input: json!({}),
            grants,
        },
    };
    let line: Value = serde_json::from_str(&claude::encode(&command, "")).expect("JSON");
    line["response"]["response"]["updatedPermissions"].clone()
}

#[test]
fn the_recorded_requests_offer_what_stops_the_next_one() {
    let same = rule("Bash", "python3 -c \"print(6 * 7)\"");
    let other = rule("Bash", "python3 -c \"print(6 * 8)\"");
    // The last two are a redirect, which the CLI asks again whatever is sent.
    assert_eq!(
        offered("session-rule-1"),
        [vec![same.clone()], vec![other], vec![], vec![]]
    );
    assert_eq!(offered("session-rule-2"), [vec![same]]);
    assert_eq!(offered("session-edits-1"), [vec![Grant::Edits]]);
}

#[test]
fn a_rule_the_cli_would_save_in_the_project_is_sent_for_the_session() {
    let suggestion = json!([{
        "type": "addRules",
        "rules": [{"toolName": "Bash", "ruleContent": "git commit *"}],
        "behavior": "allow",
        "destination": "localSettings",
    }]);
    let updates = sent(offered_for("Bash", suggestion.clone(), None));
    let mut expected = suggestion;
    expected[0]["destination"] = json!("session");
    assert_eq!(updates, expected);
    for destination in ["userSettings", "projectSettings", "cliArg", "somewhere"] {
        let mut moved = expected.clone();
        moved[0]["destination"] = json!(destination);
        let updates = sent(offered_for("Bash", moved, None));
        assert_eq!(updates[0]["destination"], "session", "{destination}");
    }
}

#[test]
fn a_suggestion_globe_does_not_know_is_left_out_whole() {
    let bash = json!({"toolName": "Bash"});
    let unknown = [
        json!({"type":"setMode","mode":"bypassPermissions"}),
        json!({"type":"setMode","mode":"auto"}),
        json!({"type":"setMode","mode":"acceptEdits","and":"more"}),
        json!({"type":"addRules","rules":[bash],"behavior":"deny"}),
        json!({"type":"addRules","rules":[bash]}),
        json!({"type":"addRules","rules":[bash, {"toolName":""}],"behavior":"allow"}),
        json!({"type":"addRules","rules":[{"toolName":"Bash","ruleContent":""}],"behavior":"allow"}),
        json!({"type":"addRules","rules":[{"toolName":"Bash","ruleContent":7}],"behavior":"allow"}),
        json!({"type":"addRules","rules":[{"toolName":"Bash","unless":"x"}],"behavior":"allow"}),
        json!({"type":"replaceRules","rules":[bash],"behavior":"allow"}),
        json!({"type":"removeRules","rules":[bash],"behavior":"allow"}),
        json!({"type":"addDirectories","directories":["/a", 3]}),
        json!({"type":"somethingNew"}),
        json!("addRules"),
    ];
    for suggestion in &unknown {
        let offered = offered_for("Bash", json!([suggestion]), None);
        assert_eq!(offered, [], "{suggestion}");
    }
    let mut mixed = unknown.to_vec();
    mixed.push(json!({"type":"addDirectories","directories":["/work"]}));
    let offered = offered_for("Read", json!(mixed), None);
    assert_eq!(offered, [Grant::Folder("/work".into())]);
}

#[test]
fn a_path_nothing_covers_offers_nothing_for_a_command() {
    let command = json!({
        "type":"addRules","rules":[{"toolName":"Bash","ruleContent":"cat /etc/hosts"}],
        "behavior":"allow",
    });
    let read = json!({
        "type":"addRules","rules":[{"toolName":"Read","ruleContent":"//etc/**"}],
        "behavior":"allow",
    });
    let folder = json!({"type":"addDirectories","directories":["/work"]});
    let edits = json!({"type":"setMode","mode":"acceptEdits"});
    let path = Some("/etc/hosts");
    assert_eq!(offered_for("Bash", json!([command, folder]), path), []);
    let with_read = offered_for("Bash", json!([command, read]), path);
    assert_eq!(
        with_read,
        [rule("Bash", "cat /etc/hosts"), rule("Read", "//etc/**")]
    );
    let with_edits = offered_for("Bash", json!([command, edits]), path);
    assert_eq!(with_edits, [rule("Bash", "cat /etc/hosts"), Grant::Edits]);
}

#[test]
fn a_grant_reads_as_wide_as_it_is() {
    let words = |grant: &Grant| readable::grant(grant);
    let exact = |text: &str| Some(text.to_owned());
    assert_eq!(
        words(&rule("Bash", "date -u")),
        ("Run".into(), exact("date -u"))
    );
    for pattern in ["git commit *", "git commit:*"] {
        let (lead, value) = words(&rule("Bash", pattern));
        assert_eq!(
            (lead.as_str(), value),
            ("Run commands matching", exact(pattern))
        );
    }
    let any = Grant::Tool {
        tool: "Bash".into(),
        rule: None,
    };
    assert_eq!(words(&any), ("Run any command".into(), None));
    assert_eq!(
        words(&rule("Read", "//etc/**")),
        ("Read files matching".into(), exact("/etc/**"))
    );
    assert_eq!(
        words(&rule("WebFetch", "domain:example.com")),
        ("Use WebFetch for".into(), exact("domain:example.com"))
    );
    assert!(words(&Grant::Edits).0.contains("rm"));
    // Nothing from the agent can hide or pass for a second line.
    assert_eq!(
        words(&rule("Bash", "echo \u{202e}x")).1,
        exact("echo \\u{202e}x")
    );
    let files = Grant::Files(vec!["a\n/etc/hosts".into(), "b".into()]);
    assert_eq!(words(&files).1, exact("a\\n/etc/hosts\nb"));
}
