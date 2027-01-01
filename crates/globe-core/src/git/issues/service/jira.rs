//! Jira Cloud's REST API, version 3, and version 2 on a Jira Data Center or Server of the
//! user's own. An issue moves only along the transitions that its workflow offers from where
//! it stands.
use super::*;
use serde_json::json;
use url::form_urlencoded::Serializer;

const FIELDS: &str =
    "summary,status,project,reporter,assignee,labels,created,updated,resolutiondate,description";
const WIKI: &str = "Jira Data Center reads the text as wiki markup.";

/// Both share JQL, workflows and dates. These are the shapes where they differ.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Edition {
    /// Text is Atlassian Document Format, a person is an account id, and a search continues
    /// from a token.
    Cloud,
    /// Text is wiki markup in a string, a person is a user name, and a search continues from
    /// an offset.
    DataCenter,
}

impl Edition {
    fn of(web: &Web) -> Self {
        if web.connection().service() == Service::JiraDataCenter {
            Self::DataCenter
        } else {
            Self::Cloud
        }
    }

    fn api(self) -> &'static str {
        match self {
            Self::Cloud => "/rest/api/3",
            Self::DataCenter => "/rest/api/2",
        }
    }

    fn read(self, text: &Value) -> String {
        match self {
            Self::Cloud => adf::to_markdown(text),
            Self::DataCenter => text.as_str().unwrap_or_default().to_owned(),
        }
    }

    fn write(self, text: &str) -> Value {
        match self {
            Self::Cloud => adf::from_markdown(text),
            Self::DataCenter => json!(text),
        }
    }

    /// Wiki markup is kept as the person wrote it, so any of it can be edited.
    fn editable(self, text: &Value) -> bool {
        match self {
            Self::Cloud => adf::editable(text),
            Self::DataCenter => text.is_null() || text.is_string(),
        }
    }

    /// The field that names a person in a change, and the search parameter that finds one.
    fn person(self) -> (&'static str, &'static str) {
        match self {
            Self::Cloud => ("accountId", "query"),
            Self::DataCenter => ("name", "username"),
        }
    }

    fn note(self, text: bool) -> Option<&'static str> {
        (text && self == Self::DataCenter).then_some(WIKI)
    }
}

fn key(web: &Web, number: u64) -> String {
    format!("{}-{number}", web.connection().scope())
}

fn path(web: &Web, number: u64) -> String {
    format!("{}/issue/{}", Edition::of(web).api(), key(web, number))
}

/// Jira writes `+0000` where RFC 3339 has `+00:00`.
fn date(raw: &Value) -> Result<String, String> {
    let mut text = required(raw, 60)?;
    let at = text.len().saturating_sub(5);
    let short = text.as_bytes().get(at..).is_some_and(|end| {
        matches!(end[0], b'+' | b'-') && end[1..].iter().all(u8::is_ascii_digit)
    });
    if short && text.contains('T') {
        text.insert(at + 3, ':');
    }
    Ok(text)
}

fn category(raw: &Value) -> State {
    if raw["statusCategory"]["key"] == "done" {
        State::Closed
    } else {
        State::Open
    }
}

fn person(raw: &Value) -> Option<String> {
    required(&raw["displayName"], 320)
        .or_else(|_| required(&raw["accountId"], 320))
        .or_else(|_| required(&raw["name"], 320))
        .ok()
}

fn parse(web: &Web, raw: &Value) -> Result<Issue, String> {
    let (scope, number) = raw["key"].as_str().and_then(keyed).ok_or(INVALID)?;
    let fields = &raw["fields"];
    if scope != web.connection().scope() {
        return Err(INVALID.into());
    }
    let state = category(&fields["status"]);
    let assignee = &fields["assignee"];
    Ok(Issue {
        id: required(&raw["id"], 128)?,
        number,
        url: web.client().target.url(number),
        title: required(&fields["summary"], 4096)?,
        body: body_of(&Edition::of(web).read(&fields["description"]))?,
        state,
        status: Some(required(&fields["status"]["name"], 512)?),
        author: person(&fields["reporter"]),
        labels: super::super::read::names(&fields["labels"], "name")?,
        assignees: if assignee.is_null() {
            Vec::new()
        } else {
            vec![person(assignee).ok_or(INVALID)?]
        },
        comment_count: 0,
        created_at: date(&fields["created"])?,
        updated_at: date(&fields["updated"])?,
        closed_at: (state == State::Closed)
            .then(|| date(&fields["resolutiondate"]).ok())
            .flatten(),
    })
}

pub(super) fn identity(web: &Web) -> Result<(String, String, String), String> {
    let (scope, edition) = (web.connection().scope(), Edition::of(web));
    let api = edition.api();
    let project = web.get(&format!("{api}/project/{scope}"))?;
    // A project that was renamed still answers to its old key.
    if project["key"] != scope || project["archived"] == true {
        return Err("This Jira project was renamed or archived.".into());
    }
    let me = web.get(&format!("{api}/myself"))?;
    let id = match edition {
        Edition::Cloud => required(&me["accountId"], 320)?,
        // The key stays when a user is renamed.
        Edition::DataCenter => required(&me["key"], 320).or_else(|_| required(&me["name"], 320))?,
    };
    Ok((
        required(&project["id"], 128)?,
        id,
        person(&me).ok_or(INVALID)?,
    ))
}

fn quoted(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The signs that Jira's text search would read as operators.
fn words(text: &str) -> String {
    text.chars()
        .map(|c| {
            if "+-&|!(){}[]^~*?\\/:\"".contains(c) {
                ' '
            } else {
                c
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn list(web: &Web, filter: &Filter, skip: usize, limit: usize) -> Result<Page, String> {
    let scope = web.connection().scope();
    let mut all = vec![format!("project = {}", quoted(scope))];
    match filter.state {
        Some(State::Open) => all.push("statusCategory != Done".into()),
        Some(State::Closed) => all.push("statusCategory = Done".into()),
        None => {}
    }
    match filter.involvement {
        Involvement::Assigned => all.push("assignee = currentUser()".into()),
        Involvement::Authored => all.push("reporter = currentUser()".into()),
        Involvement::All | Involvement::Mentioned => {}
    }
    all.extend(
        filter
            .labels
            .iter()
            .map(|label| format!("labels = {}", quoted(label))),
    );
    let who = filter.assignee.trim();
    if !who.is_empty() {
        all.push(format!("assignee = {}", quoted(&account(web, who)?)));
    }
    if !filter.query.trim().is_empty() {
        let text = words(&filter.query);
        if text.is_empty() {
            return Err("Search for a word or a number.".into());
        }
        all.push(format!("text ~ {}", quoted(&text)));
    }
    let order = match filter.sort {
        Sort::Updated => "updated",
        Sort::Created => "created",
    };
    let jql = format!("{} ORDER BY {order} DESC", all.join(" AND "));
    let fields: Vec<_> = FIELDS.split(',').filter(|f| *f != "description").collect();
    if Edition::of(web) == Edition::DataCenter {
        let found = web.query(
            "/rest/api/2/search",
            &json!({"jql":jql,"startAt":skip,"maxResults":limit,"fields":fields}),
        )?;
        if found["startAt"] != skip {
            return Err(INVALID.into());
        }
        let issues = rows(&found["issues"], limit)?
            .iter()
            .map(|raw| parse(web, raw))
            .collect::<Result<Vec<_>, _>>()?;
        let total = found["total"].as_u64().ok_or(INVALID)?;
        return Ok(Page {
            more: !issues.is_empty() && ((skip + issues.len()) as u64) < total,
            issues,
        });
    }
    let ask = |size: usize, fields: &[&str], token: Option<&str>| {
        let mut body = json!({"jql":jql,"maxResults":size,"fields":fields});
        if let Some(token) = token {
            body["nextPageToken"] = json!(token);
        }
        web.query("/rest/api/3/search/jql", &body)
    };
    // Jira has no offset. Earlier pages are passed over by their ids.
    let (mut left, mut token) = (skip, None::<String>);
    while left > 0 {
        let passed = ask(left, &["id"], token.as_deref())?;
        let count = rows(&passed["issues"], left)?.len();
        token = passed["nextPageToken"].as_str().map(str::to_owned);
        if token.is_none() || count == 0 {
            return Ok(Page {
                issues: Vec::new(),
                more: false,
            });
        }
        left -= count;
    }
    let found = ask(limit, &fields, token.as_deref())?;
    Ok(Page {
        issues: rows(&found["issues"], limit)?
            .iter()
            .map(|raw| parse(web, raw))
            .collect::<Result<_, _>>()?,
        more: found["nextPageToken"].is_string(),
    })
}

fn raw(web: &Web, number: u64) -> Result<Value, String> {
    let fields = Serializer::new(String::new())
        .append_pair("fields", FIELDS)
        .finish();
    web.get(&format!("{}?{fields}", path(web, number)))
}

pub(super) fn read(web: &Web, number: u64) -> Result<Issue, String> {
    parse(web, &raw(web, number)?)
}

pub(super) fn comments(
    web: &Web,
    number: u64,
    skip: usize,
) -> Result<(Vec<Comment>, bool), String> {
    let found = web.get(&format!(
        "{}/comment?startAt={skip}&maxResults={COMMENTS}&orderBy=-created",
        path(web, number)
    ))?;
    let total = found["total"].as_u64().ok_or(INVALID)?;
    let list = rows(&found["comments"], COMMENTS)?;
    let comments = list
        .iter()
        .map(|raw| {
            Ok(Comment {
                id: required(&raw["id"], 128)?,
                author: person(&raw["author"]),
                body: body_of(&Edition::of(web).read(&raw["body"]))?,
                created_at: date(&raw["created"])?,
            })
        })
        .collect::<Result<_, String>>()?;
    Ok((
        comments,
        !list.is_empty() && ((skip + list.len()) as u64) < total,
    ))
}

pub(super) fn moves(web: &Web, issue: &Issue) -> Result<Vec<Move>, String> {
    let found = web.get(&format!("{}/transitions", path(web, issue.number)))?;
    rows(&found["transitions"], 200)?
        .iter()
        .map(|raw| {
            let (name, to) = (
                required(&raw["name"], 512)?,
                required(&raw["to"]["name"], 512)?,
            );
            Ok(Move {
                id: required(&raw["id"], 128)?,
                // Several moves can reach one status, such as Resolve and Cancel.
                name: if name.eq_ignore_ascii_case(&to) {
                    to
                } else {
                    format!("{to} ({name})")
                },
                state: category(&raw["to"]),
            })
        })
        .collect()
}

/// Jira names people by account, or on a server by user name. Ask the project who can be
/// assigned under this name.
fn account(web: &Web, name: &str) -> Result<String, String> {
    let edition = Edition::of(web);
    let (id, search) = edition.person();
    let query = Serializer::new(String::new())
        .append_pair("project", web.connection().scope())
        .append_pair(search, name)
        .append_pair("maxResults", "100")
        .finish();
    let found = web.get(&format!("{}/user/assignable/search?{query}", edition.api()))?;
    let mut matches = rows(&found, 100)?.iter().filter(|user| {
        ["displayName", "emailAddress", id].iter().any(|key| {
            user[key]
                .as_str()
                .is_some_and(|s| s.trim().to_lowercase() == name.trim().to_lowercase())
        })
    });
    match (matches.next(), matches.next()) {
        (Some(user), None) => required(&user[id], 320),
        (Some(_), Some(_)) => {
            Err("More than one person has this name. Use their email address.".into())
        }
        _ => Err("Jira could not match the assignee. Use the full name or email address.".into()),
    }
}

pub(super) fn plan(web: &Web, issue: Option<&Issue>, change: &Change) -> Result<Plan, String> {
    let edition = Edition::of(web);
    let next = match change {
        Change::Create(next) | Change::Edit(next) => next,
        Change::Comment(body) => {
            let issue = issue.ok_or(INVALID)?;
            let current = raw(web, issue.number)?;
            // Customers can read a comment there. Jira's own editor shows who will see it.
            if current["fields"]["project"]["projectTypeKey"] == "service_desk" {
                return Err(
                    "Comments in this Jira Service Management project can reach customers. Write it in Jira."
                        .into(),
                );
            }
            return Ok(Plan {
                payload: json!({"body":edition.write(body)}),
                note: edition.note(true).map(Into::into),
            });
        }
        Change::Move(to) => {
            if !moves(web, issue.ok_or(INVALID)?)?.contains(to) {
                return Err(super::super::write::CHANGED.into());
            }
            return Ok(json!({"transition":{"id":to.id}}).into());
        }
        Change::SetState(_) => return Err(INVALID.into()),
    };
    let old = issue.map(Fields::from).unwrap_or_default();
    let mut fields = json!({});
    if old.title != next.title {
        fields["summary"] = json!(next.title);
    }
    if old.body != next.body {
        if let Some(issue) = issue
            && !edition.editable(&raw(web, issue.number)?["fields"]["description"])
        {
            return Err(
                "This description has formatting that Globe cannot keep. Edit it in Jira.".into(),
            );
        }
        fields["description"] = if next.body.trim().is_empty() {
            Value::Null
        } else {
            edition.write(&next.body)
        };
    }
    if old.labels != next.labels {
        if next.labels.iter().any(|l| l.contains(char::is_whitespace)) {
            return Err("Jira labels cannot contain spaces.".into());
        }
        fields["labels"] = json!(next.labels);
    }
    if old.assignees != next.assignees {
        fields["assignee"] = match next.assignees.first() {
            Some(name) => {
                let mut who = serde_json::Map::new();
                who.insert(edition.person().0.into(), json!(account(web, name)?));
                Value::Object(who)
            }
            None => Value::Null,
        };
    }
    let text = edition.note(fields.get("description").is_some_and(|d| !d.is_null()));
    if issue.is_some() {
        return Ok(Plan {
            payload: json!({"fields":fields}),
            note: text.map(Into::into),
        });
    }
    let scope = web.connection().scope();
    let types = web.get(&format!(
        "{}/issue/createmeta/{scope}/issuetypes?maxResults=100",
        edition.api()
    ))?;
    let list = match edition {
        Edition::Cloud => &types["issueTypes"],
        // A server pages its issue types like any other list.
        Edition::DataCenter => &types["values"],
    };
    let types: Vec<_> = rows(list, 100)?
        .iter()
        .filter(|kind| kind["subtask"] != true)
        .collect();
    let kind = types
        .iter()
        .find(|kind| kind["name"] == "Task")
        .or(types.first())
        .ok_or("Your account cannot create issues in this Jira project.")?;
    fields["project"] = json!({"key":scope});
    fields["issuetype"] = json!({"id":required(&kind["id"], 128)?});
    let kind = required(&kind["name"], 512)?;
    Ok(Plan {
        payload: json!({"fields":fields}),
        note: Some(match text {
            Some(text) => format!("Type: {kind}. {text}"),
            None => format!("Type: {kind}"),
        }),
    })
}

pub(super) fn apply(
    web: &Web,
    issue: Option<&Issue>,
    change: &Change,
    payload: &Value,
    authorize: impl FnOnce() -> Result<(), String>,
) -> Result<u64, String> {
    let Some(old) = issue else {
        let created = web.write(
            "POST",
            &format!("{}/issue", Edition::of(web).api()),
            Some(payload),
            authorize,
        )?;
        let (scope, number) = created["key"].as_str().and_then(keyed).ok_or(UNKNOWN)?;
        if scope != web.connection().scope() {
            return Err(UNKNOWN.into());
        }
        return Ok(number);
    };
    let path = path(web, old.number);
    match change {
        Change::Comment(_) => {
            let sent = web.write("POST", &format!("{path}/comment"), Some(payload), authorize)?;
            required(&sent["id"], 128).map_err(|_| UNKNOWN)?;
        }
        // Jira confirms both of these with an empty answer.
        Change::Move(_) => {
            web.write(
                "POST",
                &format!("{path}/transitions"),
                Some(payload),
                authorize,
            )?;
        }
        _ => {
            web.write("PUT", &path, Some(payload), authorize)?;
        }
    }
    Ok(old.number)
}
