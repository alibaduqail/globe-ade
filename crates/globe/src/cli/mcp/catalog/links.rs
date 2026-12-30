use serde_json::{Value, json};

pub(super) fn tools() -> Vec<Value> {
    let mut entries = Vec::new();
    let add = |name: &str, description: &str, mut fields: Value, required: &[&str]| {
        fields["threadId"] = json!({"type":"string","minLength":1,"description":"Current thread ID. Omit for this thread."});
        fields["environmentId"] = json!({"type":"string","enum":["local"]});
        json!({"name":name,"description":description,"inputSchema":{
            "type":"object","additionalProperties":false,"properties":fields,"required":required
        }})
    };
    let text = json!({"type":"string","minLength":1,"maxLength":2048});
    let target = json!({"url":text,"number":{"type":"integer","minimum":1,"maximum":2147483647},"repository":text,"host":text});
    let mut watch = target.clone();
    watch["until"] = json!({"type":"string","enum":["checks","merged"],"description":"Keep the thread working until checks finish, or until merge or close. Defaults to checks."});
    let states = json!({"type":"array","items":{"enum":["open","merged","closed"]},"minItems":1,"maxItems":3});
    entries.push(add("link_pull_request","Link a pull request to this thread by full URL or GitHub number. Use link_pull_requests for multiple URLs.",target.clone(),&[]));
    entries.push(add(
        "link_pull_requests",
        "Link a stack of pull request URLs in order. Invalid entries are returned in invalidUrls.",
        json!({"urls":{"type":"array","items":text,"minItems":1,"maxItems":100}}),
        &["urls"],
    ));
    entries.push(add(
        "unlink_pull_request",
        "Remove one link by URL or number. This also stops its watch.",
        target.clone(),
        &[],
    ));
    entries.push(add(
        "unlink_pull_requests",
        "Remove links matching the last known pull request states. Unknown states are retained.",
        json!({"states":states}),
        &["states"],
    ));
    entries.push(add(
        "list_thread_pull_requests",
        "List the current thread's linked pull requests and their last observed states.",
        json!({"states":states,"cursor":text,"limit":{"type":"integer","minimum":1,"maximum":100}}),
        &[],
    ));
    entries.push(add("watch_pull_request","Watch a pull request on the project's GitHub origin. Use the full URL or number. End this turn after acting on current feedback. Later check or review changes will wake this thread. A wake does not authorize merging. Delegated agents must leave watching to their parent.",watch,&[]));
    entries.push(add(
        "unwatch_pull_request",
        "Stop watching a pull request while retaining the link.",
        target,
        &[],
    ));
    let issue = json!({"url":text,"key":text,"projectId":text});
    entries.push(add(
        "link_issue",
        "Link an issue by its full URL or GitHub issue number as key.",
        issue.clone(),
        &[],
    ));
    entries.push(add(
        "unlink_issue",
        "Remove an issue link without changing the issue.",
        issue,
        &[],
    ));
    entries.push(add(
        "list_thread_issues",
        "List this thread's linked issues.",
        json!({}),
        &[],
    ));
    entries
}

#[cfg(test)]
mod tests {
    use super::super::super::invocation;
    use super::*;

    #[test]
    fn all_advertised_links_are_individually_routable() {
        for tool in tools() {
            let name = tool["name"].as_str().unwrap();
            let args = match name {
                "link_pull_requests" => json!({"urls":["https://github.com/owner/repo/pull/1"]}),
                "unlink_pull_requests" => json!({"states":["merged"]}),
                "watch_pull_request" => json!({"number":1,"until":"merged"}),
                _ if name.starts_with("list_") => json!({}),
                _ if name.ends_with("issue") => json!({"key":"2"}),
                _ => json!({"number":1}),
            };
            let call = invocation(name, args).expect(name);
            assert_eq!(serde_json::to_value(call).unwrap()["name"], name);
            assert!(invocation(name, json!({"unrecognized":true})).is_none());
        }
    }
}
