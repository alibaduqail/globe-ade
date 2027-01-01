//! Bitbucket Cloud pull requests. Atlassian removed its issue tracker and the API for it
//! on 20 August 2026, so a repository has pull requests only.
use super::*;
use serde_json::json;
use url::form_urlencoded::Serializer;

const CLOSED: [&str; 3] = ["MERGED", "DECLINED", "SUPERSEDED"];
const DECLINE: &str = "decline";

fn root(web: &Web) -> String {
    let connection = web.connection();
    format!("/repositories/{}/{}", connection.site(), connection.scope())
}

fn path(web: &Web, number: u64) -> String {
    format!("{}/pullrequests/{number}", root(web))
}

fn person(raw: &Value) -> Option<String> {
    required(&raw["nickname"], 320)
        .or_else(|_| required(&raw["display_name"], 320))
        .ok()
}

fn parse(web: &Web, raw: &Value) -> Result<Issue, String> {
    let number = number(&raw["id"])?;
    let url = web.client().target.url(number);
    if !raw["links"]["html"]["href"]
        .as_str()
        .is_some_and(|found| found.eq_ignore_ascii_case(&url))
    {
        return Err(INVALID.into());
    }
    let status = match raw["state"].as_str() {
        Some("OPEN") if raw["draft"] == true => "Draft",
        Some("OPEN") => "Open",
        Some("MERGED") => "Merged",
        Some("DECLINED") => "Declined",
        Some("SUPERSEDED") => "Superseded",
        _ => return Err(INVALID.into()),
    };
    Ok(Issue {
        id: number.to_string(),
        number,
        url,
        title: required(&raw["title"], 4096)?,
        body: body_of(raw["description"].as_str().unwrap_or_default())?,
        state: if raw["state"] == "OPEN" {
            State::Open
        } else {
            State::Closed
        },
        status: Some(status.into()),
        author: person(&raw["author"]),
        labels: Vec::new(),
        assignees: raw["reviewers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(person)
            .collect(),
        comment_count: raw["comment_count"].as_u64().unwrap_or_default(),
        created_at: required(&raw["created_on"], 60)?,
        updated_at: required(&raw["updated_on"], 60)?,
        closed_at: None,
    })
}

fn viewer(web: &Web) -> Result<(String, String), String> {
    let me = web.get("/user")?;
    Ok((required(&me["uuid"], 128)?, person(&me).ok_or(INVALID)?))
}

fn repository(web: &Web) -> Result<Value, String> {
    let found = web.get(&root(web))?;
    if !found["full_name"]
        .as_str()
        .is_some_and(|name| name.eq_ignore_ascii_case(&web.client().target.repository))
    {
        return Err("This Bitbucket repository moved.".into());
    }
    Ok(found)
}

pub(super) fn identity(web: &Web) -> Result<(String, String, String), String> {
    let repository = repository(web)?;
    let (id, name) = viewer(web)?;
    Ok((required(&repository["uuid"], 128)?, id, name))
}

fn quoted(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

pub(super) fn list(web: &Web, filter: &Filter, page: u32, limit: usize) -> Result<Page, String> {
    if !filter.labels.is_empty() || !filter.assignee.trim().is_empty() {
        return Err(
            "Bitbucket pull requests have no labels or assignees. Use “Assigned to me” for your reviews."
                .into(),
        );
    }
    let mut params = Serializer::new(String::new());
    if filter.state != Some(State::Closed) {
        params.append_pair("state", "OPEN");
    }
    if filter.state != Some(State::Open) {
        for state in CLOSED {
            params.append_pair("state", state);
        }
    }
    let mut all = Vec::new();
    let person = match filter.involvement {
        Involvement::Assigned => Some("reviewers.uuid"),
        Involvement::Authored => Some("author.uuid"),
        Involvement::All | Involvement::Mentioned => None,
    };
    if let Some(person) = person {
        all.push(format!("{person} = {}", quoted(&viewer(web)?.0)));
    }
    let text = filter.query.trim();
    if !text.is_empty() {
        all.push(format!("title ~ {}", quoted(text)));
    }
    if !all.is_empty() {
        params.append_pair("q", &all.join(" AND "));
    }
    let sort = match filter.sort {
        Sort::Updated => "-updated_on",
        Sort::Created => "-created_on",
    };
    params
        .append_pair("sort", sort)
        .append_pair("pagelen", &limit.to_string())
        .append_pair("page", &page.to_string());
    let found = web.get(&format!("{}/pullrequests?{}", root(web), params.finish()))?;
    Ok(Page {
        issues: rows(&found["values"], limit)?
            .iter()
            .map(|raw| parse(web, raw))
            .collect::<Result<_, _>>()?,
        // The address of the next page comes from the answer, so it is never followed.
        more: found["next"].is_string(),
    })
}

pub(super) fn read(web: &Web, number: u64) -> Result<Issue, String> {
    parse(web, &web.get(&path(web, number))?)
}

pub(super) fn comments(web: &Web, number: u64, page: u32) -> Result<(Vec<Comment>, bool), String> {
    let found = web.get(&format!(
        "{}/comments?sort=-created_on&pagelen={COMMENTS}&page={page}",
        path(web, number)
    ))?;
    let comments = rows(&found["values"], COMMENTS)?
        .iter()
        .filter(|row| row["deleted"] != true && row["pending"] != true)
        .map(|row| {
            let text = row["content"]["raw"].as_str().ok_or(INVALID)?;
            Ok(Comment {
                id: row["id"]
                    .as_u64()
                    .filter(|n| *n > 0)
                    .ok_or(INVALID)?
                    .to_string(),
                author: person(&row["user"]),
                body: body_of(&match row["inline"]["path"].as_str() {
                    Some(file) => format!("On {file}\n\n{text}"),
                    None => text.to_owned(),
                })?,
                created_at: required(&row["created_on"], 60)?,
            })
        })
        .collect::<Result<_, String>>()?;
    Ok((comments, found["next"].is_string()))
}

/// Bitbucket cannot reopen a pull request. Merging stays on its page, with its checks.
pub(super) fn moves(issue: &Issue) -> Vec<Move> {
    if issue.state == State::Closed {
        return Vec::new();
    }
    vec![Move {
        id: DECLINE.into(),
        name: "Declined".into(),
        state: State::Closed,
    }]
}

/// A new pull request starts from the branch of this checkout.
fn branches(web: &Web) -> Result<(String, String), String> {
    let workspace = &web.client().workspace;
    let connection = web.connection();
    let here = Connection::suggest(workspace).is_some_and(|(service, site, scope)| {
        service == Service::Bitbucket
            && site.eq_ignore_ascii_case(connection.site())
            && scope.eq_ignore_ascii_case(connection.scope())
    });
    if !here {
        return Err("Open a checkout of this Bitbucket repository to start a pull request.".into());
    }
    // Workspace::check only verifies the folder for an ordinary project.
    // Resolve the actual Git checkout for both the review and publication.
    let checkout = workspace.place().map_err(|_| STALE)?;
    let from = checkout
        .branch
        .as_deref()
        .ok_or("Switch to a branch before opening a pull request.")?
        .to_owned();
    let head = checkout.head()?;
    let into = required(&repository(web)?["mainbranch"]["name"], 512)?;
    if from == into {
        return Err(format!(
            "This checkout is on {into}. Switch to the branch you want to propose."
        ));
    }
    // Ask for the branch first, so that a forgotten push has its own explanation.
    let address = format!("{}/refs/branches/{}", root(web), encode(&from));
    let remote = web.get(&address)
        .map_err(|_| format!("Check your connection and access. Push {from} to Bitbucket before opening a pull request."))?;
    if remote["name"] != from || remote["target"]["hash"] != head {
        return Err(format!(
            "The Bitbucket branch differs from your checkout. Push {from} or update your local branch, then review again."
        ));
    }
    Ok((from, into))
}

pub(super) fn plan(web: &Web, issue: Option<&Issue>, change: &Change) -> Result<Plan, String> {
    let next = match change {
        Change::Create(next) | Change::Edit(next) => next,
        Change::Comment(body) => return Ok(json!({"content":{"raw":body}}).into()),
        Change::Move(to) => {
            if !moves(issue.ok_or(INVALID)?).contains(to) {
                return Err(super::super::write::CHANGED.into());
            }
            return Ok(json!({"action":to.id}).into());
        }
        Change::SetState(_) => return Err(INVALID.into()),
    };
    let old = issue.map(Fields::from).unwrap_or_default();
    if old.labels != next.labels {
        return Err("Bitbucket pull requests have no labels.".into());
    }
    if old.assignees != next.assignees {
        return Err("Change the reviewers in Bitbucket.".into());
    }
    let mut body = json!({});
    if old.title != next.title {
        body["title"] = json!(next.title);
    }
    if old.body != next.body {
        body["description"] = json!(next.body);
    }
    if issue.is_some() {
        return Ok(body.into());
    }
    let (from, into) = branches(web)?;
    body["source"] = json!({"branch":{"name":from}});
    body["destination"] = json!({"branch":{"name":into}});
    Ok(Plan {
        payload: body,
        note: Some(format!("From {from} into {into}")),
    })
}

pub(super) fn apply(
    web: &Web,
    issue: Option<&Issue>,
    change: &Change,
    payload: &Value,
    authorize: impl FnOnce() -> Result<(), String>,
) -> Result<u64, String> {
    let result = match (issue, change) {
        (None, _) => web.write(
            "POST",
            &format!("{}/pullrequests", root(web)),
            Some(payload),
            authorize,
        )?,
        (Some(old), Change::Comment(body)) => {
            let path = format!("{}/comments", path(web, old.number));
            let sent = web.write("POST", &path, Some(payload), authorize)?;
            if sent["id"].as_u64().is_none_or(|n| n == 0) || sent["content"]["raw"] != *body {
                return Err(UNKNOWN.into());
            }
            return Ok(old.number);
        }
        (Some(old), Change::Move(_)) => {
            let path = format!("{}/{DECLINE}", path(web, old.number));
            web.write("POST", &path, None, authorize)?
        }
        (Some(old), _) => web.write("PUT", &path(web, old.number), Some(payload), authorize)?,
    };
    let applied = parse(web, &result).map_err(|_| UNKNOWN)?;
    if issue.is_some_and(|old| old.number != applied.number) {
        return Err(UNKNOWN.into());
    }
    let kept = match change {
        Change::Create(next) | Change::Edit(next) => {
            applied.title == next.title && applied.body.trim_end() == next.body.trim_end()
        }
        Change::Move(_) => applied.status.as_deref() == Some("Declined"),
        Change::Comment(_) | Change::SetState(_) => false,
    };
    if !kept {
        return Err(partly(web, applied.number));
    }
    Ok(applied.number)
}
