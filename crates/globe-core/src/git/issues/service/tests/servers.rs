//! Trackers on the user's own server. Their address comes only from what the user typed, their
//! token goes nowhere else, and their requests and answers keep shapes of their own.
use super::*;

const JIRA: &str = "https://jira.example.com:8443/jira/rest/api/2/";
const AZURE: &str = "https://devops.example.com/tfs/Default%20Collection/";
const BITBUCKET: &str = "https://bitbucket.example.com/rest/api/1.0/projects/PROJ/repos/app";
const SEPTEMBER_14: i64 = 1_789_394_400_000;
const SEPTEMBER_15: i64 = 1_789_480_800_000;

/// Every request went to this address, and none followed a link from an answer.
fn only_to(host: &Host, base: &str) {
    let requests = host.requests();
    assert!(!requests.contains("evil"), "{requests}");
    for line in requests.lines() {
        let (_, url) = line.split_once(' ').unwrap();
        assert!(url.starts_with(base), "{line}");
    }
}

fn config(host: &Host) -> String {
    fs::read_to_string(host.path("config")).unwrap()
}

/// Neither a proxy nor its login from the environment reaches a server.
fn direct(host: &Host) {
    let config = config(host);
    assert!(config.contains("proto = \"=https\"\nmax-redirs = 0\n"));
    assert!(config.contains("noproxy = \"*\"\n"));
    assert!(!config.contains("insecure") && !config.contains("location"));
    let environment = fs::read_to_string(host.path("environment")).unwrap();
    assert!(
        !environment.to_ascii_lowercase().contains("proxy="),
        "{environment}"
    );
}

#[test]
fn a_server_address_is_typed_in_and_reached_only_over_https() {
    for (service, site, scope, url, label) in [
        (
            Service::JiraDataCenter,
            "https://Jira.Example.com:443/",
            "eng",
            "https://jira.example.com/browse/ENG-4",
            "ENG-4",
        ),
        (
            Service::JiraDataCenter,
            "jira.example.com:8443/jira",
            "ENG",
            "https://jira.example.com:8443/jira/browse/ENG-4",
            "ENG-4",
        ),
        (
            Service::AzureServer,
            "https://devops.example.com/tfs/Default Collection/",
            "Web App",
            "https://devops.example.com/tfs/Default%20Collection/Web%20App/_workitems/edit/4",
            "#4",
        ),
        (
            Service::BitbucketDataCenter,
            "https://10.0.0.5/bitbucket",
            "proj/App",
            "https://10.0.0.5/bitbucket/projects/PROJ/repos/app/pull-requests/4",
            "#4",
        ),
        (
            Service::BitbucketDataCenter,
            "https://[fd00::5]:7990",
            "PROJ/app",
            "https://[fd00::5]:7990/projects/PROJ/repos/app/pull-requests/4",
            "#4",
        ),
    ] {
        let connection = Connection::new(service, site, scope, "ada@example.com", TOKEN).unwrap();
        let target = connection.target();
        assert_eq!(target.url(4), url, "{site}");
        let linked = service.server_item(&target.repository, url).unwrap();
        assert_eq!(linked.url, url);
        assert_eq!(linked.number, 4);
        assert_eq!(linked.scope, target.repository);
        for other in [
            url.replacen("https://", "https://token@", 1),
            url.replace("/browse/", "/elsewhere/"),
            url.replace("/_workitems/", "/elsewhere/"),
            url.replace("/pull-requests/", "/elsewhere/"),
            format!("{url}/more"),
            format!("{url}0/../4"),
        ] {
            if other != url {
                assert!(
                    service.server_item(&target.repository, &other).is_none(),
                    "{other}"
                );
            }
        }
        assert_eq!(target.label(4), label);
        assert_eq!(target.number(label), Some(4));
        // A saved address reads back as itself.
        let again = Connection::new(service, connection.site(), connection.scope(), "", TOKEN);
        assert_eq!(again.unwrap().target(), target);
        assert!(connection.email().is_empty());
    }
    for site in [
        "",
        "http://jira.example.com",
        "ftp://jira.example.com",
        "https://ada@jira.example.com",
        "https://ada:secret@jira.example.com",
        "https://jira.example.com/?next=https://evil.invalid",
        "https://jira.example.com/?",
        "https://jira.example.com/#top",
        "https://jira.example.com//jira",
        "https://jira.example.com/a%2Fb",
        "https://jira.example.com/a%00b",
        "https://jira.example.com/\njira",
        "https://jira.example.com.",
        "jira example.com",
        // A cloud service takes other requests and tokens.
        "https://acme.atlassian.net",
        "https://jira.acme.atlassian.net/jira",
        "https://dev.azure.com/acme",
        "https://acme.visualstudio.com",
        "https://bitbucket.org",
        "https://api.bitbucket.org",
    ] {
        for service in Service::SERVERS {
            let scope = if service == Service::BitbucketDataCenter {
                "PROJ/app"
            } else {
                "ENG"
            };
            assert!(
                Connection::new(service, site, scope, "", TOKEN).is_err(),
                "{service:?} {site}"
            );
        }
    }
    for (service, scope) in [
        (Service::JiraDataCenter, "ENG OR 1=1"),
        (Service::AzureServer, "Web/App"),
        (Service::BitbucketDataCenter, "PROJ"),
        (Service::BitbucketDataCenter, "PROJ/app/other"),
        (Service::BitbucketDataCenter, "~ada/app"),
        (Service::BitbucketDataCenter, "1PROJ/app"),
        (Service::BitbucketDataCenter, "PROJ/.."),
    ] {
        assert!(
            Connection::new(service, "https://server.example.com", scope, "", TOKEN).is_err(),
            "{scope}"
        );
    }
}

#[test]
fn a_server_is_never_taken_from_the_repository_or_a_pasted_link() {
    for remote in [
        "https://bitbucket.example.com/scm/proj/app.git",
        "ssh://git@bitbucket.example.com:7999/proj/app.git",
        "https://devops.example.com/tfs/DefaultCollection/Web/_git/site",
        "https://devops.example.com/DefaultCollection/Web/_git/site",
        "https://jira.example.com/scm/ENG/app.git",
    ] {
        let (_dir, workspace) = fixture(remote);
        assert_eq!(Connection::suggest(&workspace), None, "{remote}");
    }
    for link in [
        "https://jira.example.com/browse/ENG-12",
        "https://devops.example.com/tfs/DefaultCollection/Web/_workitems/edit/44",
        "https://bitbucket.example.com/projects/PROJ/repos/app/pull-requests/9",
    ] {
        let url = url::Url::parse(link).unwrap();
        assert!(super::super::work_item(&url).is_none(), "{link}");
    }
}

fn jira_issue(description: &Value) -> Value {
    json!({"id":"10012","key":"ENG-12","self":"https://evil.invalid/rest/api/2/issue/10012",
        "fields":{"summary":"Search fails","description":description,
        "status":{"name":"In Review","statusCategory":{"key":"indeterminate"}},
        "project":{"key":"ENG","projectTypeKey":"software"},
        "reporter":{"name":"erin","key":"JIRAUSER10001","displayName":"Erin"},
        "assignee":null,"labels":["bug"],
        "created":"2026-09-14T14:00:00.000+0000","updated":"2026-09-15T14:00:00.000+0200"}})
}

fn jira() -> (Host, Client) {
    let host = Host::new("git@github.com:acme/app.git");
    host.on(
        "/rest/api/2/project/ENG",
        &json!({"id":"10000","key":"ENG","self":"https://evil.invalid/"}),
    );
    host.on(
        "/rest/api/2/myself",
        &json!({"key":"JIRAUSER10000","name":"ada","displayName":"Ada Byron"}),
    );
    host.on(
        "/rest/api/2/issue/ENG-12?fields",
        &jira_issue(&json!("h1. Steps\n* Open the *page*")),
    );
    host.on(
        "/rest/api/2/issue/ENG-12/transitions",
        &json!({"transitions":[
            {"id":"31","name":"Resolve","to":{"name":"Done","statusCategory":{"key":"done"}}}
        ]}),
    );
    host.on(
        "/rest/api/2/issue/ENG-12/comment?",
        &json!({"startAt":0,"maxResults":20,"total":1,"comments":[
            {"id":"9","author":{"name":"erin","displayName":"Erin"},"body":"Seen {{it}}",
                "created":"2026-09-15T14:00:00.000+0000"}
        ]}),
    );
    let client = host
        .connect(
            Service::JiraDataCenter,
            "https://Jira.Example.com:8443/jira/",
            "eng",
        )
        .unwrap();
    (host, client)
}

#[test]
fn jira_data_center_keeps_wiki_text_and_names_people_by_user_name() {
    let (host, client) = jira();
    assert!(config(&host).contains("header = \"Authorization: Bearer example-token-123\"\n"));
    direct(&host);
    let saved = fs::read_to_string(host.path("profile/issue-trackers.json")).unwrap();
    assert!(saved.contains("\"jira-data-center\"") && saved.contains("jira.example.com:8443/jira"));
    assert!(!saved.contains(TOKEN));

    host.on(
        "/rest/api/2/search",
        &json!({"startAt":0,"maxResults":20,"total":21,"issues":[jira_issue(&Value::Null)]}),
    );
    let filter = Filter {
        query: "fix\" OR project = OPS".into(),
        ..Default::default()
    };
    let page = client.list(&filter, 1, 20, &stop()).unwrap();
    assert!(page.more);
    assert_eq!(
        page.issues[0].url,
        "https://jira.example.com:8443/jira/browse/ENG-12"
    );
    let sent = host.sent();
    assert_eq!(sent["startAt"], 0);
    assert_eq!(
        sent["jql"],
        "project = \"ENG\" AND statusCategory != Done AND text ~ \"fix OR project = OPS\" ORDER BY updated DESC"
    );
    // An answer for another offset is not this page.
    assert!(client.list(&filter, 2, 20, &stop()).is_err());
    assert_eq!(host.sent()["startAt"], 20);

    let detail = client.read(12, 1, &stop()).unwrap();
    assert_eq!(detail.issue.body, "h1. Steps\n* Open the *page*");
    assert_eq!(detail.issue.author.as_deref(), Some("Erin"));
    assert_eq!(detail.comments[0].body, "Seen {{it}}");
    assert_eq!(detail.moves[0].name, "Done (Resolve)");

    host.on(
        "POST https://jira.example.com:8443/jira/rest/api/2/issue/ENG-12/comment",
        &json!({"id":"10","body":"Thanks"}),
    );
    let review = client
        .review(
            Some(&detail.issue),
            Change::Comment("Thanks".into()),
            &stop(),
        )
        .unwrap();
    assert_eq!(
        review.note(),
        Some("Jira Data Center reads the text as wiki markup.")
    );
    assert_eq!(review.publish().unwrap(), 12);
    assert_eq!(host.sent(), json!({"body":"Thanks"}));

    host.on(
        "/rest/api/2/user/assignable/search",
        &json!([{"name":"ada","key":"JIRAUSER10000","displayName":"Ada Byron"},
            {"name":"adam","key":"JIRAUSER10002","displayName":"Adam"}]),
    );
    host.answer(
        "PUT https://jira.example.com:8443/jira/rest/api/2/issue/ENG-12",
        204,
        &Value::Null,
    );
    let mut next = Fields::from(&detail.issue);
    next.body = "h2. New {code}x{code}".into();
    next.assignees = vec!["Ada Byron".into()];
    let review = client
        .review(Some(&detail.issue), Change::Edit(next), &stop())
        .unwrap();
    assert!(
        host.requests()
            .contains("assignable/search?project=ENG&username=Ada+Byron&")
    );
    assert_eq!(review.publish().unwrap(), 12);
    assert_eq!(
        host.sent(),
        json!({"fields":{"description":"h2. New {code}x{code}","assignee":{"name":"ada"}}})
    );

    host.on(
        "/rest/api/2/issue/createmeta/ENG/issuetypes",
        &json!({"startAt":0,"maxResults":100,"total":2,"isLast":true,"values":[
            {"id":"5","name":"Sub-task","subtask":true},{"id":"3","name":"Task","subtask":false}
        ]}),
    );
    host.on(
        "POST https://jira.example.com:8443/jira/rest/api/2/issue ",
        &json!({"id":"10013","key":"ENG-13","self":"https://evil.invalid/"}),
    );
    let review = client
        .review(
            None,
            Change::Create(Fields {
                title: "Crash".into(),
                body: "*Steps*".into(),
                ..Default::default()
            }),
            &stop(),
        )
        .unwrap();
    assert_eq!(
        review.note(),
        Some("Type: Task. Jira Data Center reads the text as wiki markup.")
    );
    assert_eq!(review.publish().unwrap(), 13);
    assert_eq!(
        host.sent(),
        json!({"fields":{"summary":"Crash","description":"*Steps*",
            "project":{"key":"ENG"},"issuetype":{"id":"3"}}})
    );
    only_to(&host, JIRA);
}

#[test]
fn a_server_token_stays_with_the_address_it_was_saved_for() {
    let (host, client) = jira();
    let profile = host.path("profile");
    let saved = profile.join("issue-trackers.json");
    let original: Value = serde_json::from_slice(&fs::read(&saved).unwrap()).unwrap();
    for (field, value) in [
        ("site", json!("jira.example.com:8443/other")),
        ("site", json!("jira.example.com:9443/jira")),
        ("site", json!("evil.example.com:8443/jira")),
        ("service", json!("azure-devops-server")),
    ] {
        let mut file = original.clone();
        for connection in file["projects"].as_object_mut().unwrap().values_mut() {
            connection[field] = value.clone();
        }
        fs::write(&saved, file.to_string()).unwrap();
        let before = host.requests();
        let client = Client::connected(&host.workspace, &profile, || Ok(host.path("curl")))
            .unwrap()
            .unwrap();
        let why = client.issue(12, &stop()).unwrap_err();
        assert!(why.contains("Connect this tracker again"), "{value}: {why}");
        assert_eq!(host.requests(), before, "{value}");
    }
    // A cloud service never takes a server's address.
    let mut file = original.clone();
    for connection in file["projects"].as_object_mut().unwrap().values_mut() {
        connection["service"] = json!("jira");
    }
    fs::write(&saved, file.to_string()).unwrap();
    assert!(Client::connected(&host.workspace, &profile, || Ok(host.path("curl"))).is_err());
    fs::write(&saved, original.to_string()).unwrap();
    assert!(client.issue(12, &stop()).is_ok());
}

#[test]
fn a_server_that_redirects_or_refuses_the_token_saves_nothing() {
    for (status, body) in [(302, json!({})), (401, json!({})), (200, json!([]))] {
        let host = Host::new("git@github.com:acme/app.git");
        host.on("/rest/api/2/project/ENG", &json!({"id":"1","key":"ENG"}));
        host.answer("/rest/api/2/myself", status, &body);
        assert!(
            host.connect(Service::JiraDataCenter, "jira.example.com", "ENG")
                .is_err()
        );
        assert_eq!(host.requests().lines().count(), 2);
        assert!(!host.path("profile/issue-trackers.json").exists());
    }
}

fn azure() -> (Host, Client) {
    let host = Host::new("https://devops.example.com/tfs/Default%20Collection/Web%20App/_git/site");
    host.on(
        "/_apis/projects/Web%20App?api-version=6.0",
        &json!({"id":"p1","name":"Web App"}),
    );
    host.on(
        "/_apis/connectionData?api-version=6.0-preview.1",
        &json!({"authenticatedUser":{"id":"u1","providerDisplayName":"Ada",
            "properties":{"Account":{"$value":"CORP\\ada"}}}}),
    );
    host.on(
        "/wit/workitemtypes?api-version=6.0",
        &json!({"value":[{"name":"Task","states":[
            {"name":"Active","category":"InProgress"},
            {"name":"Finished","category":"Completed"}
        ]}]}),
    );
    host.on(
        "/wit/workitems/44?api-version=6.0",
        &work_item(&json!("<div>Open <b>it</b></div>"), false),
    );
    host.on(
        "/comments?api-version=6.0-preview.3",
        &json!({"comments":[{"id":3,"workItemId":44,"text":"<p>Seen</p>",
            "createdDate":"2026-09-15T14:00:00Z","createdBy":{"displayName":"Erin"}}]}),
    );
    let client = host
        .connect(
            Service::AzureServer,
            "devops.example.com/tfs/Default Collection",
            "Web App",
        )
        .unwrap();
    (host, client)
}

#[test]
fn azure_devops_server_takes_its_own_api_version_and_keeps_html() {
    let (host, client) = azure();
    assert!(config(&host).contains("Authorization: Basic OmV4YW1wbGUtdG9rZW4tMTIz"));
    direct(&host);

    host.on(
        "/wit/wiql?api-version=6.0",
        &json!({"workItems":[{"id":44}]}),
    );
    host.on(
        "/wit/workitemsbatch?api-version=6.0",
        &json!({"value":[work_item(&Value::Null, false)]}),
    );
    let page = client.list(&Filter::default(), 1, 20, &stop()).unwrap();
    assert_eq!(page.issues[0].number, 44);
    assert_eq!(
        page.issues[0].url,
        "https://devops.example.com/tfs/Default%20Collection/Web%20App/_workitems/edit/44"
    );

    let detail = client.read(44, 1, &stop()).unwrap();
    assert_eq!(detail.issue.body, "Open it");
    assert_eq!(detail.comments[0].body, "Seen");
    assert_eq!(
        detail.related.unwrap().pulls[0].url,
        "https://devops.example.com/tfs/Default%20Collection/6ce954b1-ce1f-45d1-b94d-e6bf2464ba2c/_git/0d6b2f2e-0c1a-4a0a-8a51-6f7f5f5f2a11/pullrequest/9"
    );

    // Rich HTML stays as it is.
    let mut next = Fields::from(&detail.issue);
    next.body = "Line <1>\nTwo & more".into();
    let edit = |issue: &Issue| client.review(Some(issue), Change::Edit(next.clone()), &stop());
    let why = edit(&detail.issue).err().unwrap();
    assert!(why.contains("Edit it in Azure DevOps Server"), "{why}");

    // An empty description takes plain text, written as HTML, with no Markdown format.
    host.on(
        "/wit/workitems/44?api-version=6.0",
        &work_item(&Value::Null, false),
    );
    let issue = client.issue(44, &stop()).unwrap();
    host.on("PATCH", &work_item(&Value::Null, false));
    let review = edit(&issue).unwrap();
    assert_eq!(
        review.note(),
        Some("Azure DevOps Server keeps the text as HTML. Globe sends it as plain text.")
    );
    assert_eq!(review.publish().unwrap(), 44);
    let written = "Line &lt;1&gt;<br>Two &amp; more";
    assert_eq!(
        host.sent(),
        json!([{"op":"test","path":"/rev","value":7},
            {"op":"add","path":"/fields/System.Description","value":written}])
    );
    assert!(host.requests().contains("PATCH https://devops.example.com/tfs/Default%20Collection/Web%20App/_apis/wit/workitems/44?api-version=6.0\n"));

    // What Globe wrote reads back as the same text, and can be edited again.
    host.on(
        "/wit/workitems/44?api-version=6.0",
        &work_item(&json!(written), false),
    );
    let issue = client.issue(44, &stop()).unwrap();
    assert_eq!(issue.body, "Line <1>\nTwo & more");
    let mut again = Fields::from(&issue);
    again.body = "Line 2".into();
    assert!(
        client
            .review(Some(&issue), Change::Edit(again), &stop())
            .is_ok()
    );

    host.on(
        "POST https://devops.example.com/tfs/Default%20Collection/Web%20App/_apis/wit/workItems/44/comments",
        &json!({"id":5,"workItemId":44}),
    );
    let review = client
        .review(Some(&issue), Change::Comment("a < b\nc".into()), &stop())
        .unwrap();
    assert_eq!(review.publish().unwrap(), 44);
    assert_eq!(host.sent(), json!({"text":"a &lt; b<br>c"}));
    assert!(!host.requests().contains("format=markdown"));
    only_to(&host, AZURE);
}

fn pull(state: &str, id: u64, updated: i64) -> Value {
    json!({"id":id,"version":3,"title":"Fix search","description":"Steps","state":state,
        "open":state == "OPEN","createdDate":SEPTEMBER_14,"updatedDate":updated,
        "author":{"user":{"name":"erin","displayName":"Erin"},"role":"AUTHOR"},
        "reviewers":[{"user":{"name":"ada","displayName":"Ada"},"role":"REVIEWER","approved":false}],
        "properties":{"commentCount":1},
        "fromRef":{"id":"refs/heads/fix/search","repository":{"slug":"app","project":{"key":"PROJ"}}},
        "toRef":{"id":"refs/heads/main","repository":{"slug":"app","project":{"key":"PROJ"}}},
        "links":{"self":[{"href":"https://evil.invalid/projects/PROJ/repos/app/pull-requests/9"}]}})
}

fn bitbucket(remote: &str) -> (Host, Client) {
    let host = Host::new(remote);
    host.headers(&["X-AUSERID: 7", "X-AUSERNAME: ada"]);
    host.on(
        &format!("GET {BITBUCKET} "),
        &json!({"id":12,"slug":"app","project":{"key":"PROJ"},
            "links":{"clone":[{"href":"https://evil.invalid/scm/proj/app.git"}]}}),
    );
    host.on(
        "/pull-requests/9?withProperties=true",
        &pull("OPEN", 9, SEPTEMBER_15),
    );
    let client = host
        .connect(
            Service::BitbucketDataCenter,
            "https://bitbucket.example.com",
            "proj/app",
        )
        .unwrap();
    (host, client)
}

#[test]
fn bitbucket_data_center_needs_the_account_that_its_answers_name() {
    let host = Host::new("ssh://git@bitbucket.example.com:7999/proj/app.git");
    host.on(
        &format!("GET {BITBUCKET} "),
        &json!({"id":12,"slug":"app","project":{"key":"PROJ"}}),
    );
    let unnamed: [&[&str]; 3] = [
        &[],
        &["X-AUSERNAME: a\u{7}b"],
        &["X-AUSERNAME: ada", "X-AUSERNAME: eve"],
    ];
    for lines in unnamed {
        host.headers(lines);
        let why = host
            .connect(
                Service::BitbucketDataCenter,
                "bitbucket.example.com",
                "PROJ/app",
            )
            .unwrap_err();
        assert!(why.contains("did not name the account"), "{why}");
        assert!(!host.path("profile/issue-trackers.json").exists());
    }
    let (host, _) = bitbucket("ssh://git@bitbucket.example.com:7999/proj/app.git");
    let config = config(&host);
    assert!(config.contains("header = \"Authorization: Bearer example-token-123\"\n"));
    assert!(config.contains("dump-header = \"-\"\n"));
    direct(&host);
}

#[test]
fn bitbucket_data_center_lists_reads_and_changes_pull_requests_by_version() {
    let (host, client) = bitbucket("ssh://git@bitbucket.example.com:7999/proj/app.git");
    host.on(
        "/pull-requests?",
        &json!({"start":0,"limit":20,"isLastPage":false,"nextPageStart":20,
            "values":[pull("OPEN", 9, SEPTEMBER_15)]}),
    );
    let filter = Filter {
        involvement: Involvement::Assigned,
        query: "a&state=ALL".into(),
        ..Default::default()
    };
    let page = client.list(&filter, 1, 20, &stop()).unwrap();
    assert!(page.more);
    assert_eq!(page.issues[0].assignees, ["ada"]);
    assert_eq!(page.issues[0].updated_at, "2026-09-15T14:00:00Z");
    assert_eq!(
        page.issues[0].url,
        "https://bitbucket.example.com/projects/PROJ/repos/app/pull-requests/9"
    );
    let last = host.requests().lines().last().unwrap().to_owned();
    let url = url::Url::parse(last.strip_prefix("GET ").unwrap()).unwrap();
    let query: Vec<_> = url.query_pairs().collect();
    for pair in [
        ("username.1", "ada"),
        ("role.1", "REVIEWER"),
        ("filterText", "a&state=ALL"),
        ("order", "NEWEST"),
        ("state", "OPEN"),
        ("start", "0"),
        ("limit", "20"),
    ] {
        assert!(
            query.contains(&(pair.0.into(), pair.1.into())),
            "{pair:?} {last}"
        );
    }
    assert_eq!(query.iter().filter(|(k, _)| k == "state").count(), 1);

    // Merged and declined pull requests come from two lists, newest update first.
    host.on(
        "state=MERGED",
        &json!({"start":0,"isLastPage":true,"values":[pull("MERGED", 7, SEPTEMBER_14)]}),
    );
    host.on(
        "state=DECLINED",
        &json!({"start":0,"isLastPage":true,"values":[pull("DECLINED", 8, SEPTEMBER_15)]}),
    );
    let closed = Filter {
        state: Some(State::Closed),
        ..Default::default()
    };
    let page = client.list(&closed, 1, 20, &stop()).unwrap();
    let numbers: Vec<_> = page.issues.iter().map(|issue| issue.number).collect();
    assert_eq!(numbers, [8, 7]);
    assert!(!page.more);
    for refused in [
        Filter {
            sort: Sort::Created,
            ..Default::default()
        },
        Filter {
            labels: vec!["bug".into()],
            ..Default::default()
        },
    ] {
        assert!(client.list(&refused, 1, 20, &stop()).is_err());
    }

    let reply = json!({"id":2,"text":"Thanks","author":{"name":"erin"},"createdDate":SEPTEMBER_15});
    host.on(
        "/pull-requests/9/activities?",
        &json!({"start":0,"isLastPage":true,"values":[
            {"action":"COMMENTED","commentAction":"ADDED","commentAnchor":{"path":"src/a.rs"},
                "comment":{"id":1,"text":"Looks good","author":{"name":"ada"},
                    "createdDate":SEPTEMBER_14,"comments":[reply]}},
            {"action":"APPROVED","user":{"name":"ada"}},
            {"action":"COMMENTED","commentAction":"ADDED","comment":reply}
        ]}),
    );
    let detail = client.read(9, 1, &stop()).unwrap();
    let comments: Vec<_> = detail
        .comments
        .iter()
        .map(|c| (c.id.as_str(), c.body.as_str()))
        .collect();
    assert_eq!(
        comments,
        [("1", "On src/a.rs\n\nLooks good"), ("2", "Thanks")]
    );
    assert!(!detail.more);
    assert_eq!(detail.issue.created_at, "2026-09-14T14:00:00Z");
    assert_eq!(detail.issue.comment_count, 1);
    assert_eq!(detail.moves.len(), 1);

    host.on(
        &format!("POST {BITBUCKET}/pull-requests/9/decline?version=3"),
        &pull("DECLINED", 9, SEPTEMBER_15),
    );
    let review_decline = || {
        client
            .review(
                Some(&detail.issue),
                Change::Move(detail.moves[0].clone()),
                &stop(),
            )
            .unwrap()
    };
    let decline = review_decline();
    // Someone changed the pull request after the review.
    let mut changed = pull("OPEN", 9, SEPTEMBER_15);
    changed["version"] = json!(4);
    host.on("/pull-requests/9?withProperties=true", &changed);
    assert_eq!(
        decline.publish().unwrap_err(),
        super::super::super::write::CHANGED
    );
    assert_eq!(host.count("/decline"), 0);
    host.on(
        "/pull-requests/9?withProperties=true",
        &pull("OPEN", 9, SEPTEMBER_15),
    );
    // Publishing consumes the review, even when it catches a stale version.
    assert_eq!(review_decline().publish().unwrap(), 9);
    assert_eq!(host.sent(), json!({"version":3}));
    assert_eq!(host.count("/decline"), 1);

    let mut edited = pull("OPEN", 9, SEPTEMBER_15);
    edited["title"] = json!("Fix the search");
    host.on(&format!("PUT {BITBUCKET}/pull-requests/9 "), &edited);
    let mut next = Fields::from(&detail.issue);
    next.title = "Fix the search".into();
    let review = client
        .review(Some(&detail.issue), Change::Edit(next), &stop())
        .unwrap();
    assert_eq!(review.publish().unwrap(), 9);
    assert_eq!(
        host.sent(),
        json!({"version":3,"title":"Fix the search","description":"Steps",
            "reviewers":[{"user":{"name":"ada"}}]})
    );
    let mut next = Fields::from(&detail.issue);
    next.assignees = vec!["erin".into()];
    assert!(
        client
            .review(Some(&detail.issue), Change::Edit(next), &stop())
            .is_err()
    );

    host.on(
        &format!("POST {BITBUCKET}/pull-requests/9/comments"),
        &json!({"id":11,"version":0,"text":"Thanks"}),
    );
    let review = client
        .review(
            Some(&detail.issue),
            Change::Comment("Thanks".into()),
            &stop(),
        )
        .unwrap();
    assert_eq!(review.publish().unwrap(), 9);
    assert_eq!(host.sent(), json!({"text":"Thanks"}));
    only_to(&host, BITBUCKET);
}

#[test]
fn bitbucket_data_center_opens_a_pull_request_from_the_pushed_branch_of_this_checkout() {
    let draft = || {
        Change::Create(Fields {
            title: "Fix search".into(),
            body: "Steps".into(),
            ..Default::default()
        })
    };
    // A checkout of another repository on the same server.
    let (_other, client) = bitbucket("https://bitbucket.example.com/scm/proj/other.git");
    let why = client.review(None, draft(), &stop()).err().unwrap();
    assert!(why.contains("Open a checkout"), "{why}");

    let (host, client) = bitbucket("https://bitbucket.example.com/scm/proj/app.git");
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
    host.on(
        "/branches/default",
        &json!({"id":"refs/heads/main","displayId":"main","latestCommit":"abc"}),
    );
    let why = client.review(None, draft(), &stop()).err().unwrap();
    assert!(why.contains("on main"), "{why}");
    git(&["branch", "fix/search"]);
    git(&["symbolic-ref", "HEAD", "refs/heads/fix/search"]);
    let head = git(&["rev-parse", "HEAD"]);
    let branches = |values: Value| {
        host.on(
            "/branches?",
            &json!({"start":0,"isLastPage":true,"values":values}),
        )
    };
    branches(
        json!([{"id":"refs/heads/fix/search-old","displayId":"fix/search-old","latestCommit":head}]),
    );
    let why = client.review(None, draft(), &stop()).err().unwrap();
    assert!(why.contains("Push fix/search"), "{why}");
    assert!(
        host.requests()
            .contains("/branches?filterText=fix%2Fsearch&limit=100")
    );
    branches(
        json!([{"id":"refs/heads/fix/search","displayId":"fix/search","latestCommit":"stale"}]),
    );
    let why = client.review(None, draft(), &stop()).err().unwrap();
    assert!(why.contains("differs"), "{why}");
    branches(json!([{"id":"refs/heads/fix/search","displayId":"fix/search","latestCommit":head}]));
    let review = client.review(None, draft(), &stop()).unwrap();
    assert_eq!(review.note(), Some("From fix/search into main"));
    host.on(
        &format!("POST {BITBUCKET}/pull-requests "),
        &pull("OPEN", 10, SEPTEMBER_14),
    );
    assert_eq!(review.publish().unwrap(), 10);
    let place = json!({"slug":"app","project":{"key":"PROJ"}});
    assert_eq!(
        host.sent(),
        json!({"title":"Fix search","description":"Steps",
            "fromRef":{"id":"refs/heads/fix/search","repository":place},
            "toRef":{"id":"refs/heads/main","repository":place}})
    );
    only_to(&host, BITBUCKET);
}
