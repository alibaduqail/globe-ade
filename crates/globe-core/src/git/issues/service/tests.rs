use super::super::tests::fixture;
use super::*;
use serde_json::json;
use std::{
    ffi::OsStr,
    fs,
    os::unix::fs::{PermissionsExt, symlink},
};
use tempfile::TempDir;

mod servers;
mod tokens;

const TOKEN: &str = "example-token-123";

/// A stand-in for curl. It answers from the newest route whose text is in the request, after
/// the headers in `headers` when curl was asked for them.
struct Host {
    dir: TempDir,
    workspace: Workspace,
}

impl Host {
    fn new(remote: &str) -> Self {
        let (dir, workspace) = fixture(remote);
        fs::create_dir(dir.path().join("profile")).unwrap();
        fs::write(dir.path().join("routes"), "").unwrap();
        fs::write(dir.path().join("headers"), "HTTP/1.1 200 OK\r\n\r\n").unwrap();
        globe_testing::script(
            &dir.path().join("curl"),
            r#"#!/bin/sh
set -eu
dir="${0%/*}"
printf '%s\n' "$*" >> "$dir/arguments"
env >> "$dir/environment"
cat > "$dir/config"
value() { sed -n "s/^$1 = \"\(.*\)\"\$/\1/p" "$dir/config"; }
request="$(value request) $(value url)"
body="$(value data-binary)"
printf '%s\n' "$request" >> "$dir/requests"
while IFS='|' read -r text file status; do
  case "$request $body" in
    *"$text"*)
      if grep -q '^dump-header' "$dir/config"; then cat "$dir/headers"; fi
      cat "$dir/$file"; printf '\n%s' "$status"; exit 0 ;;
  esac
done < "$dir/routes"
exit 7
"#,
        );
        Self { dir, workspace }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn answer(&self, text: &str, status: u16, body: &Value) {
        let routes = fs::read_to_string(self.path("routes")).unwrap();
        let file = format!("answer-{}", routes.lines().count());
        fs::write(self.path(&file), body.to_string()).unwrap();
        fs::write(
            self.path("routes"),
            format!("{text}|{file}|{status}\n{routes}"),
        )
        .unwrap();
    }

    fn on(&self, text: &str, body: &Value) {
        self.answer(text, 200, body);
    }

    fn headers(&self, lines: &[&str]) {
        let mut block = String::from("HTTP/1.1 200 OK\r\n");
        for line in lines {
            block.push_str(line);
            block.push_str("\r\n");
        }
        block.push_str("\r\n");
        fs::write(self.path("headers"), block).unwrap();
    }

    fn connect(&self, service: Service, site: &str, scope: &str) -> Result<Client, String> {
        let connection = Connection::new(service, site, scope, "ada@example.com", TOKEN)?;
        Client::connect(
            &self.workspace,
            &self.path("profile"),
            connection,
            self.path("curl"),
            &Stop::default(),
        )
    }

    fn requests(&self) -> String {
        fs::read_to_string(self.path("requests")).unwrap_or_default()
    }

    fn count(&self, text: &str) -> usize {
        self.requests().matches(text).count()
    }

    /// The body of the last request, as curl would send it.
    fn sent(&self) -> Value {
        let config = fs::read_to_string(self.path("config")).unwrap();
        let line = config
            .lines()
            .find_map(|line| line.strip_prefix("data-binary = \"")?.strip_suffix('"'))
            .unwrap();
        let mut text = String::new();
        let mut chars = line.chars();
        while let Some(c) = chars.next() {
            text.push(if c == '\\' { chars.next().unwrap() } else { c });
        }
        serde_json::from_str(&text).unwrap()
    }
}

fn stop() -> Stop {
    Stop::default()
}

fn linear_issue(state: &str, kind: &str) -> Value {
    json!({"id":"issue-id","identifier":"ENG-12","number":12,"title":"Search fails",
        "description":"Steps","url":"https://linear.app/acme/issue/ENG-12/search-fails",
        "createdAt":"2026-09-14T14:00:00.000Z","updatedAt":"2026-09-15T14:00:00.000Z",
        "completedAt":null,"canceledAt":null,"state":{"name":state,"type":kind},
        "team":{"key":"ENG"},"creator":{"displayName":"erin"},"botActor":null,
        "assignee":{"displayName":"ada"},"labels":{"nodes":[{"name":"Bug"}]}})
}

fn linear() -> (Host, Client) {
    let host = Host::new("git@github.com:acme/app.git");
    host.on(
        "viewer {",
        &json!({"data":{"viewer":{"id":"me","displayName":"ada"},
            "organization":{"id":"org","urlKey":"acme"},
            "teams":{"nodes":[{"id":"team-id","key":"ENG"}]}}}),
    );
    host.on(
        "organization { urlKey }",
        &json!({"data":{"organization":{"urlKey":"acme"}}}),
    );
    host.on(
        "description",
        &json!({"data":{"issue":linear_issue("Todo", "unstarted")}}),
    );
    host.on(
        "states(first",
        &json!({"data":{"issue":{"identifier":"ENG-12","state":{"id":"todo"},"team":{"states":{"nodes":[
            {"id":"done","name":"Shipped","type":"completed","position":5},
            {"id":"todo","name":"Todo","type":"unstarted","position":1},
            {"id":"doing","name":"Building","type":"started","position":2}
        ]}}}}}),
    );
    host.on(
        "comments(first",
        &json!({"data":{"issue":{"identifier":"ENG-12","comments":{"nodes":[
            {"id":"c2","body":"Second","createdAt":"2026-09-15T14:00:00Z","user":{"displayName":"ada"}},
            {"id":"c1","body":"First","createdAt":"2026-09-14T14:00:00Z","user":null,"botActor":{"name":"GitHub"}}
        ],"pageInfo":{"hasNextPage":false}}}}}),
    );
    host.on(
        "attachments(first",
        &json!({"data":{"issue":{"identifier":"ENG-12","attachments":{"nodes":[
            {"url":"https://github.com/acme/app/pull/4","title":"Fix search","metadata":{"status":"merged"}},
            {"url":"https://github.com.evil.invalid/acme/app/pull/4","title":"No","metadata":{}}
        ],"pageInfo":{"hasNextPage":false}}}}}),
    );
    let client = host.connect(Service::Linear, "", "eng").unwrap();
    (host, client)
}

#[test]
fn a_token_stays_out_of_arguments_environment_and_the_repository() {
    let (host, client) = linear();
    client.read(12, 1, &stop()).unwrap();
    let arguments = fs::read_to_string(host.path("arguments")).unwrap();
    assert!(arguments.lines().all(|line| line == "-q --config -"));
    for name in ["arguments", "environment", ".git/config", "requests"] {
        assert!(
            !fs::read_to_string(host.path(name)).unwrap().contains(TOKEN),
            "{name}"
        );
    }
    let config = fs::read_to_string(host.path("config")).unwrap();
    assert!(config.contains(&format!("header = \"Authorization: {TOKEN}\"\n")));
    assert!(config.contains("proto = \"=https\"\nmax-redirs = 0\n"));
    assert!(!config.contains("location"));
    assert!(!format!("{client:?}").contains(TOKEN));
    let saved = host.path("profile/issue-trackers.json");
    assert_eq!(saved.metadata().unwrap().permissions().mode() & 0o077, 0);
}

#[test]
fn a_connection_is_for_one_project_and_ends_when_it_is_removed() {
    let (host, client) = linear();
    let profile = host.path("profile");
    let program = || Ok(host.path("curl"));
    assert_eq!(
        Client::connected(&host.workspace, &profile, program).unwrap(),
        Some(client.clone())
    );
    let (_other, workspace) = fixture("git@github.com:acme/other.git");
    assert!(
        Client::connected(&workspace, &profile, program)
            .unwrap()
            .is_none()
    );
    let issue = client.issue(12, &stop()).unwrap();
    let review = client
        .review(Some(&issue), Change::Comment("Done".into()), &stop())
        .unwrap();
    client.disconnect().unwrap();
    let before = host.requests();
    assert!(review.publish().is_err());
    assert!(client.list(&Filter::default(), 1, 20, &stop()).is_err());
    assert_eq!(host.requests(), before);

    // A file that anyone can read, or a link to one, is neither used nor replaced.
    let saved = profile.join("issue-trackers.json");
    fs::set_permissions(&saved, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(Client::connected(&host.workspace, &profile, program).is_err());
    assert!(host.connect(Service::Linear, "", "ENG").is_err());
    let kept = host.path("kept.json");
    fs::rename(&saved, &kept).unwrap();
    symlink(&kept, &saved).unwrap();
    assert!(Client::connected(&host.workspace, &profile, program).is_err());
}

#[test]
fn a_failed_sign_in_saves_nothing() {
    for (status, body) in [
        (401, json!({})),
        (302, json!({})),
        (200, json!({"errors":[{"message":"PRIVATE"}]})),
    ] {
        let host = Host::new("git@github.com:acme/app.git");
        host.answer("graphql", status, &body);
        let why = host.connect(Service::Linear, "", "ENG").unwrap_err();
        assert!(!why.contains("PRIVATE") && !why.contains(TOKEN), "{why}");
        assert_eq!(host.requests().lines().count(), 1);
        assert!(!host.path("profile/issue-trackers.json").exists());
    }
}

#[test]
fn an_address_outside_the_service_is_refused_before_anything_is_sent() {
    for (service, site, scope) in [
        (Service::Jira, "acme.atlassian.net.evil.invalid", "ENG"),
        (Service::Jira, "evil.invalid/acme.atlassian.net", "ENG"),
        (Service::Jira, "user@acme.atlassian.net", "ENG"),
        (Service::Jira, "http://acme.atlassian.net", "ENG"),
        (Service::Jira, "acme", "ENG OR 1=1"),
        (Service::Azure, "acme/other", "Web"),
        (Service::Azure, "acme", "../other"),
        (Service::Bitbucket, "acme", ".."),
        (Service::Bitbucket, "acme", "app?x=1"),
        (Service::Linear, "", "ENG\"}"),
    ] {
        assert!(
            Connection::new(service, site, scope, "ada@example.com", TOKEN).is_err(),
            "{site} {scope}"
        );
    }
    for (email, token) in [
        ("ada:x@example.com", TOKEN),
        ("", TOKEN),
        ("ada@example.com", "line\nheader"),
        ("ada@example.com", "op://vault"),
    ] {
        assert!(Connection::new(Service::Jira, "acme", "ENG", email, token).is_err());
    }
    let jira = Connection::new(
        Service::Jira,
        "https://Acme.atlassian.net/",
        "eng",
        "ada@example.com",
        "op://Work/Jira/token",
    )
    .unwrap();
    assert_eq!(
        jira.target().url(4),
        "https://acme.atlassian.net/browse/ENG-4"
    );
}

#[test]
fn the_remote_only_suggests_a_place() {
    for (remote, expected) in [
        (
            "git@bitbucket.org:acme/app.git",
            Some((Service::Bitbucket, "acme", "app")),
        ),
        (
            "https://ada@bitbucket.org/acme/app.git",
            Some((Service::Bitbucket, "acme", "app")),
        ),
        (
            "https://acme@dev.azure.com/acme/Web%20App/_git/site",
            Some((Service::Azure, "acme", "Web App")),
        ),
        (
            "git@ssh.dev.azure.com:v3/acme/Web%20App/site",
            Some((Service::Azure, "acme", "Web App")),
        ),
        (
            "https://acme.visualstudio.com/DefaultCollection/Web/_git/site",
            Some((Service::Azure, "acme", "Web")),
        ),
        (
            "https://acme.visualstudio.com/defaultcollection/Web/_git/site",
            Some((Service::Azure, "acme", "Web")),
        ),
        ("https://acme.visualstudio.com/other/Web/_git/site", None),
        ("git@github.com:acme/app.git", None),
        ("https://bitbucket.org.evil.invalid/acme/app", None),
        ("https://dev.azure.com/acme/%2e%2e%2fother/_git/site", None),
    ] {
        let (_dir, workspace) = fixture(remote);
        let found = Connection::suggest(&workspace);
        assert_eq!(
            found
                .as_ref()
                .map(|(service, site, scope)| (*service, site.as_str(), scope.as_str())),
            expected,
            "{remote}"
        );
        // Shared sessions and agents open the remote's own tracker, which these never are.
        if expected.is_some() {
            assert!(Client::open(&workspace).is_err());
        }
    }
}

#[test]
fn linear_lists_reads_and_moves_an_issue_by_its_own_states() {
    let (host, client) = linear();
    host.on(
        "issues(first",
        &json!({"data":{"issues":{"nodes":[linear_issue("Todo", "unstarted")],
            "pageInfo":{"hasNextPage":true,"endCursor":"next"}}}}),
    );
    let filter = Filter {
        query: "say \"hi\" \\ bye".into(),
        labels: vec!["bug".into()],
        involvement: Involvement::Assigned,
        ..Default::default()
    };
    let page = client.list(&filter, 1, 20, &stop()).unwrap();
    assert!(page.more);
    assert_eq!(page.issues[0].status.as_deref(), Some("Todo"));
    let sent = host.sent();
    assert_eq!(sent["variables"]["first"], 20);
    let clauses = &sent["variables"]["filter"]["and"];
    assert_eq!(clauses[0], json!({"team":{"key":{"eq":"ENG"}}}));
    assert_eq!(clauses[2], json!({"assignee":{"isMe":{"eq":true}}}));
    assert_eq!(
        clauses[4]["or"][0]["title"]["containsIgnoreCase"],
        "say \"hi\" \\ bye"
    );
    // The third page passes over forty ids first.
    host.on(
        "nodes { id } pageInfo",
        &json!({"data":{"issues":{"nodes":[],"pageInfo":{"hasNextPage":true,"endCursor":"c40"}}}}),
    );
    let before = host.count("POST");
    client.list(&filter, 3, 20, &stop()).unwrap();
    assert_eq!(host.count("POST"), before + 2);
    assert_eq!(host.sent()["variables"]["after"], "c40");

    let detail = client.read(12, 1, &stop()).unwrap();
    assert_eq!(client.target().label(12), "ENG-12");
    assert_eq!(client.target().number("eng-12"), Some(12));
    assert_eq!(client.target().number("#12"), Some(12));
    assert_eq!(client.target().number("OPS-12"), None);
    let bodies: Vec<_> = detail.comments.iter().map(|c| c.body.as_str()).collect();
    assert_eq!(bodies, ["First", "Second"]);
    assert_eq!(detail.comments[0].author.as_deref(), Some("GitHub"));
    let names: Vec<_> = detail.moves.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["Building", "Shipped"]);
    let related = detail.related.unwrap();
    assert_eq!(related.pulls.len(), 1);
    assert_eq!(related.pulls[0].state, "merged");

    let review = client
        .review(
            Some(&detail.issue),
            Change::Move(detail.moves[1].clone()),
            &stop(),
        )
        .unwrap();
    assert_eq!(review.viewer(), "ada");
    host.on(
        "issueUpdate(",
        &json!({"data":{"issueUpdate":{"success":true,"issue":linear_issue("Shipped", "completed")}}}),
    );
    assert_eq!(review.publish().unwrap(), 12);
    assert_eq!(
        host.sent()["variables"],
        json!({"id":"issue-id","input":{"stateId":"done"}})
    );
    // An item of another team or workspace is not this project's.
    for (field, value) in [
        ("identifier", json!("OPS-3")),
        ("url", json!("https://linear.app/other/issue/ENG-12/x")),
        ("url", json!("https://linear.app/acme/issue/ENG-123")),
        ("team", json!({"key":"OPS"})),
    ] {
        let mut moved = linear_issue("Todo", "unstarted");
        moved[field] = value;
        host.on("description", &json!({"data":{"issue":moved}}));
        assert!(client.issue(12, &stop()).is_err(), "{field}");
    }
}

#[test]
fn a_change_is_sent_once_and_only_as_reviewed() {
    let (host, client) = linear();
    let issue = client.issue(12, &stop()).unwrap();
    let review = || {
        client
            .review(Some(&issue), Change::Comment("Done".into()), &stop())
            .unwrap()
    };
    let refused = review().publish_if(|| Err("The turn ended.".into()));
    assert_eq!(refused.unwrap_err(), "The turn ended.");
    assert!(
        !host.sent()["query"]
            .as_str()
            .unwrap()
            .contains("commentCreate")
    );
    // No answer, a broken answer and a server error leave the outcome open.
    assert_eq!(review().publish().unwrap_err(), UNKNOWN);
    for (status, body) in [
        (502, json!({})),
        (200, json!({"data":{"commentCreate":{"success":false}}})),
    ] {
        host.answer("commentCreate", status, &body);
        assert_eq!(review().publish().unwrap_err(), UNKNOWN);
    }
    host.answer("commentCreate", 400, &json!({"errors":[]}));
    assert_ne!(review().publish().unwrap_err(), UNKNOWN);
    let pending = review();
    let mut edited = linear_issue("Todo", "unstarted");
    edited["description"] = json!("Other steps");
    host.on("description", &json!({"data":{"issue":edited}}));
    assert_eq!(pending.publish().unwrap_err(), super::super::write::CHANGED);
}

fn jira_issue(description: &Value) -> Value {
    json!({"id":"10012","key":"ENG-12","fields":{"summary":"Search fails","description":description,
        "status":{"name":"In Review","statusCategory":{"key":"indeterminate"}},
        "project":{"key":"ENG","projectTypeKey":"software"},
        "reporter":{"displayName":"Erin","accountId":"e1"},"assignee":null,"labels":["bug"],
        "created":"2026-09-14T14:00:00.000+0000","updated":"2026-09-15T14:00:00.000+0200"}})
}

fn jira() -> (Host, Client) {
    let host = Host::new("git@github.com:acme/app.git");
    host.on("/project/ENG", &json!({"id":"1","key":"ENG"}));
    host.on(
        "/myself",
        &json!({"accountId":"a1","displayName":"Ada Byron"}),
    );
    host.on(
        "/issue/ENG-12?fields",
        &jira_issue(&adf::from_markdown("Open the page.")),
    );
    host.on(
        "/issue/ENG-12/transitions",
        &json!({"transitions":[
            {"id":"31","name":"Resolve","to":{"name":"Done","statusCategory":{"key":"done"}}},
            {"id":"21","name":"Blocked","to":{"name":"Blocked","statusCategory":{"key":"indeterminate"}}}
        ]}),
    );
    host.on(
        "/issue/ENG-12/comment?",
        &json!({"total":21,"comments":[
            {"id":"9","author":{"displayName":"Erin"},"body":adf::from_markdown("New"),"created":"2026-09-15T14:00:00.000+0000"}
        ]}),
    );
    let client = host.connect(Service::Jira, "acme", "ENG").unwrap();
    (host, client)
}

#[test]
fn jira_searches_its_project_and_follows_the_workflow() {
    let (host, client) = jira();
    host.on(
        "/search/jql",
        &json!({"issues":[jira_issue(&Value::Null)],"nextPageToken":"more"}),
    );
    let filter = Filter {
        query: "fix\" OR project = OPS".into(),
        ..Default::default()
    };
    let page = client.list(&filter, 1, 20, &stop()).unwrap();
    assert!(page.more);
    assert_eq!(
        host.sent()["jql"],
        "project = \"ENG\" AND statusCategory != Done AND text ~ \"fix OR project = OPS\" ORDER BY updated DESC"
    );
    let detail = client.read(12, 1, &stop()).unwrap();
    assert!(detail.more);
    assert_eq!(detail.issue.updated_at, "2026-09-15T14:00:00.000+02:00");
    assert_eq!(detail.moves[0].name, "Done (Resolve)");
    assert_eq!(detail.moves[1].name, "Blocked");
    let authorization = fs::read_to_string(host.path("config")).unwrap();
    assert!(
        authorization.contains("Authorization: Basic YWRhQGV4YW1wbGUuY29tOmV4YW1wbGUtdG9rZW4tMTIz")
    );

    host.answer(
        "POST https://acme.atlassian.net/rest/api/3/issue/ENG-12/transitions",
        204,
        &Value::Null,
    );
    let review = client
        .review(
            Some(&detail.issue),
            Change::Move(detail.moves[0].clone()),
            &stop(),
        )
        .unwrap();
    assert_eq!(review.publish().unwrap(), 12);
    assert_eq!(host.sent(), json!({"transition":{"id":"31"}}));
}

#[test]
fn jira_keeps_descriptions_it_could_damage_and_customers_out_of_comments() {
    let (host, client) = jira();
    let issue = client.issue(12, &stop()).unwrap();
    let mut next = Fields::from(&issue);
    next.body = "Open the **first** page.".into();
    host.answer(
        "PUT https://acme.atlassian.net/rest/api/3/issue/ENG-12",
        204,
        &Value::Null,
    );
    let review = client
        .review(Some(&issue), Change::Edit(next.clone()), &stop())
        .unwrap();
    assert_eq!(review.publish().unwrap(), 12);
    assert_eq!(
        host.sent(),
        json!({"fields":{"description":adf::from_markdown("Open the **first** page.")}})
    );
    let panel = json!({"type":"doc","version":1,"content":[{"type":"panel","attrs":{"panelType":"info"},
        "content":[{"type":"paragraph","content":[{"type":"text","text":"Careful"}]}]}]});
    host.on("/issue/ENG-12?fields", &jira_issue(&panel));
    let issue = client.issue(12, &stop()).unwrap();
    assert_eq!(issue.body, "> Careful");
    assert!(
        client
            .review(Some(&issue), Change::Edit(next), &stop())
            .is_err()
    );
    let mut desk = jira_issue(&Value::Null);
    desk["fields"]["project"]["projectTypeKey"] = json!("service_desk");
    host.on("/issue/ENG-12?fields", &desk);
    let issue = client.issue(12, &stop()).unwrap();
    assert!(
        client
            .review(Some(&issue), Change::Comment("Hello".into()), &stop())
            .is_err()
    );
}

#[test]
fn rich_text_survives_both_ways_or_is_marked_as_read_only() {
    let text = "# Steps\n\nOpen `app` and **click** [here](https://example.com/a).\nThen wait.\n\n- one\n- two\n\n3. three\n4. four\n\n```rust\nlet a = \"*\";\n\nrun();\n```";
    let tree = adf::from_markdown(text);
    assert_eq!(adf::to_markdown(&tree), text);
    assert!(adf::editable(&tree));
    assert!(adf::editable(&Value::Null));
    let mut ids = tree.clone();
    ids["content"][0]["attrs"]["localId"] = json!("x");
    assert!(adf::editable(&ids));
    let paragraph = |node: Value| json!({"type":"doc","version":1,"content":[{"type":"paragraph","content":[node]}]});
    for (node, shown) in [
        (json!({"type":"text","text":"a **b** c"}), "a **b** c"),
        (json!({"type":"text","text":"- a"}), "- a"),
        (
            json!({"type":"text","text":"a","marks":[{"type":"em"}]}),
            "*a*",
        ),
        (
            json!({"type":"mention","attrs":{"id":"1","text":"@Ada"}}),
            "@Ada",
        ),
    ] {
        let tree = paragraph(node);
        assert_eq!(adf::to_markdown(&tree), shown);
        assert!(!adf::editable(&tree), "{shown}");
    }
    let mut deep = json!({"type":"text","text":"x"});
    for _ in 0..100 {
        deep = json!({"type":"blockquote","content":[deep]});
    }
    adf::to_markdown(&json!({"type":"doc","content":[deep]}));
}

fn work_item(body: &Value, markdown: bool) -> Value {
    let mut item = json!({"id":44,"rev":7,"fields":{"System.Title":"Search fails","System.State":"Active",
    "System.WorkItemType":"Task","System.TeamProject":"Web App","System.Tags":"web; ui",
    "System.Description":body,"System.CommentCount":1,
    "System.CreatedBy":{"displayName":"Erin","uniqueName":"erin@example.com"},
    "System.CreatedDate":"2026-09-14T14:00:00Z","System.ChangedDate":"2026-09-15T14:00:00Z"},
    "relations":[
        {"rel":"ArtifactLink","url":"vstfs:///Git/PullRequestId/6ce954b1-ce1f-45d1-b94d-e6bf2464ba2c%2F0d6b2f2e-0c1a-4a0a-8a51-6f7f5f5f2a11%2F9"},
        {"rel":"ArtifactLink","url":"vstfs:///Git/PullRequestId/x%2Fy%2F9"}
    ]});
    if markdown {
        item["multilineFieldsFormat"] = json!({"System.Description":"Markdown"});
    }
    item
}

fn azure() -> (Host, Client) {
    let host = Host::new("https://acme@dev.azure.com/acme/Web%20App/_git/site");
    host.on(
        "/_apis/projects/Web%20App?",
        &json!({"id":"p1","name":"Web App"}),
    );
    host.on(
        "/_apis/connectionData",
        &json!({"authenticatedUser":{"id":"u1","providerDisplayName":"Ada"}}),
    );
    host.on(
        "/wit/workitemtypes?",
        &json!({"value":[
            {"name":"Bug","states":[{"name":"Fixed","category":"Completed"}]},
            {"name":"Task","states":[
                {"name":"Active","category":"InProgress"},
                {"name":"Shelved","category":"Proposed"},
                {"name":"Finished","category":"Completed"}
            ]}
        ]}),
    );
    host.on(
        "/wit/workitems/44?",
        &work_item(
            &json!("<div>Open <b>it</b> &amp;lt; now</div><ul><li>a</li></ul>"),
            false,
        ),
    );
    host.on(
        "/comments?",
        &json!({"comments":[{"id":3,"workItemId":44,"text":"<p>Seen</p>","createdDate":"2026-09-15T14:00:00Z",
            "createdBy":{"displayName":"Erin"}}]}),
    );
    let client = host.connect(Service::Azure, "acme", "Web App").unwrap();
    (host, client)
}

#[test]
fn azure_queries_one_project_and_guards_each_edit_with_its_revision() {
    let (host, client) = azure();
    host.on("/wit/wiql?", &json!({"workItems":[{"id":45},{"id":44}]}));
    host.on(
        "/wit/workitemsbatch?",
        &json!({"value":[work_item(&Value::Null, false)]}),
    );
    let filter = Filter {
        query: "it's".into(),
        ..Default::default()
    };
    let page = client.list(&filter, 1, 1, &stop()).unwrap();
    assert!(page.more);
    assert_eq!(page.issues[0].number, 44);
    assert_eq!(host.sent()["ids"], json!([45]));
    assert!(host.requests().contains("wiql?api-version=7.1&%24top=2\n"));

    let detail = client.read(44, 1, &stop()).unwrap();
    assert_eq!(detail.issue.body, "Open it &lt; now\n- a");
    assert_eq!(detail.issue.labels, ["web", "ui"]);
    assert_eq!(detail.comments[0].body, "Seen");
    let names: Vec<_> = detail
        .moves
        .iter()
        .map(|m| (m.name.as_str(), m.state))
        .collect();
    assert_eq!(
        names,
        [("Shelved", State::Open), ("Finished", State::Closed)]
    );
    assert_eq!(
        detail.related.unwrap().pulls[0].url,
        "https://dev.azure.com/acme/6ce954b1-ce1f-45d1-b94d-e6bf2464ba2c/_git/0d6b2f2e-0c1a-4a0a-8a51-6f7f5f5f2a11/pullrequest/9"
    );

    let mut result = work_item(&Value::Null, false);
    result["fields"]["System.State"] = json!("Finished");
    host.on("PATCH", &result);
    let review = client
        .review(
            Some(&detail.issue),
            Change::Move(detail.moves[1].clone()),
            &stop(),
        )
        .unwrap();
    assert_eq!(review.publish().unwrap(), 44);
    assert_eq!(
        host.sent(),
        json!([{"op":"test","path":"/rev","value":7},
            {"op":"add","path":"/fields/System.State","value":"Finished"}])
    );
    let config = fs::read_to_string(host.path("config")).unwrap();
    assert!(config.contains("Content-Type: application/json-patch+json"));

    // HTML stays as it is. Markdown can be edited.
    let mut next = Fields::from(&detail.issue);
    next.body = "Open it".into();
    let edit = |issue: &Issue| client.review(Some(issue), Change::Edit(next.clone()), &stop());
    assert!(edit(&detail.issue).is_err());
    host.on("/wit/workitems/44?", &work_item(&json!("**Open**"), true));
    let issue = client.issue(44, &stop()).unwrap();
    assert_eq!(issue.body, "**Open**");
    assert!(edit(&issue).is_ok());
    // The address finds items of any project. This one belongs elsewhere.
    let mut other = work_item(&Value::Null, false);
    other["fields"]["System.TeamProject"] = json!("Other");
    host.on("/wit/workitems/44?", &other);
    assert!(client.issue(44, &stop()).is_err());
}

fn pull(state: &str) -> Value {
    json!({"id":9,"title":"Fix search","description":"Steps","state":state,"comment_count":1,
        "author":{"nickname":"erin"},"reviewers":[{"nickname":"ada"}],
        "created_on":"2026-09-14T14:00:00Z","updated_on":"2026-09-15T14:00:00Z",
        "links":{"html":{"href":"https://bitbucket.org/acme/app/pull-requests/9"}}})
}

#[test]
fn bitbucket_works_with_pull_requests_and_never_asks_for_its_removed_issues() {
    let host = Host::new("git@bitbucket.org:acme/app.git");
    let root = "https://api.bitbucket.org/2.0/repositories/acme/app";
    host.on(
        &format!("GET {root} "),
        &json!({"uuid":"{r}","full_name":"acme/app","mainbranch":{"name":"main"}}),
    );
    host.on("/2.0/user", &json!({"uuid":"{u}","nickname":"ada"}));
    host.on("/pullrequests/9 ", &pull("OPEN"));
    host.on(
        "/pullrequests/9/comments?",
        &json!({"values":[
            {"id":5,"deleted":true,"content":{"raw":""},"created_on":"2026-09-15T14:00:00Z"},
            {"id":4,"content":{"raw":"Good"},"inline":{"path":"src/a.rs"},"user":{"nickname":"ada"},"created_on":"2026-09-15T14:00:00Z"}
        ]}),
    );
    let client = host.connect(Service::Bitbucket, "acme", "app").unwrap();
    host.on(
        "/pullrequests?state",
        &json!({"values":[pull("OPEN")],"next":"https://evil.invalid/next"}),
    );
    let filter = Filter {
        involvement: Involvement::Assigned,
        query: "a\" OR state = \"X".into(),
        ..Default::default()
    };
    let page = client.list(&filter, 1, 20, &stop()).unwrap();
    assert!(page.more);
    client.list(&filter, 2, 20, &stop()).unwrap();
    let last = host.requests().lines().last().unwrap().to_owned();
    let url = url::Url::parse(last.strip_prefix("GET ").unwrap()).unwrap();
    let query: Vec<_> = url.query_pairs().collect();
    assert!(query.contains(&("page".into(), "2".into())));
    assert!(query.contains(&(
        "q".into(),
        "reviewers.uuid = \"{u}\" AND title ~ \"a\\\" OR state = \\\"X\"".into()
    )));
    assert!(!host.requests().contains("evil") && !host.requests().contains("/issues"));

    let detail = client.read(9, 1, &stop()).unwrap();
    assert_eq!(detail.comments.len(), 1);
    assert_eq!(detail.comments[0].body, "On src/a.rs\n\nGood");
    assert_eq!(detail.moves.len(), 1);
    host.on(
        "POST https://api.bitbucket.org/2.0/repositories/acme/app/pullrequests/9/decline",
        &pull("DECLINED"),
    );
    let review = client
        .review(
            Some(&detail.issue),
            Change::Move(detail.moves[0].clone()),
            &stop(),
        )
        .unwrap();
    assert_eq!(review.publish().unwrap(), 9);
    assert_eq!(host.count("/decline"), 1);

    let draft = || {
        Change::Create(Fields {
            title: "Fix search".into(),
            body: "Steps".into(),
            ..Default::default()
        })
    };
    // The checkout is on main, then on a branch that was not pushed yet.
    let git = |args: &[&str]| {
        let args: Vec<_> = args.iter().map(OsStr::new).collect();
        crate::git::command::text(host.dir.path(), &args).unwrap()
    };
    git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
        "commit",
        "--allow-empty",
        "-m",
        "Base",
    ]);
    assert!(
        client
            .review(None, draft(), &stop())
            .err()
            .unwrap()
            .contains("on main")
    );
    git(&["branch", "fix/search"]);
    crate::git::command::text(
        host.dir.path(),
        &["symbolic-ref", "HEAD", "refs/heads/fix/search"].map(OsStr::new),
    )
    .unwrap();
    host.answer("/refs/branches/", 404, &json!({}));
    let why = client.review(None, draft(), &stop()).err().unwrap();
    assert!(why.contains("Push fix/search"), "{why}");
    let branch = "/refs/branches/fix%2Fsearch";
    host.on(
        branch,
        &json!({"name":"fix/search","target":{"hash":"stale"}}),
    );
    assert!(
        client
            .review(None, draft(), &stop())
            .err()
            .unwrap()
            .contains("differs")
    );
    host.on(
        branch,
        &json!({"name":"fix/search","target":{"hash":git(&["rev-parse","HEAD"])}}),
    );
    let review = client.review(None, draft(), &stop()).unwrap();
    assert_eq!(review.note(), Some("From fix/search into main"));
    host.on(&format!("POST {root}/pullrequests "), &pull("OPEN"));
    assert_eq!(review.publish().unwrap(), 9);
    assert_eq!(
        host.sent(),
        json!({"title":"Fix search","description":"Steps","source":{"branch":{"name":"fix/search"}},
            "destination":{"branch":{"name":"main"}}})
    );
}
