use super::{Catalog, Entry, Group, Model, Provider, State, claude_group, discover, load, survey};
use globe_core::claude;
use serde_json::{Value, json};
use std::cell::RefCell;

const RECORDED: &str = include_str!("../../../../fixtures/claude-code/models.jsonl");

const CODEX_LEVELS: [&str; 7] = [
    "low",
    "medium",
    "high",
    "xhigh",
    "max",
    "ultra",
    "persistent",
];

/// Claude's list as recorded, set to Fable at high effort, beside a short Codex list set to its
/// second model at extra high. Claude has not reported the effort of Haiku yet.
impl Catalog {
    pub(crate) fn sample() -> Self {
        let mut list = recorded();
        list.configured = Some("claude-fable-5-2".into());
        list.configured_effort = Some("high".into());
        let mut claude = claude_group(list);
        for entry in &mut claude.entries {
            if entry.name.starts_with("Opus") || entry.name.starts_with("Sonnet") {
                entry.level = Some("medium".into());
            }
        }
        let mut codex = Group::new(Provider::Codex, State::Ready);
        for (id, name) in [
            ("gpt-6.3-astra", "GPT-6.3-Astra"),
            ("gpt-6.2-sol", "GPT-6.2-Sol"),
        ] {
            codex.entries.push(Entry {
                id: id.into(),
                name: name.into(),
                efforts: CODEX_LEVELS.map(String::from).into(),
                level: Some("xhigh".into()),
                resolved: id.into(),
                older: false,
            });
        }
        codex.configure(Some("gpt-6.2-sol".into()));
        let mut catalog = Self::loading();
        catalog.accept(Provider::Codex, Ok(vec![codex]));
        catalog.accept(Provider::Claude, Ok(vec![claude]));
        catalog
    }
}

fn recorded() -> claude::ModelList {
    let answers: String = RECORDED
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|line| line["dir"] == "out")
        .map(|line| format!("{}\n", line["msg"]))
        .collect();
    claude::list_models(Vec::new(), answers.as_bytes()).unwrap()
}

fn unset(provider: Provider) -> Model {
    Model {
        provider,
        ..Model::default()
    }
}

#[test]
fn an_unset_choice_is_named_after_the_model_the_cli_is_set_to_use() {
    let mut catalog = Catalog::sample();
    for (provider, id, name) in [
        (Provider::Claude, "fable", "Fable 5.2"),
        (Provider::Codex, "gpt-6.2-sol", "GPT-6.2-Sol"),
    ] {
        let settled = catalog.settle(&unset(provider));
        assert_eq!(settled.id.as_deref(), Some(id));
        assert_eq!(catalog.name(&unset(provider)), name);
        assert_eq!(catalog.name(&settled), name);
    }
    for group in catalog.groups() {
        assert!(group.entries.iter().all(|e| !e.name.contains("Default")));
    }

    // A failed refresh must not take away a list that already loaded.
    catalog.accept(Provider::Claude, Err("offline"));
    assert_eq!(catalog.name(&unset(Provider::Claude)), "Fable 5.2");

    let mut empty = Catalog::loading();
    assert_eq!(
        empty.settle(&unset(Provider::Claude)),
        unset(Provider::Claude)
    );
    assert_eq!(empty.name(&unset(Provider::Claude)), "Claude Code");
    empty.accept(Provider::Claude, Err("offline"));
    assert_eq!(empty.groups()[0].state, State::Failed("offline"));
    assert_eq!(empty.groups()[1].state, State::Loading);
}

#[test]
fn a_configured_model_missing_from_the_list_keeps_its_exact_id() {
    let mut list = recorded();
    list.configured = Some("claude-private-1".into());
    let mut catalog = Catalog::sample();
    catalog.accept(Provider::Claude, Ok(vec![claude_group(list)]));
    assert_eq!(catalog.name(&unset(Provider::Claude)), "claude-private-1");
}

#[test]
fn a_reply_is_credited_only_to_the_model_its_provider_reported() {
    let catalog = Catalog::sample();
    let alias = Model {
        id: Some("opus".into()),
        ..Model::default()
    };
    assert_eq!(catalog.name(&alias), "Opus 5.6");
    assert_eq!(catalog.author(&alias, "claude-opus-5-5"), "Opus 5.5");
    assert_eq!(catalog.author(&alias, "claude-opus-3"), "claude-opus-3");
    assert_eq!(catalog.author(&alias, ""), "opus");
    assert_eq!(catalog.author(&Model::default(), ""), "Claude Code");
}

fn claude_model(id: &str) -> Model {
    Model {
        id: Some(id.into()),
        ..Model::default()
    }
}

#[test]
fn a_chosen_level_counts_only_while_the_model_supports_it() {
    let catalog = Catalog::sample();
    let level = |id: &str, chosen| catalog.level(&claude_model(id), chosen);
    assert_eq!(level("opus", None).as_deref(), Some("medium"));
    assert_eq!(level("opus", Some("xhigh")).as_deref(), Some("xhigh"));
    // This version has no extra high, so it runs at its own level.
    assert_eq!(
        level("claude-opus-4-6", Some("xhigh")).as_deref(),
        Some("medium")
    );
    assert_eq!(level("claude-haiku-4-5-20251001", Some("max")), None);
    // Nothing is claimed for a level that no one has reported.
    assert_eq!(level("haiku", None), None);
    assert_eq!(level("haiku", Some("low")).as_deref(), Some("low"));
    assert_eq!(level("claude-custom", Some("max")).as_deref(), Some("max"));
    assert_eq!(level("claude-custom", None), None);

    let codex = |id: Option<&str>| Model {
        id: id.map(String::from),
        ..unset(Provider::Codex)
    };
    assert_eq!(catalog.efforts(&codex(None)).unwrap(), CODEX_LEVELS);
    assert_eq!(catalog.level(&codex(None), None).as_deref(), Some("xhigh"));
    assert!(catalog.efforts(&codex(Some("local"))).is_err());
    assert_eq!(catalog.level(&codex(Some("local")), Some("max")), None);
    // Before the list has loaded, there is no reason to doubt a saved choice.
    assert_eq!(
        Catalog::loading()
            .level(&codex(Some("local")), Some("max"))
            .as_deref(),
        Some("max")
    );
}

#[test]
fn levels_arrive_after_the_list_and_are_asked_for_once() {
    let answer = |id: &str, body: Value| {
        let response = json!({"subtype":"success","request_id":id,"response":body});
        format!(
            "{}\n",
            json!({"type":"control_response","response":response})
        )
    };
    let model = |id: &str, resolved: &str, older: bool| {
        json!({"value":id,"resolvedModel":resolved,"displayName":id,"overflow":older,
            "supportedEffortLevels":["low","high"]})
    };
    let plain = json!({"value":"plain","displayName":"plain"});
    let listed = |sonnet: &str| {
        answer(
            "models",
            json!({"models":[model("old","o-1",true),model("fable","f-5",false),model("sonnet",sonnet,false),plain.clone()]}),
        ) + &answer(
            "settings",
            json!({"applied":{"model":"f-5","effort":"high"}}),
        )
    };
    let effort = |level: &str| {
        answer("model", json!({})) + &answer("effort", json!({"applied":{"effort":level}}))
    };
    let run = |answers: String, known: &[Entry]| {
        let mut sent = Vec::new();
        let published = RefCell::new(Vec::new());
        survey(&mut sent, answers.as_bytes(), known, &|mut groups| {
            published.borrow_mut().push(groups.remove(0).entries)
        });
        let asked: Vec<String> = String::from_utf8(sent)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter_map(|line| line["request"]["model"].as_str().map(String::from))
            .collect();
        (asked, published.into_inner())
    };
    let levels = |entries: &[Entry]| {
        entries
            .iter()
            .map(|e| e.level.clone().unwrap_or_default())
            .collect::<Vec<_>>()
    };

    let (asked, lists) = run(listed("s-5") + &effort("low") + &effort("ultra"), &[]);
    // The configured model's level comes with the list. Current models go before older ones.
    assert_eq!(asked, ["sonnet", "old"]);
    assert_eq!(levels(&lists[0]), ["", "high", "", ""]);
    // A level the model does not list is not shown.
    assert_eq!(levels(lists.last().unwrap()), ["", "high", "low", ""]);

    let known = run(listed("s-5") + &effort("low") + &effort("low"), &[])
        .1
        .pop()
        .unwrap();
    let (asked, lists) = run(listed("s-5"), &known);
    assert!(asked.is_empty());
    assert_eq!(levels(&lists[0]), ["low", "high", "low", ""]);
    // An alias that now runs another model is asked about again.
    let (asked, lists) = run(listed("s-6") + &effort("high"), &known);
    assert_eq!(asked, ["sonnet"]);
    assert_eq!(levels(&lists[0]), ["low", "high", "", ""]);
    assert_eq!(levels(&lists[1]), ["low", "high", "high", ""]);
}

#[test]
fn discovery_keeps_custom_backends_and_follows_pages_without_hidden_models() {
    let replies = [
        json!({"id":1,"result":{}}),
        json!({"id":2,"result":{"config":{"model":"one","model_reasoning_effort":"high"}}}),
        json!({"id":3,"result":{"defaultProviderId":"openai","data":[{"id":"openai"},{"id":"local","name":"Studio"}]}}),
        json!({"method":"status"}),
        json!({"id":4,"result":{"data":[{"model":"one"},{"model":"hidden","hidden":true}],"nextCursor":"next"}}),
        json!({"id":5,"result":{"data":[
            {"model":"two","displayName":"Second","isDefault":true,"defaultReasoningEffort":"low",
                "supportedReasoningEfforts":[{"reasoningEffort":"low"},{"reasoningEffort":"high"}]},
            {"model":"three","defaultReasoningEffort":"low","supportedReasoningEfforts":[{"reasoningEffort":"low"}]},
            {"model":"one"}]}}),
        json!({"id":6,"result":{"data":[{"model":"one"}]}}),
    ]
    .map(|msg| format!("{msg}\n"))
    .concat();
    let mut sent = Vec::new();
    let groups = discover(&mut sent, replies.as_bytes()).unwrap();
    let calls = String::from_utf8(sent)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str::<Value>(s).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(calls[1]["method"], "initialized");
    assert_eq!(calls[6]["params"]["modelProvider"], "local");

    let ids = |group: &Group| {
        group
            .entries
            .iter()
            .map(|e| e.id.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&groups[0]), ["one", "two", "three"]);
    assert_eq!(groups[0].entries[1].name, "Second");
    assert_eq!(groups[0].entries[1].efforts, ["low", "high"]);
    // The configured effort applies where a model takes it, and the model's own one elsewhere.
    let levels = groups[0].entries.iter().map(|e| e.level.as_deref());
    assert_eq!(
        levels.collect::<Vec<_>>(),
        [None, Some("high"), Some("low")]
    );
    // The user's own setting wins over the model Codex recommends.
    assert_eq!(groups[0].configured.as_deref(), Some("one"));
    assert_eq!(ids(&groups[1]), ["one"]);
    assert_eq!(groups[1].name, "Codex · Studio");
    assert_eq!(groups[1].backend.as_deref(), Some("local"));
}

#[test]
fn codex_without_a_configured_model_uses_the_one_it_recommends() {
    let replies = [
        json!({"id":1,"result":{}}),
        json!({"id":2,"error":{"message":"unknown method"}}),
        json!({"id":3,"error":{"message":"unknown method"}}),
        json!({"id":4,"result":{"data":[{"model":"one"},{"model":"two","isDefault":true}]}}),
    ]
    .map(|msg| format!("{msg}\n"))
    .concat();
    let groups = discover(Vec::new(), replies.as_bytes()).unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].configured.as_deref(), Some("two"));
}

#[test]
#[ignore = "queries the installed CLIs for model metadata without submitting a prompt"]
fn installed_clis_list_their_models() {
    for provider in [Provider::Claude, Provider::Codex] {
        let start = std::time::Instant::now();
        let (publish, lists) = async_channel::unbounded();
        load(provider, Vec::new(), &publish).unwrap();
        drop(publish);
        let lists: Vec<_> = std::iter::from_fn(|| lists.try_recv().ok()).collect();
        for group in lists.last().unwrap() {
            println!(
                "{}: {} models in {} lists after {:.1?}, set to {:?}",
                group.name,
                group.entries.len(),
                lists.len(),
                start.elapsed(),
                group.configured
            );
            for entry in &group.entries {
                println!(
                    "  {} at {:?} of {:?}",
                    entry.name, entry.level, entry.efforts
                );
                assert!(
                    group.backend.is_some() || entry.efforts.is_empty() || entry.level.is_some()
                );
            }
            assert!(group.backend.is_some() || !group.entries.is_empty());
            assert!(group.backend.is_some() || group.configured.is_some());
        }
    }
}
