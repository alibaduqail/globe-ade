//! Linear's GraphQL API. The scope is a team, and closing means one of the team's own states.
use super::*;
use serde_json::json;

const PATH: &str = "/graphql";
const CLOSED: [&str; 3] = ["completed", "canceled", "duplicate"];
/// The order in which Linear lists a workflow.
const ORDER: [&str; 7] = [
    "triage",
    "backlog",
    "unstarted",
    "started",
    "completed",
    "canceled",
    "duplicate",
];
const FIELDS: &str = "id identifier number title url createdAt updatedAt completedAt canceledAt \
    state { name type } team { key } creator { displayName } \
    botActor { name userDisplayName } assignee { displayName }";

fn graphql(raw: Value) -> Result<Value, String> {
    if !raw["errors"].is_null() {
        return Err("Linear could not answer this. Check the key, the team and the issue.".into());
    }
    raw.get("data")
        .filter(|data| data.is_object())
        .cloned()
        .ok_or_else(|| INVALID.into())
}

fn ask(web: &Web, query: &str, variables: Value) -> Result<Value, String> {
    graphql(web.query(PATH, &json!({"query":query,"variables":variables}))?)
}

fn key(web: &Web, number: u64) -> String {
    format!("{}-{number}", web.connection().scope())
}

/// Linear pages with cursors. Passing over earlier rows asks for their ids alone.
fn page(
    skip: usize,
    limit: usize,
    fetch: impl Fn(usize, Option<&str>, bool) -> Result<Value, String>,
) -> Result<(Vec<Value>, bool), String> {
    let (mut left, mut after) = (skip, None::<String>);
    while left > 0 {
        let size = left.min(250);
        let passed = fetch(size, after.as_deref(), true)?;
        if passed["pageInfo"]["hasNextPage"] != true {
            return Ok((Vec::new(), false));
        }
        after = Some(required(&passed["pageInfo"]["endCursor"], 1024)?);
        left -= size;
    }
    let found = fetch(limit, after.as_deref(), false)?;
    Ok((
        rows(&found["nodes"], limit)?.clone(),
        found["pageInfo"]["hasNextPage"] == true,
    ))
}

fn category(raw: &Value) -> Result<State, String> {
    let kind = raw["type"].as_str().ok_or(INVALID)?;
    Ok(if CLOSED.contains(&kind) {
        State::Closed
    } else {
        State::Open
    })
}

fn person(raw: &Value) -> Option<String> {
    required(&raw["displayName"], 320).ok()
}

fn author(raw: &Value, user: &str) -> Option<String> {
    let bot = &raw["botActor"];
    person(&raw[user])
        .or_else(|| required(&bot["userDisplayName"], 320).ok())
        .or_else(|| required(&bot["name"], 320).ok())
}

fn parse(web: &Web, raw: &Value) -> Result<Issue, String> {
    let number = number(&raw["number"])?;
    let target = &web.client().target;
    let url = target.url(number);
    // The address adds a slug to the title. The rest names the workspace and the issue.
    let ours = raw["url"].as_str().is_some_and(|found| {
        let end = url.len();
        found
            .get(..end)
            .is_some_and(|start| start.eq_ignore_ascii_case(&url))
            && matches!(found.as_bytes().get(end), None | Some(b'/'))
    });
    if !ours
        || raw["team"]["key"] != web.connection().scope()
        || raw["identifier"] != key(web, number)
    {
        return Err(INVALID.into());
    }
    let assignee = &raw["assignee"];
    Ok(Issue {
        id: required(&raw["id"], 128)?,
        number,
        url,
        title: required(&raw["title"], 4096)?,
        body: body_of(raw["description"].as_str().unwrap_or_default())?,
        state: category(&raw["state"])?,
        status: Some(required(&raw["state"]["name"], 512)?),
        author: author(raw, "creator"),
        labels: super::super::read::names(&raw["labels"]["nodes"], "name")?,
        assignees: if assignee.is_null() {
            Vec::new()
        } else {
            vec![person(assignee).ok_or(INVALID)?]
        },
        comment_count: 0,
        created_at: required(&raw["createdAt"], 60)?,
        updated_at: required(&raw["updatedAt"], 60)?,
        closed_at: raw["completedAt"]
            .as_str()
            .or(raw["canceledAt"].as_str())
            .map(str::to_owned),
    })
}

/// The address name of the workspace that the key belongs to.
pub(super) fn workspace(web: &Web) -> Result<String, String> {
    let data = ask(web, "query { organization { urlKey } }", json!({}))?;
    required(&data["organization"]["urlKey"], 100)
}

pub(super) fn identity(web: &Web) -> Result<(String, String, String), String> {
    let data = ask(
        web,
        "query($key: String!) { viewer { id displayName } organization { id urlKey } \
         teams(first: 1, filter: { key: { eq: $key } }) { nodes { id key } } }",
        json!({"key":web.connection().scope()}),
    )?;
    let organization = &data["organization"];
    let team = &data["teams"]["nodes"][0];
    if !organization["urlKey"]
        .as_str()
        .is_some_and(|s| s.eq_ignore_ascii_case(web.connection().site()))
        || team["key"] != web.connection().scope()
    {
        return Err("This key does not reach that Linear team.".into());
    }
    Ok((
        format!(
            "{}/{}",
            required(&organization["id"], 128)?,
            required(&team["id"], 128)?
        ),
        required(&data["viewer"]["id"], 128)?,
        person(&data["viewer"]).ok_or(INVALID)?,
    ))
}

pub(super) fn list(web: &Web, filter: &Filter, skip: usize, limit: usize) -> Result<Page, String> {
    let mut all = vec![json!({"team":{"key":{"eq":web.connection().scope()}}})];
    match filter.state {
        Some(State::Open) => all.push(json!({"state":{"type":{"nin":CLOSED}}})),
        Some(State::Closed) => all.push(json!({"state":{"type":{"in":CLOSED}}})),
        None => {}
    }
    match filter.involvement {
        Involvement::Assigned => all.push(json!({"assignee":{"isMe":{"eq":true}}})),
        Involvement::Authored => all.push(json!({"creator":{"isMe":{"eq":true}}})),
        Involvement::All | Involvement::Mentioned => {}
    }
    for label in &filter.labels {
        all.push(json!({"labels":{"some":{"name":{"eqIgnoreCase":label}}}}));
    }
    let who = filter.assignee.trim();
    if !who.is_empty() {
        all.push(json!({"assignee":{"displayName":{"eqIgnoreCase":who}}}));
    }
    let text = filter.query.trim();
    if !text.is_empty() {
        all.push(json!({"or":[
            {"title":{"containsIgnoreCase":text}},
            {"description":{"containsIgnoreCase":text}}
        ]}));
    }
    let order = match filter.sort {
        Sort::Updated => "updatedAt",
        Sort::Created => "createdAt",
    };
    let variables = json!({"filter":{"and":all},"order":order});
    let (found, more) = page(skip, limit, |first, after, passing| {
        let mut variables = variables.clone();
        variables["first"] = json!(first);
        variables["after"] = json!(after);
        // Linear prices a query by its page sizes. A list shows the first labels only.
        let node = if passing {
            "id".to_owned()
        } else {
            format!("{FIELDS} labels(first: 20) {{ nodes {{ name }} }}")
        };
        let query = format!(
            "query($first: Int!, $after: String, $filter: IssueFilter!, $order: PaginationOrderBy!) {{ \
             issues(first: $first, after: $after, filter: $filter, orderBy: $order) {{ \
             nodes {{ {node} }} pageInfo {{ hasNextPage endCursor }} }} }}"
        );
        Ok(ask(web, &query, variables)?["issues"].take())
    })?;
    Ok(Page {
        issues: found
            .iter()
            .map(|raw| parse(web, raw))
            .collect::<Result<_, _>>()?,
        more,
    })
}

pub(super) fn read(web: &Web, number: u64) -> Result<Issue, String> {
    // A label edit replaces the whole set, so read more than the 50 that Linear sends unasked.
    let query = format!(
        "query($id: String!) {{ issue(id: $id) {{ {FIELDS} description \
         labels(first: 250) {{ nodes {{ name }} }} }} }}"
    );
    parse(
        web,
        &ask(web, &query, json!({"id":key(web, number)}))?["issue"],
    )
}

pub(super) fn comments(
    web: &Web,
    number: u64,
    skip: usize,
) -> Result<(Vec<Comment>, bool), String> {
    let id = key(web, number);
    let (found, more) = page(skip, COMMENTS, |first, after, passing| {
        let node = if passing {
            "id"
        } else {
            "id body createdAt user { displayName } botActor { name userDisplayName }"
        };
        let query = format!(
            "query($id: String!, $first: Int!, $after: String) {{ issue(id: $id) {{ identifier \
             comments(first: $first, after: $after, orderBy: createdAt) {{ \
             nodes {{ {node} }} pageInfo {{ hasNextPage endCursor }} }} }} }}"
        );
        let mut data = ask(web, &query, json!({"id":id,"first":first,"after":after}))?;
        if data["issue"]["identifier"] != id {
            return Err(INVALID.into());
        }
        Ok(data["issue"]["comments"].take())
    })?;
    let comments = found
        .iter()
        .map(|raw| {
            Ok(Comment {
                id: required(&raw["id"], 128)?,
                author: author(raw, "user"),
                body: body_of(raw["body"].as_str().ok_or(INVALID)?)?,
                created_at: required(&raw["createdAt"], 60)?,
            })
        })
        .collect::<Result<_, String>>()?;
    Ok((comments, more))
}

pub(super) fn moves(web: &Web, issue: &Issue) -> Result<Vec<Move>, String> {
    let data = ask(
        web,
        "query($id: String!) { issue(id: $id) { identifier state { id } \
         team { states(first: 100) { nodes { id name type position } } } } }",
        json!({"id":key(web, issue.number)}),
    )?;
    let issue = &data["issue"];
    let mut states: Vec<_> = rows(&issue["team"]["states"]["nodes"], 100)?
        .iter()
        .filter(|state| state["id"] != issue["state"]["id"])
        .collect();
    states.sort_by(|a, b| {
        let rank = |raw: &Value| ORDER.iter().position(|kind| raw["type"] == *kind);
        let place = |raw: &Value| raw["position"].as_f64().unwrap_or_default();
        rank(a).cmp(&rank(b)).then(place(a).total_cmp(&place(b)))
    });
    states
        .into_iter()
        .map(|state| {
            Ok(Move {
                id: required(&state["id"], 128)?,
                name: required(&state["name"], 512)?,
                state: category(state)?,
            })
        })
        .collect()
}

/// Linear's Git integrations keep pull requests as attachments.
pub(super) fn related(web: &Web, number: u64) -> Result<Related, String> {
    let data = ask(
        web,
        "query($id: String!) { issue(id: $id) { identifier attachments(first: 50) { \
         nodes { url title metadata } pageInfo { hasNextPage } } } }",
        json!({"id":key(web, number)}),
    )?;
    let attachments = &data["issue"]["attachments"];
    let mut links = Related {
        truncated: attachments["pageInfo"]["hasNextPage"] == true,
        ..Related::default()
    };
    for item in rows(&attachments["nodes"], 50)? {
        let Some(url) = item["url"].as_str().filter(|url| is_pull(url)) else {
            continue;
        };
        if links.pulls.iter().any(|pull| pull.url == url) {
            continue;
        }
        links.pulls.push(RelatedPull {
            url: url.into(),
            title: required(&item["title"], 4096).unwrap_or_else(|_| url.into()),
            state: match item["metadata"]["status"].as_str() {
                Some("merged") => "merged",
                Some("closed") => "closed",
                Some(_) => "open",
                None => "linked",
            },
            closes: false,
        });
    }
    Ok(links)
}

fn is_pull(address: &str) -> bool {
    let Some((host, path)) = address
        .strip_prefix("https://")
        .and_then(|rest| rest.split_once('/'))
    else {
        return false;
    };
    let marker = match host {
        "github.com" => "/pull/",
        "gitlab.com" => "/-/merge_requests/",
        "bitbucket.org" => "/pull-requests/",
        _ => return false,
    };
    path.split_once(marker).is_some_and(|(repository, number)| {
        !number.is_empty()
            && number.len() <= 10
            && number.bytes().all(|b| b.is_ascii_digit())
            && repository.split('/').count() >= 2
            && repository
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b))
    })
}

struct Team(Value);

impl Team {
    fn read(web: &Web) -> Result<Self, String> {
        let data = ask(
            web,
            "query($key: String!) { teams(first: 1, filter: { key: { eq: $key } }) { nodes { id key \
             labels(first: 250) { nodes { id name } } \
             members(first: 250) { nodes { id displayName email } } } } \
             issueLabels(first: 250, filter: { team: { null: true } }) { nodes { id name } } }",
            json!({"key":web.connection().scope()}),
        )?;
        if data["teams"]["nodes"][0]["key"] != web.connection().scope() {
            return Err(INVALID.into());
        }
        Ok(Self(data))
    }

    fn id(&self) -> Result<String, String> {
        required(&self.0["teams"]["nodes"][0]["id"], 128)
    }

    fn labels(&self, names: &[String]) -> Result<Vec<String>, String> {
        let own = rows(&self.0["teams"]["nodes"][0]["labels"]["nodes"], 250)?;
        let shared = rows(&self.0["issueLabels"]["nodes"], 250)?;
        names
            .iter()
            .map(|name| {
                own.iter()
                    .chain(shared)
                    .find(|label| {
                        label["name"]
                            .as_str()
                            .is_some_and(|s| s.eq_ignore_ascii_case(name))
                    })
                    .ok_or("Check the label names against this Linear team.".to_owned())
                    .and_then(|label| required(&label["id"], 128))
            })
            .collect()
    }

    fn member(&self, name: &str) -> Result<String, String> {
        let members = rows(&self.0["teams"]["nodes"][0]["members"]["nodes"], 250)?;
        members
            .iter()
            .find(|user| {
                ["displayName", "email"].iter().any(|key| {
                    user[key]
                        .as_str()
                        .is_some_and(|s| s.eq_ignore_ascii_case(name))
                })
            })
            .ok_or("Linear could not match the assignee. Check the name in this team.".to_owned())
            .and_then(|user| required(&user["id"], 128))
    }
}

pub(super) fn plan(web: &Web, issue: Option<&Issue>, change: &Change) -> Result<Plan, String> {
    let next = match change {
        Change::Create(next) | Change::Edit(next) => next,
        Change::Comment(body) => {
            let issue = issue.ok_or(INVALID)?;
            return Ok(json!({"issueId":issue.id,"body":body}).into());
        }
        Change::Move(to) => {
            if !moves(web, issue.ok_or(INVALID)?)?.contains(to) {
                return Err(super::super::write::CHANGED.into());
            }
            return Ok(json!({"stateId":to.id}).into());
        }
        Change::SetState(_) => return Err(INVALID.into()),
    };
    let old = issue.map(Fields::from).unwrap_or_default();
    let mut input = json!({});
    let team = if issue.is_none() || old.labels != next.labels || old.assignees != next.assignees {
        Some(Team::read(web)?)
    } else {
        None
    };
    if issue.is_none() {
        input["teamId"] = json!(team.as_ref().ok_or(INVALID)?.id()?);
    }
    if old.title != next.title {
        input["title"] = json!(next.title);
    }
    if old.body != next.body {
        input["description"] = json!(next.body);
    }
    if let Some(team) = &team {
        if old.labels != next.labels {
            input["labelIds"] = json!(team.labels(&next.labels)?);
        }
        if old.assignees != next.assignees {
            input["assigneeId"] = match next.assignees.first() {
                Some(name) => json!(team.member(name)?),
                None => Value::Null,
            };
        }
    }
    Ok(input.into())
}

pub(super) fn apply(
    web: &Web,
    issue: Option<&Issue>,
    change: &Change,
    payload: &Value,
    authorize: impl FnOnce() -> Result<(), String>,
) -> Result<u64, String> {
    let detail = format!("success issue {{ {FIELDS} }}");
    let (name, query, variables) = match (issue, change) {
        (None, _) => (
            "issueCreate",
            format!(
                "mutation($input: IssueCreateInput!) {{ issueCreate(input: $input) {{ {detail} }} }}"
            ),
            json!({"input":payload}),
        ),
        (Some(_), Change::Comment(_)) => (
            "commentCreate",
            "mutation($input: CommentCreateInput!) { commentCreate(input: $input) { \
             success comment { id issue { id } } } }"
                .to_owned(),
            json!({"input":payload}),
        ),
        (Some(old), _) => (
            "issueUpdate",
            format!(
                "mutation($id: String!, $input: IssueUpdateInput!) {{ \
                 issueUpdate(id: $id, input: $input) {{ {detail} }} }}"
            ),
            json!({"id":old.id,"input":payload}),
        ),
    };
    let body = json!({"query":query,"variables":variables});
    let data = graphql(web.write("POST", PATH, Some(&body), authorize)?).map_err(|_| UNKNOWN)?;
    let result = &data[name];
    if result["success"] != true {
        return Err(UNKNOWN.into());
    }
    if let (Some(old), Change::Comment(_)) = (issue, change) {
        if result["comment"]["issue"]["id"] != old.id {
            return Err(UNKNOWN.into());
        }
        return Ok(old.number);
    }
    let applied = parse(web, &result["issue"]).map_err(|_| UNKNOWN)?;
    if issue.is_some_and(|old| old.id != applied.id) {
        return Err(UNKNOWN.into());
    }
    let kept = match change {
        Change::Create(next) | Change::Edit(next) => {
            applied.title == next.title && applied.assignees.is_empty() == next.assignees.is_empty()
        }
        Change::Move(to) => applied.status.as_ref() == Some(&to.name),
        Change::Comment(_) | Change::SetState(_) => false,
    };
    if !kept {
        return Err(partly(web, applied.number));
    }
    Ok(applied.number)
}
