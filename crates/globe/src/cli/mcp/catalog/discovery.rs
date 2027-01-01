use serde_json::{Value, json};
use std::cmp::Reverse;

const MAX_QUERY_CHARS: usize = 500;
const MAX_RESULTS: usize = 10;
// Keep inline search responses comfortably under client truncation limits.
const MAX_RESPONSE_BYTES: usize = 8_000;
const TRUNCATED_DESCRIPTION_CHARS: usize = 200;

pub(super) fn tool() -> Value {
    json!({
        "name": "tool_search",
        "description": "Find Globe tools by name or purpose, returning matching tool names, descriptions, and input schemas. Search by name or purpose: threads (t3_thread_*), projects (t3_project_*), worktrees, preview_* browser, device_*, html_preview/html_render, schedule_task, pull requests and guides, attachments, request_secret, environment links. Exact names work too.",
        "inputSchema": {
            "type": "object",
            "additionalProperties": false,
            "required": ["query"],
            "properties": {
                "query": {
                    "type": "string",
                    "maxLength": MAX_QUERY_CHARS
                }
            }
        },
        "annotations": {
            "readOnlyHint": true,
            "destructiveHint": false,
            "idempotentHint": true,
            "openWorldHint": false
        }
    })
}

pub(in crate::cli::mcp) fn parse_query(args: &Value) -> Option<&str> {
    let fields = args.as_object()?;
    if fields.len() != 1 {
        return None;
    }
    let query = fields.get("query")?.as_str()?;
    (query.chars().count() <= MAX_QUERY_CHARS).then_some(query)
}

struct Match<'a> {
    index: usize,
    name: &'a str,
    description: &'a str,
    input_schema: Option<&'a Value>,
    score: usize,
    prefixed: bool,
}

impl Match<'_> {
    fn with_schema(&self) -> Value {
        let mut entry = self.compact();
        if let Some(schema) = self.input_schema {
            entry["inputSchema"] = schema.clone();
        }
        entry
    }

    fn compact(&self) -> Value {
        json!({
            "name": self.name,
            "description": self.description,
        })
    }

    fn truncated(&self) -> Value {
        let prefix: String = self
            .description
            .chars()
            .take(TRUNCATED_DESCRIPTION_CHARS)
            .collect();
        json!({
            "name": self.name,
            "description": format!("{prefix} (Truncated: exceeds response budget.)"),
        })
    }
}

pub(in crate::cli::mcp) fn search(visible_tools: &[Value], query: &str) -> Value {
    let terms = search_terms(query);
    if terms.is_empty() {
        return json!({ "tools": [] });
    }

    let mut matches: Vec<Match<'_>> = visible_tools
        .iter()
        .enumerate()
        .filter_map(|(index, tool)| {
            let name = tool.get("name").and_then(Value::as_str)?;
            if name == "tool_search" {
                return None;
            }
            let description = tool
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("");
            let (score, prefixed) = score_tool(name, description, &terms);
            (score > 0).then_some(Match {
                index,
                name,
                description,
                input_schema: tool.get("inputSchema"),
                score,
                prefixed,
            })
        })
        .collect();

    matches.sort_by(|a, b| {
        Reverse(a.score)
            .cmp(&Reverse(b.score))
            .then_with(|| Reverse(a.prefixed).cmp(&Reverse(b.prefixed)))
            .then_with(|| a.index.cmp(&b.index))
    });

    let total_matches = matches.len();
    let mut results = Vec::with_capacity(total_matches.min(MAX_RESULTS));
    for entry in matches.iter().take(MAX_RESULTS) {
        results.push(entry.with_schema());
        if fits_budget(&results, total_matches) {
            continue;
        }
        results.pop();

        results.push(entry.compact());
        if fits_budget(&results, total_matches) {
            continue;
        }
        results.pop();

        if results.is_empty() {
            results.push(entry.truncated());
        }
        break;
    }

    build_payload(&results, total_matches)
}

fn search_terms(query: &str) -> Vec<String> {
    let lower = query.to_ascii_lowercase();
    let mut terms = Vec::new();
    for term in lower
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|term| !term.is_empty())
    {
        push_unique(&mut terms, term);
    }
    if terms
        .iter()
        .any(|term| matches!(term.as_str(), "remind" | "reminder" | "reminders"))
    {
        push_unique(&mut terms, "schedule_task");
    }
    for (plural, singular) in [
        ("worktrees", "worktree"),
        ("attachments", "attachment"),
        ("workflows", "workflow"),
        ("schedules", "schedule"),
    ] {
        if terms.iter().any(|term| term == plural) {
            push_unique(&mut terms, singular);
        }
    }
    terms
}

fn push_unique(terms: &mut Vec<String>, word: &str) {
    if !terms.iter().any(|existing| existing == word) {
        terms.push(word.to_owned());
    }
}

fn score_tool(name: &str, description: &str, terms: &[String]) -> (usize, bool) {
    let lower_name = name.to_ascii_lowercase();
    let lower_description = description.to_ascii_lowercase();
    let mut total = 0;
    let mut prefixed = false;
    for term in terms {
        if lower_name.starts_with(term.as_str()) {
            prefixed = true;
        }
        if term == &lower_name {
            total += 100;
        } else if lower_name.contains(term.as_str()) {
            total += 3;
        } else if lower_description.contains(term.as_str()) {
            total += 1;
        }
    }
    (total, prefixed)
}

fn build_payload(results: &[Value], total_matches: usize) -> Value {
    let omitted = total_matches.saturating_sub(results.len());
    if omitted == 0 {
        json!({ "tools": results })
    } else {
        json!({
            "tools": results,
            "notice": format!(
                "More tools matched than shown ({omitted} omitted). Search a more specific name."
            ),
        })
    }
}

fn fits_budget(results: &[Value], total_matches: usize) -> bool {
    serde_json::to_vec(&build_payload(results, total_matches))
        .is_ok_and(|bytes| bytes.len() <= MAX_RESPONSE_BYTES)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::mcp::{catalog, invocation};

    #[test]
    fn tool_search_descriptor_matches_upstream_schema_and_read_only_annotations() {
        let tools = catalog::tools();
        let mut matches = tools.iter().filter(|tool| tool["name"] == "tool_search");
        let entry = matches.next().expect("tool_search in catalog");
        assert!(matches.next().is_none());
        assert_eq!(
            entry["inputSchema"],
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["query"],
                "properties": {
                    "query": {
                        "type": "string",
                        "maxLength": 500
                    }
                }
            })
        );
        assert_eq!(
            entry["annotations"],
            json!({
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            })
        );
        assert!(invocation("tool_search", json!({"query": "delegate_task"})).is_none());
    }

    #[test]
    fn parse_query_enforces_required_string_bound_and_rejects_extra_fields() {
        let max_ascii = "a".repeat(500);
        let max_utf8 = "é".repeat(500);
        assert_eq!(parse_query(&json!({"query": ""})), Some(""));
        assert_eq!(
            parse_query(&json!({"query": "delegate_task"})),
            Some("delegate_task")
        );
        assert_eq!(
            parse_query(&json!({"query": max_ascii})),
            Some(max_ascii.as_str())
        );
        assert_eq!(
            parse_query(&json!({"query": max_utf8})),
            Some(max_utf8.as_str())
        );

        let over_ascii = "a".repeat(501);
        let over_utf8 = "é".repeat(501);
        for invalid in [
            json!(null),
            json!([]),
            json!("delegate_task"),
            json!({}),
            json!({"query": null}),
            json!({"query": 42}),
            json!({"query": true}),
            json!({"query": ["delegate_task"]}),
            json!({"query": over_ascii}),
            json!({"query": over_utf8}),
            json!({"query": "delegate_task", "extra": true}),
            json!({"query": "delegate_task", "arguments": {}}),
            json!({"query": "delegate_task", "approved": true}),
        ] {
            assert!(parse_query(&invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn search_supports_exact_substring_purpose_and_stable_ordering() {
        let tools = catalog::tools();
        for query in ["delegate_task", "  DELEGATE_TASK  "] {
            let result = search(&tools, query);
            let matched = result["tools"].as_array().unwrap();
            let first = &matched[0];
            let expected = tools
                .iter()
                .find(|tool| tool["name"] == "delegate_task")
                .unwrap();
            assert_eq!(first["name"], "delegate_task");
            assert_eq!(first["description"], expected["description"]);
            assert_eq!(first["inputSchema"], expected["inputSchema"]);
        }

        let reminder = search(&tools, "remind me tomorrow");
        assert_eq!(reminder["tools"][0]["name"], "schedule_task");

        let worktrees = search(&tools, "worktrees");
        let worktree_names: Vec<_> = worktrees["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert!(worktree_names.contains(&"t3_worktree_status"));
        assert!(worktree_names.contains(&"t3_worktree_handoff"));
        assert!(worktree_names.contains(&"t3_worktree_list"));

        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            let browser = search(&tools, "browser");
            assert_eq!(browser["tools"][0]["name"], "preview_open");

            let preview = search(&tools, "preview");
            let preview_names: Vec<_> = preview["tools"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|tool| tool["name"].as_str())
                .collect();
            assert!(preview_names[0].starts_with("preview"));
            assert_eq!(preview, search(&tools, "preview"));
        }

        for empty in ["", "   ", "---", "tool_search"] {
            let result = search(&tools, empty);
            let matched = result["tools"].as_array().unwrap();
            assert!(
                matched.iter().all(|tool| tool["name"] != "tool_search"),
                "{empty}"
            );
            if empty != "tool_search" {
                assert!(matched.is_empty(), "{empty}");
                assert!(result.get("notice").is_none(), "{empty}");
            }
        }
    }

    #[test]
    fn search_caps_results_with_notice_and_falls_back_under_byte_budget() {
        let tools = catalog::tools();
        let broad = search(&tools, "t3");
        let listed = broad["tools"].as_array().unwrap();
        assert!(!listed.is_empty() && listed.len() <= MAX_RESULTS);
        assert!(
            broad["notice"]
                .as_str()
                .is_some_and(|text| text.contains("omitted). Search a more specific name."))
        );
        assert!(serde_json::to_vec(&broad).unwrap().len() <= MAX_RESPONSE_BYTES);

        let oversized_schema = json!({
            "type": "object",
            "properties": {
                "payload": {
                    "type": "string",
                    "description": "x".repeat(8_500)
                }
            }
        });
        let small_schema = json!({
            "type": "object",
            "properties": {
                "flag": { "type": "boolean" }
            }
        });
        let synthetic = vec![
            json!({
                "name": "oversized_budget_tool",
                "description": "Budget boundary tool with a giant schema.",
                "inputSchema": oversized_schema
            }),
            json!({
                "name": "small_budget_tool",
                "description": "Budget boundary tool with a small schema.",
                "inputSchema": small_schema
            }),
        ];
        let bounded = search(&synthetic, "budget");
        assert!(serde_json::to_vec(&bounded).unwrap().len() <= MAX_RESPONSE_BYTES);
        assert!(bounded.get("notice").is_none());
        assert_eq!(
            bounded["tools"],
            json!([
                {
                    "name": "oversized_budget_tool",
                    "description": "Budget boundary tool with a giant schema."
                },
                {
                    "name": "small_budget_tool",
                    "description": "Budget boundary tool with a small schema.",
                    "inputSchema": small_schema
                }
            ])
        );

        let giant_description = vec![json!({
            "name": "giant_description_tool",
            "description": "z".repeat(9_000),
            "inputSchema": small_schema
        })];
        let truncated = search(&giant_description, "giant_description_tool");
        assert!(serde_json::to_vec(&truncated).unwrap().len() <= MAX_RESPONSE_BYTES);
        assert_eq!(truncated["tools"].as_array().unwrap().len(), 1);
        assert!(
            truncated["tools"][0]["description"]
                .as_str()
                .unwrap()
                .ends_with(" (Truncated: exceeds response budget.)")
        );
        assert!(truncated["tools"][0].get("inputSchema").is_none());
    }
}
