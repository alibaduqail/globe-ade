//! Azure DevOps work items over its REST API, in the cloud or in a collection of the user's
//! own Azure DevOps Server. A project names its own states, so their category says which ones
//! are finished.
use super::*;
use serde_json::json;
use url::form_urlencoded::Serializer;

/// What differs between the cloud service and a server, which takes older versions of the
/// same API.
struct Api {
    version: &'static str,
    comments: &'static str,
    session: &'static str,
    /// The cloud keeps text as Markdown when asked to. A server keeps only HTML.
    markdown: bool,
}

const CLOUD: Api = Api {
    version: "api-version=7.1",
    comments: "api-version=7.1-preview.4",
    session: "api-version=7.1-preview.1",
    markdown: true,
};

/// Azure DevOps Server 2020 and later.
const SERVER: Api = Api {
    version: "api-version=6.0",
    comments: "api-version=6.0-preview.3",
    session: "api-version=6.0-preview.1",
    markdown: false,
};

fn api(web: &Web) -> &'static Api {
    match web.connection().service() {
        Service::AzureServer => &SERVER,
        _ => &CLOUD,
    }
}
/// The type of a new work item, by what the standard processes offer.
const TYPES: [&str; 6] = [
    "User Story",
    "Product Backlog Item",
    "Requirement",
    "Issue",
    "Task",
    "Bug",
];
const LIST: [&str; 10] = [
    "System.Title",
    "System.State",
    "System.CreatedDate",
    "System.ChangedDate",
    "System.CreatedBy",
    "System.AssignedTo",
    "System.CommentCount",
    "System.Tags",
    "System.TeamProject",
    "System.WorkItemType",
];
const DESCRIPTION: &str = "System.Description";
const STEPS: &str = "Microsoft.VSTS.TCM.ReproSteps";

fn wit(web: &Web, rest: &str) -> String {
    format!("/{}/_apis/wit/{rest}", encode(web.connection().scope()))
}

struct Types(Vec<Value>);

impl Types {
    fn read(web: &Web) -> Result<Self, String> {
        let found = web.get(&wit(web, &format!("workitemtypes?{}", api(web).version)))?;
        Ok(Self(rows(&found["value"], 500)?.clone()))
    }

    fn states<'a>(&'a self, kind: &Value) -> impl Iterator<Item = &'a Value> {
        self.0
            .iter()
            .filter(move |row| kind.is_null() || row["name"] == *kind)
            .flat_map(|row| row["states"].as_array().into_iter().flatten())
    }

    /// The names that mean finished for this type, or anywhere in the project.
    fn closed<'a>(&'a self, kind: &'a Value) -> Vec<&'a str> {
        let mut names: Vec<_> = self
            .states(kind)
            .filter(|state| finished(state))
            .filter_map(|state| state["name"].as_str())
            .collect();
        names.sort_unstable();
        names.dedup();
        names
    }

    fn category(&self, kind: &Value, state: &str) -> State {
        if self
            .closed(kind)
            .iter()
            .any(|name| name.eq_ignore_ascii_case(state))
        {
            State::Closed
        } else {
            State::Open
        }
    }
}

fn finished(state: &Value) -> bool {
    matches!(
        state["category"].as_str(),
        Some("Resolved" | "Completed" | "Removed")
    )
}

fn person(raw: &Value) -> Option<String> {
    required(&raw["uniqueName"], 320)
        .or_else(|_| required(&raw["displayName"], 320))
        .ok()
}

/// A Bug keeps its text in Repro Steps, and often has no Description.
fn body_field(fields: &Value) -> &'static str {
    let empty = |name: &str| fields[name].as_str().is_none_or(|s| s.trim().is_empty());
    if empty(DESCRIPTION) && (fields["System.WorkItemType"] == "Bug" || !empty(STEPS)) {
        STEPS
    } else {
        DESCRIPTION
    }
}

fn markdown(raw: &Value, field: &str) -> bool {
    raw["multilineFieldsFormat"][field]
        .as_str()
        .is_some_and(|format| format.eq_ignore_ascii_case("markdown"))
}

fn tags(raw: &Value) -> Vec<String> {
    raw.as_str()
        .unwrap_or_default()
        .split(';')
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .map(str::to_owned)
        .collect()
}

fn parse(web: &Web, types: &Types, raw: &Value) -> Result<Issue, String> {
    let number = number(&raw["id"])?;
    let fields = &raw["fields"];
    let same = fields["System.TeamProject"]
        .as_str()
        .is_some_and(|name| name.to_lowercase() == web.connection().scope().to_lowercase());
    if !same {
        return Err(INVALID.into());
    }
    let status = required(&fields["System.State"], 512)?;
    let field = body_field(fields);
    let text = fields[field].as_str().unwrap_or_default();
    Ok(Issue {
        id: number.to_string(),
        number,
        url: web.client().target.url(number),
        title: required(&fields["System.Title"], 4096)?,
        body: body_of(&if markdown(raw, field) {
            text.to_owned()
        } else {
            readable(text)
        })?,
        state: types.category(&fields["System.WorkItemType"], &status),
        status: Some(status),
        author: person(&fields["System.CreatedBy"]),
        labels: tags(&fields["System.Tags"]),
        assignees: person(&fields["System.AssignedTo"]).into_iter().collect(),
        comment_count: fields["System.CommentCount"].as_u64().unwrap_or_default(),
        created_at: required(&fields["System.CreatedDate"], 60)?,
        updated_at: required(&fields["System.ChangedDate"], 60)?,
        closed_at: None,
    })
}

/// Plain text as the HTML that a server keeps. [`readable`] reads it back unchanged.
fn html(text: &str) -> String {
    text.replace("\r\n", "\n")
        .trim()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
        .replace('\n', "<br>")
}

/// Plain text from the HTML that older work items hold.
pub(super) fn readable(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let tag = rest[1..].strip_prefix('/').unwrap_or(&rest[1..]);
        if !tag.starts_with(|c: char| c.is_ascii_alphabetic() || c == '!') {
            out.push('<');
            rest = &rest[1..];
            continue;
        }
        let closing = rest.starts_with("</");
        let name = tag
            .split(|c: char| !c.is_ascii_alphanumeric())
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        match (name.as_str(), closing) {
            ("br", _)
            | ("p" | "div" | "li" | "tr" | "pre" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6", true) =>
            {
                out.push('\n');
            }
            ("li", false) => out.push_str("- "),
            ("td" | "th", true) => out.push(' '),
            _ => {}
        }
        rest = rest.find('>').map_or("", |end| &rest[end + 1..]);
    }
    out.push_str(rest);
    // The ampersand comes last, or `&amp;lt;` would be decoded twice.
    let text = out
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
    text.trim().to_owned()
}

pub(super) fn identity(web: &Web) -> Result<(String, String, String), String> {
    let (scope, api) = (web.connection().scope(), api(web));
    let project = web.get(&format!(
        "/_apis/projects/{}?{}",
        encode(scope),
        api.version
    ))?;
    if !project["name"]
        .as_str()
        .is_some_and(|name| name.to_lowercase() == scope.to_lowercase())
    {
        return Err("This Azure DevOps project was renamed.".into());
    }
    let session = web.get(&format!("/_apis/connectionData?{}", api.session))?;
    let user = &session["authenticatedUser"];
    let account = &user["properties"]["Account"]["$value"];
    Ok((
        required(&project["id"], 128)?,
        required(&user["id"], 128)?,
        required(account, 320).or_else(|_| required(&user["providerDisplayName"], 320))?,
    ))
}

fn quoted(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

pub(super) fn list(web: &Web, filter: &Filter, skip: usize, limit: usize) -> Result<Page, String> {
    let types = Types::read(web)?;
    let mut all = vec![format!(
        "[System.TeamProject] = {}",
        quoted(web.connection().scope())
    )];
    if let Some(state) = filter.state {
        let names: Vec<_> = types
            .closed(&Value::Null)
            .iter()
            .map(|n| quoted(n))
            .collect();
        if names.is_empty() {
            return Err(INVALID.into());
        }
        let not = if state == State::Open { "NOT " } else { "" };
        all.push(format!("[System.State] {not}IN ({})", names.join(", ")));
    }
    match filter.involvement {
        Involvement::Assigned => all.push("[System.AssignedTo] = @Me".into()),
        Involvement::Authored => all.push("[System.CreatedBy] = @Me".into()),
        Involvement::All | Involvement::Mentioned => {}
    }
    for label in &filter.labels {
        all.push(format!("[System.Tags] CONTAINS {}", quoted(label)));
    }
    let who = filter.assignee.trim();
    if !who.is_empty() {
        all.push(format!("[System.AssignedTo] = {}", quoted(who)));
    }
    let text = filter.query.trim();
    if !text.is_empty() {
        all.push(format!("[System.Title] CONTAINS {}", quoted(text)));
    }
    let order = match filter.sort {
        Sort::Updated => "System.ChangedDate",
        Sort::Created => "System.CreatedDate",
    };
    let query = format!(
        "SELECT [System.Id] FROM WorkItems WHERE {} ORDER BY [{order}] DESC, [System.Id] DESC",
        all.join(" AND ")
    );
    // The query answers with ids alone, so earlier pages cost little.
    let top = Serializer::new(String::new())
        .append_pair("$top", &(skip + limit + 1).to_string())
        .finish();
    let version = api(web).version;
    let found = web.query(
        &wit(web, &format!("wiql?{version}&{top}")),
        &json!({"query":query}),
    )?;
    let ids = rows(&found["workItems"], skip + limit + 1)?
        .iter()
        .map(|row| number(&row["id"]))
        .collect::<Result<Vec<_>, _>>()?;
    let more = ids.len() > skip + limit;
    let ids: Vec<_> = ids.into_iter().skip(skip).take(limit).collect();
    if ids.is_empty() {
        return Ok(Page {
            issues: Vec::new(),
            more: false,
        });
    }
    let found = web.query(
        &wit(web, &format!("workitemsbatch?{version}")),
        &json!({"ids":ids,"fields":LIST,"errorPolicy":"Omit"}),
    )?;
    let mut issues = rows(&found["value"], limit)?
        .iter()
        // An item deleted in between leaves an empty place.
        .filter(|raw| !raw.is_null())
        .map(|raw| parse(web, &types, raw))
        .collect::<Result<Vec<_>, _>>()?;
    issues.sort_by_key(|issue| ids.iter().position(|id| *id == issue.number));
    Ok(Page { issues, more })
}

fn raw(web: &Web, id: u64) -> Result<Value, String> {
    let expand = Serializer::new(String::new())
        .append_pair("$expand", "all")
        .finish();
    let version = api(web).version;
    let raw = web.get(&wit(web, &format!("workitems/{id}?{version}&{expand}")))?;
    if raw["id"] != id {
        return Err(INVALID.into());
    }
    Ok(raw)
}

pub(super) fn read(web: &Web, number: u64) -> Result<Issue, String> {
    parse(web, &Types::read(web)?, &raw(web, number)?)
}

pub(super) fn comments(
    web: &Web,
    number: u64,
    skip: usize,
) -> Result<(Vec<Comment>, bool), String> {
    let (mut left, mut token) = (skip, None::<String>);
    loop {
        let size = if left > 0 { left.min(200) } else { COMMENTS };
        let mut query = Serializer::new(String::new());
        query
            .append_pair("$top", &size.to_string())
            .append_pair("order", "desc");
        if let Some(token) = &token {
            query.append_pair("continuationToken", token);
        }
        let found = web.get(&wit(
            web,
            &format!(
                "workItems/{number}/comments?{}&{}",
                api(web).comments,
                query.finish()
            ),
        ))?;
        let list = rows(&found["comments"], size)?;
        token = found["continuationToken"].as_str().map(str::to_owned);
        if left > 0 {
            left = left.saturating_sub(size);
            if token.is_none() {
                return Ok((Vec::new(), false));
            }
            continue;
        }
        let comments = list
            .iter()
            .filter(|row| row["isDeleted"] != true)
            .map(|row| {
                if row["workItemId"] != number {
                    return Err(INVALID.into());
                }
                let text = row["text"].as_str().ok_or(INVALID)?;
                let markdown = row["format"]
                    .as_str()
                    .is_some_and(|format| format.eq_ignore_ascii_case("markdown"));
                Ok(Comment {
                    id: super::number(&row["id"])?.to_string(),
                    author: person(&row["createdBy"]),
                    body: body_of(&if markdown {
                        text.to_owned()
                    } else {
                        readable(text)
                    })?,
                    created_at: required(&row["createdDate"], 60)?,
                })
            })
            .collect::<Result<_, String>>()?;
        return Ok((comments, token.is_some()));
    }
}

fn steps(types: &Types, raw: &Value) -> Result<Vec<Move>, String> {
    let fields = &raw["fields"];
    types
        .states(&fields["System.WorkItemType"])
        .filter(|state| state["name"] != fields["System.State"])
        .map(|state| {
            let name = required(&state["name"], 512)?;
            Ok(Move {
                id: name.clone(),
                name,
                state: if finished(state) {
                    State::Closed
                } else {
                    State::Open
                },
            })
        })
        .collect()
}

pub(super) fn moves(web: &Web, issue: &Issue) -> Result<Vec<Move>, String> {
    steps(&Types::read(web)?, &raw(web, issue.number)?)
}

/// A work item names its pull requests by project, repository and number only.
pub(super) fn related(web: &Web, id: u64) -> Result<Related, String> {
    let raw = raw(web, id)?;
    let mut links = Related::default();
    for relation in raw["relations"].as_array().into_iter().flatten() {
        let parts = relation["url"]
            .as_str()
            .and_then(|url| url.strip_prefix("vstfs:///Git/PullRequestId/"))
            .and_then(decode);
        let Some(parts) = parts else { continue };
        let [project, repository, number] = parts.split('/').collect::<Vec<_>>()[..] else {
            continue;
        };
        let id = |text: &str| uuid::Uuid::parse_str(text).is_ok();
        let digits = (1..=10).contains(&number.len()) && number.bytes().all(|b| b.is_ascii_digit());
        if relation["rel"] != "ArtifactLink" || !id(project) || !id(repository) || !digits {
            continue;
        }
        let url = format!(
            "{}/{project}/_git/{repository}/pullrequest/{number}",
            web.base()?
        );
        if links.pulls.iter().any(|pull| pull.url == url) {
            continue;
        }
        if links.pulls.len() == 25 {
            links.truncated = true;
            break;
        }
        links.pulls.push(RelatedPull {
            url,
            title: format!("Pull request {number}"),
            state: "linked",
            closes: false,
        });
    }
    Ok(links)
}

fn set(patch: &mut Vec<Value>, field: &str, value: &str) {
    patch.push(json!({"op":"add","path":format!("/fields/{field}"),"value":value}));
}

pub(super) fn plan(web: &Web, issue: Option<&Issue>, change: &Change) -> Result<Plan, String> {
    let api = api(web);
    if let Change::Comment(body) = change {
        if api.markdown {
            return Ok(json!({"text":body}).into());
        }
        return Ok(Plan {
            payload: json!({"text":html(body)}),
            note: Some(PLAIN.into()),
        });
    }
    let mut patch = Vec::new();
    let current = issue.map(|issue| raw(web, issue.number)).transpose()?;
    if let Some(current) = &current {
        // Azure refuses the whole patch if anyone saved the work item in between.
        let revision = number(&current["rev"])?;
        patch.push(json!({"op":"test","path":"/rev","value":revision}));
    }
    let next = match change {
        Change::Create(next) | Change::Edit(next) => next,
        Change::Move(to) => {
            let current = current.as_ref().ok_or(INVALID)?;
            if !steps(&Types::read(web)?, current)?.contains(to) {
                return Err(super::super::write::CHANGED.into());
            }
            set(&mut patch, "System.State", &to.id);
            return Ok(Value::Array(patch).into());
        }
        Change::Comment(_) | Change::SetState(_) => return Err(INVALID.into()),
    };
    let old = issue.map(Fields::from).unwrap_or_default();
    let mut note = None;
    let kind = if issue.is_none() {
        let types = Types::read(web)?;
        let usable: Vec<_> = types
            .0
            .iter()
            .filter(|row| row["isDisabled"] != true)
            .filter_map(|row| row["name"].as_str())
            .collect();
        let kind = TYPES
            .iter()
            .find(|name| usable.contains(name))
            .or(usable.first())
            .ok_or("This project offers no work item type.")?;
        Some((*kind).to_owned())
    } else {
        None
    };
    if old.title != next.title {
        set(&mut patch, "System.Title", &next.title);
    }
    if old.body != next.body {
        let blank = json!({"System.WorkItemType":kind});
        let fields = current.as_ref().map_or(&blank, |raw| &raw["fields"]);
        let field = body_field(fields);
        if let Some(current) = &current {
            let stored = fields[field].as_str().unwrap_or_default();
            let kept = if api.markdown {
                markdown(current, field)
            } else {
                // Globe wrote this from plain text, or an equal copy of it.
                html(&readable(stored)) == stored
            };
            if !stored.trim().is_empty() && !kept {
                return Err(format!(
                    "This text is stored as HTML, and Globe would lose its formatting. Edit it in {}.",
                    web.connection().service().name()
                ));
            }
        }
        if api.markdown {
            set(&mut patch, field, &next.body);
            patch.push(json!({
                "op":"add","path":format!("/multilineFieldsFormat/{field}"),"value":"Markdown"
            }));
        } else {
            set(&mut patch, field, &html(&next.body));
            note = Some(PLAIN);
        }
    }
    if old.labels != next.labels {
        if next.labels.iter().any(|tag| tag.contains([';', ','])) {
            return Err("Azure DevOps tags cannot contain commas or semicolons.".into());
        }
        set(&mut patch, "System.Tags", &next.labels.join("; "));
    }
    if old.assignees != next.assignees {
        let who = next.assignees.first().map_or("", String::as_str);
        set(&mut patch, "System.AssignedTo", who);
    }
    match kind {
        // The address of a new item holds its type, so the review must cover it as well.
        Some(kind) => Ok(Plan {
            note: Some(match note {
                Some(note) => format!("Type: {kind}. {note}"),
                None => format!("Type: {kind}"),
            }),
            payload: json!({"type":kind,"patch":patch}),
        }),
        None => Ok(Plan {
            payload: Value::Array(patch),
            note: note.map(Into::into),
        }),
    }
}

const PLAIN: &str = "Azure DevOps Server keeps the text as HTML. Globe sends it as plain text.";

pub(super) fn apply(
    web: &Web,
    issue: Option<&Issue>,
    change: &Change,
    payload: &Value,
    authorize: impl FnOnce() -> Result<(), String>,
) -> Result<u64, String> {
    if let (Some(old), Change::Comment(_)) = (issue, change) {
        let api = api(web);
        let format = if api.markdown { "format=markdown&" } else { "" };
        let path = wit(
            web,
            &format!("workItems/{}/comments?{format}{}", old.number, api.comments),
        );
        let sent = web.write("POST", &path, Some(payload), authorize)?;
        if sent["workItemId"] != old.number || number(&sent["id"]).is_err() {
            return Err(UNKNOWN.into());
        }
        return Ok(old.number);
    }
    let result = match issue {
        Some(old) => web.write(
            "PATCH",
            &wit(
                web,
                &format!("workitems/{}?{}", old.number, api(web).version),
            ),
            Some(payload),
            authorize,
        ),
        None => {
            let kind = payload["type"].as_str().ok_or(INVALID)?;
            web.write(
                "POST",
                &wit(
                    web,
                    &format!("workitems/${}?{}", encode(kind), api(web).version),
                ),
                Some(&payload["patch"]),
                authorize,
            )
        }
    }?;
    let id = number(&result["id"]).map_err(|_| UNKNOWN)?;
    if issue.is_some_and(|old| old.number != id) {
        return Err(UNKNOWN.into());
    }
    let fields = &result["fields"];
    let kept = match change {
        Change::Create(next) | Change::Edit(next) => {
            let mut now = tags(&fields["System.Tags"]);
            let mut wanted = next.labels.clone();
            // Azure sorts tags and keeps the spelling of one that exists.
            for list in [&mut now, &mut wanted] {
                list.iter_mut().for_each(|tag| *tag = tag.to_lowercase());
                list.sort_unstable();
            }
            fields["System.Title"] == next.title
                && now == wanted
                && fields["System.AssignedTo"].is_null() == next.assignees.is_empty()
        }
        Change::Move(to) => fields["System.State"] == to.name,
        Change::Comment(_) | Change::SetState(_) => false,
    };
    if !kept {
        return Err(partly(web, id));
    }
    Ok(id)
}
