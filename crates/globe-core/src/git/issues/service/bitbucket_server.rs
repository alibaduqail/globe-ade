//! Pull requests on a Bitbucket Data Center or Server of the user's own, over its REST API
//! 1.0. Nearly every shape differs from Bitbucket Cloud: offsets instead of pages, times in
//! milliseconds, a version on every change, comments inside the activity, and no endpoint that
//! names the signed-in account.
use super::*;
use serde_json::json;
use std::{cmp::Reverse, collections::HashSet};
use url::form_urlencoded::Serializer;

const API: &str = "/rest/api/1.0";
const DECLINE: &str = "decline";
/// Bitbucket names the account of a token only in this header of its answers.
const ACCOUNT: &str = "X-AUSERNAME";

fn names<'a>(web: &'a Web<'_>) -> (&'a str, &'a str) {
    web.connection().scope().split_once('/').unwrap_or_default()
}

fn root(web: &Web) -> String {
    let (project, repository) = names(web);
    format!("{API}/projects/{project}/repos/{repository}")
}

fn path(web: &Web, number: u64) -> String {
    format!("{}/pull-requests/{number}", root(web))
}

fn person(raw: &Value) -> Option<String> {
    required(&raw["name"], 320)
        .or_else(|_| required(&raw["displayName"], 320))
        .ok()
}

/// Milliseconds since 1970, written as RFC 3339.
fn date(raw: &Value) -> Result<String, String> {
    let ms = raw.as_i64().ok_or(INVALID)?;
    jiff::Timestamp::from_millisecond(ms)
        .map(|at| at.to_string())
        .map_err(|_| INVALID.into())
}

/// Whether an answer is about this repository. Its links are never followed or shown.
fn here(web: &Web, repository: &Value) -> bool {
    let (project, name) = names(web);
    repository["slug"]
        .as_str()
        .is_some_and(|slug| slug.eq_ignore_ascii_case(name))
        && repository["project"]["key"]
            .as_str()
            .is_some_and(|key| key.eq_ignore_ascii_case(project))
}

fn reviewers(raw: &Value) -> impl Iterator<Item = &Value> {
    raw["reviewers"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|reviewer| &reviewer["user"])
}

fn parse(web: &Web, raw: &Value) -> Result<Issue, String> {
    let number = number(&raw["id"])?;
    if !here(web, &raw["toRef"]["repository"]) {
        return Err(INVALID.into());
    }
    let status = match raw["state"].as_str() {
        Some("OPEN") if raw["draft"] == true => "Draft",
        Some("OPEN") => "Open",
        Some("MERGED") => "Merged",
        Some("DECLINED") => "Declined",
        _ => return Err(INVALID.into()),
    };
    Ok(Issue {
        id: number.to_string(),
        number,
        url: web.client().target.url(number),
        title: required(&raw["title"], 4096)?,
        body: body_of(raw["description"].as_str().unwrap_or_default())?,
        state: if raw["state"] == "OPEN" {
            State::Open
        } else {
            State::Closed
        },
        status: Some(status.into()),
        author: person(&raw["author"]["user"]),
        labels: Vec::new(),
        assignees: reviewers(raw).filter_map(person).collect(),
        comment_count: raw["properties"]["commentCount"]
            .as_u64()
            .unwrap_or_default(),
        created_at: date(&raw["createdDate"])?,
        updated_at: date(&raw["updatedDate"])?,
        closed_at: date(&raw["closedDate"]).ok(),
    })
}

/// The repository, and the account that the header of its answer names.
fn repository(web: &Web) -> Result<(Value, String), String> {
    let (found, account) = web.get_with(&root(web), ACCOUNT)?;
    if !here(web, &found) {
        return Err("This Bitbucket repository moved.".into());
    }
    let account = account.ok_or(
        "Bitbucket did not name the account of this token. Check the token under Tracker.",
    )?;
    Ok((found, account))
}

pub(super) fn identity(web: &Web) -> Result<(String, String, String), String> {
    let (repository, account) = repository(web)?;
    Ok((
        number(&repository["id"])?.to_string(),
        account.clone(),
        account,
    ))
}

pub(super) fn list(web: &Web, filter: &Filter, skip: usize, limit: usize) -> Result<Page, String> {
    if !filter.labels.is_empty() || !filter.assignee.trim().is_empty() {
        return Err(
            "Bitbucket pull requests have no labels or assignees. Use “Assigned to me” for your reviews."
                .into(),
        );
    }
    if filter.sort == Sort::Created {
        return Err("Bitbucket Data Center sorts pull requests by their latest update.".into());
    }
    let mut params = Serializer::new(String::new());
    let role = match filter.involvement {
        Involvement::Assigned => Some("REVIEWER"),
        Involvement::Authored => Some("AUTHOR"),
        Involvement::All | Involvement::Mentioned => None,
    };
    if let Some(role) = role {
        params
            .append_pair("username.1", &repository(web)?.1)
            .append_pair("role.1", role);
    }
    let text = filter.query.trim();
    if !text.is_empty() {
        params.append_pair("filterText", text);
    }
    params.append_pair("order", "NEWEST");
    let params = params.finish();
    let ask = |state: &str, start: usize, size: usize| -> Result<(Vec<Value>, bool), String> {
        let found = web.get(&format!(
            "{}/pull-requests?{params}&state={state}&start={start}&limit={size}",
            root(web)
        ))?;
        if found["start"] != start {
            return Err(INVALID.into());
        }
        // The next page is asked for by its offset, never by an address in the answer.
        let last = found["isLastPage"].as_bool().ok_or(INVALID)?;
        Ok((rows(&found["values"], size)?.clone(), !last))
    };
    let (found, more) = match filter.state {
        None => ask("ALL", skip, limit)?,
        Some(State::Open) => ask("OPEN", skip, limit)?,
        // A server lists merged and declined pull requests apart. Both lists are read up to
        // this page and interleaved by their latest update.
        Some(State::Closed) => {
            let (mut all, mut more) = (Vec::new(), false);
            for state in ["MERGED", "DECLINED"] {
                let (page, later) = ask(state, 0, skip + limit)?;
                more |= later;
                all.extend(page);
            }
            all.sort_by_key(|raw| Reverse((raw["updatedDate"].as_i64(), raw["id"].as_u64())));
            more |= all.len() > skip + limit;
            (all.into_iter().skip(skip).take(limit).collect(), more)
        }
    };
    Ok(Page {
        issues: found
            .iter()
            .map(|raw| parse(web, raw))
            .collect::<Result<_, _>>()?,
        more,
    })
}

fn raw(web: &Web, number: u64) -> Result<Value, String> {
    web.get(&format!("{}?withProperties=true", path(web, number)))
}

pub(super) fn read(web: &Web, number: u64) -> Result<Issue, String> {
    parse(web, &raw(web, number)?)
}

/// The activity of a pull request holds its comments, newest first, with their replies
/// inside them.
pub(super) fn comments(
    web: &Web,
    number: u64,
    skip: usize,
) -> Result<(Vec<Comment>, bool), String> {
    let found = web.get(&format!(
        "{}/activities?start={skip}&limit={COMMENTS}",
        path(web, number)
    ))?;
    let (mut comments, mut seen) = (Vec::new(), HashSet::new());
    for row in rows(&found["values"], COMMENTS)? {
        if row["action"] != "COMMENTED" || row["commentAction"] != "ADDED" {
            continue;
        }
        let file = row["commentAnchor"]["path"].as_str();
        thread(&row["comment"], file, 0, &mut seen, &mut comments)?;
    }
    Ok((comments, found["isLastPage"] == false))
}

/// A reply is newer than what it answers, so among the newest first it comes before it.
fn thread(
    raw: &Value,
    file: Option<&str>,
    depth: usize,
    seen: &mut HashSet<u64>,
    out: &mut Vec<Comment>,
) -> Result<(), String> {
    let id = number(&raw["id"])?;
    if depth > 10 || out.len() >= 200 || !seen.insert(id) {
        return Ok(());
    }
    for reply in raw["comments"].as_array().into_iter().flatten().rev() {
        thread(reply, None, depth + 1, seen, out)?;
    }
    let text = raw["text"].as_str().ok_or(INVALID)?;
    out.push(Comment {
        id: id.to_string(),
        author: person(&raw["author"]),
        body: body_of(&match file {
            Some(file) => format!("On {file}\n\n{text}"),
            None => text.to_owned(),
        })?,
        created_at: date(&raw["createdDate"])?,
    });
    Ok(())
}

/// A new pull request starts from the branch of this checkout, which must already be on the
/// server at the same commit.
fn branches(web: &Web) -> Result<(String, String), String> {
    let workspace = &web.client().workspace;
    let (project, name) = names(web);
    if !store::cloned(workspace, project, name) {
        return Err("Open a checkout of this Bitbucket repository to start a pull request.".into());
    }
    let checkout = workspace.place().map_err(|_| STALE)?;
    let from = checkout
        .branch
        .as_deref()
        .ok_or("Switch to a branch before opening a pull request.")?
        .to_owned();
    let head = checkout.head()?;
    let main = web.get(&format!("{}/branches/default", root(web)))?;
    let into = required(&main["displayId"], 512)?;
    if main["id"] != format!("refs/heads/{into}") {
        return Err(INVALID.into());
    }
    if from == into {
        return Err(format!(
            "This checkout is on {into}. Switch to the branch you want to propose."
        ));
    }
    let query = Serializer::new(String::new())
        .append_pair("filterText", &from)
        .append_pair("limit", "100")
        .finish();
    let found = web
        .get(&format!("{}/branches?{query}", root(web)))
        .map_err(|_| {
            format!("Check your connection and access. Push {from} to Bitbucket before opening a pull request.")
        })?;
    let wanted = format!("refs/heads/{from}");
    let Some(branch) = rows(&found["values"], 100)?
        .iter()
        .find(|branch| branch["id"] == wanted)
    else {
        return Err(format!(
            "Push {from} to Bitbucket before opening a pull request."
        ));
    };
    if branch["latestCommit"] != head {
        return Err(format!(
            "The Bitbucket branch differs from your checkout. Push {from} or update your local branch, then review again."
        ));
    }
    Ok((from, into))
}

fn version(current: &Value) -> Result<u64, String> {
    current["version"].as_u64().ok_or_else(|| INVALID.into())
}

pub(super) fn plan(web: &Web, issue: Option<&Issue>, change: &Change) -> Result<Plan, String> {
    let next = match change {
        Change::Create(next) | Change::Edit(next) => next,
        Change::Comment(body) => return Ok(json!({"text":body}).into()),
        Change::Move(to) => {
            let issue = issue.ok_or(INVALID)?;
            if !bitbucket::moves(issue).contains(to) {
                return Err(super::super::write::CHANGED.into());
            }
            // Bitbucket refuses it if the pull request changed since this version.
            return Ok(json!({"version":version(&raw(web, issue.number)?)?}).into());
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
    if let Some(issue) = issue {
        let current = raw(web, issue.number)?;
        // An update sets the reviewers as well, so it names the ones there are now.
        let keep = reviewers(&current)
            .map(|user| Ok(json!({"user":{"name":required(&user["name"], 320)?}})))
            .collect::<Result<Vec<_>, String>>()?;
        return Ok(json!({
            "version":version(&current)?,
            "title":next.title,
            "description":next.body,
            "reviewers":keep,
        })
        .into());
    }
    let (from, into) = branches(web)?;
    let (project, name) = names(web);
    let place = json!({"slug":name,"project":{"key":project}});
    Ok(Plan {
        payload: json!({
            "title":next.title,
            "description":next.body,
            "fromRef":{"id":format!("refs/heads/{from}"),"repository":place},
            "toRef":{"id":format!("refs/heads/{into}"),"repository":place},
        }),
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
            &format!("{}/pull-requests", root(web)),
            Some(payload),
            authorize,
        )?,
        (Some(old), Change::Comment(body)) => {
            let path = format!("{}/comments", path(web, old.number));
            let sent = web.write("POST", &path, Some(payload), authorize)?;
            if number(&sent["id"]).is_err() || sent["text"] != *body {
                return Err(UNKNOWN.into());
            }
            return Ok(old.number);
        }
        (Some(old), Change::Move(_)) => {
            let version = version(payload)?;
            let path = format!("{}/{DECLINE}?version={version}", path(web, old.number));
            web.write("POST", &path, Some(payload), authorize)?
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
