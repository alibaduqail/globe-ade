//! Project GitHub records into the fields returned by T3's pullRequests toolkit.
use super::{Artifact, INVALID, Value, content::clean, fields, github, identity, json, text};
use std::fmt::Write as _;

fn actor(value: &Value) -> Option<String> {
    value["author"]["login"].as_str().map(|s| clean(s, 128))
}

fn state(pr: &Value) -> Result<&'static str, String> {
    match pr["state"].as_str() {
        Some("OPEN") => Ok("open"),
        Some("CLOSED") => Ok("closed"),
        Some("MERGED") => Ok("merged"),
        _ => Err(INVALID.into()),
    }
}

fn brief(repo: &str, pr: &Value) -> Result<Value, String> {
    let mut result = identity(repo, pr)?;
    let data = json!({"title":text(&pr["title"],1024),"author":actor(pr),"headBranch":text(&pr["headRefName"],512),
        "baseBranch":text(&pr["baseRefName"],512),"state":state(pr)?,"isDraft":pr["isDraft"].as_bool().ok_or(INVALID)?});
    if let (Value::Object(target), Value::Object(fields)) = (&mut result, data) {
        target.extend(fields);
    }
    Ok(result)
}

fn rollup(pr: &Value) -> &Value {
    &pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]
}

pub(super) fn list(
    repo: &str,
    data: &Value,
    involvement: &str,
    query: Option<&str>,
) -> Result<Value, String> {
    let pulls = &data["repository"]["pullRequests"];
    let viewer = data["viewer"]["login"].as_str().ok_or(INVALID)?;
    let query = query.map(str::to_lowercase);
    let mut results = Vec::new();
    let me = |value: &Value| {
        value
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case(viewer))
    };
    for pr in fields(pulls) {
        let include = match involvement {
            "authored" => me(&pr["author"]["login"]),
            "reviewing" => {
                fields(&pr["reviewRequests"])
                    .iter()
                    .any(|r| me(&r["requestedReviewer"]["login"]))
                    || fields(&pr["reviews"])
                        .iter()
                        .any(|r| me(&r["author"]["login"]))
            }
            _ => true,
        };
        if !include {
            continue;
        }
        let mut row = brief(repo, pr)?;
        if query.as_ref().is_some_and(|q| {
            !["title", "headBranch", "baseBranch", "author"]
                .iter()
                .any(|key| {
                    row[*key]
                        .as_str()
                        .is_some_and(|s| s.to_lowercase().contains(q))
                })
                && row["number"].as_u64() != q.trim_start_matches('#').parse::<u64>().ok()
        }) {
            continue;
        }
        row["reviewDecision"] = json!(match pr["reviewDecision"].as_str() {
            Some("APPROVED") => Some("approved"),
            Some("CHANGES_REQUESTED") => Some("changes-requested"),
            Some("REVIEW_REQUIRED") => Some("review-required"),
            _ => None,
        });
        row["checksState"] = json!(match rollup(pr)["state"].as_str() {
            Some("SUCCESS") => Some("passing"),
            Some("FAILURE" | "ERROR") => Some("failing"),
            Some(_) => Some("pending"),
            None => None,
        });
        row["updatedAt"] = json!(text(&pr["updatedAt"], 64));
        if let Value::Object(row) = &mut row {
            row.remove("host");
            row.remove("repository");
        }
        results.push(row);
    }
    let more = pulls["pageInfo"]["hasNextPage"] == true;
    let cursor = if more {
        Some(
            pulls["pageInfo"]["endCursor"]
                .as_str()
                .filter(|s| s.len() <= 512)
                .ok_or(INVALID)?,
        )
    } else {
        None
    };
    let mut result = json!({"pullRequests":results,"truncated":more,"nextCursor":cursor});
    if query.is_some() || involvement != "all" {
        result["note"] =
            json!("Filters apply to this page. Follow nextCursor for more matching pull requests.");
    }
    Ok(result)
}

pub(super) fn runs(pr: &Value) -> &[Value] {
    fields(&rollup(pr)["contexts"])
}
pub(super) fn name(run: &Value) -> &str {
    run["name"]
        .as_str()
        .or(run["context"].as_str())
        .unwrap_or("Unknown check")
}
pub(super) fn url(repo: &str, run: &Value) -> Option<String> {
    let raw = run["detailsUrl"].as_str().or(run["targetUrl"].as_str())?;
    let path = raw.split(['?', '#']).next()?;
    let prefix = format!("https://github.com/{repo}/actions/runs/");
    let suffix = path.get(prefix.len()..)?;
    if !path.get(..prefix.len())?.eq_ignore_ascii_case(&prefix) || path.len() > 512 {
        return None;
    }
    let mut parts = suffix.split('/');
    parts.next()?.parse::<u64>().ok()?;
    if let Some(label) = parts.next() {
        if label != "job" {
            return None;
        }
        parts.next()?.parse::<u64>().ok()?;
        if parts.next().is_some() {
            return None;
        }
    }
    Some(path.into())
}

fn status(run: &Value) -> &'static str {
    match run["conclusion"].as_str().or(run["state"].as_str()) {
        Some("SUCCESS") => "success",
        Some("SKIPPED") => "skipped",
        Some("NEUTRAL") => "neutral",
        Some("ACTION_REQUIRED") => "action-required",
        Some("CANCELLED") => "cancelled",
        Some("PENDING" | "EXPECTED") | None => "pending",
        _ => "failure",
    }
}
pub(super) fn failed(run: &Value) -> bool {
    matches!(status(run), "failure" | "cancelled" | "action-required")
}

pub(super) fn summary(repo: &str, pr: &Value, include_runs: bool) -> Result<Value, String> {
    let mut output = brief(repo, pr)?;
    let mut checks = json!({"passed":0,"pending":0,"neutral":0,"skipped":0,"failed":[]});
    let mut failures = Vec::new();
    let mut listed = Vec::new();
    for run in runs(pr) {
        let label = clean(name(run), 256);
        let state = status(run);
        if failed(run) {
            failures.push(label.clone());
        } else {
            let key = if state == "success" { "passed" } else { state };
            checks[key] = json!(checks[key].as_u64().unwrap_or(0) + 1);
        }
        if include_runs {
            listed.push(json!({"name":label,"status":state,"url":url(repo,run),
            "description":run["description"].as_str().map(|s|clean(s,512))}));
        }
    }
    checks["failed"] = json!(failures);
    if rollup(pr)["contexts"]["pageInfo"]["hasNextPage"] == true {
        checks["incomplete"] = json!(true);
    }
    let threads = &pr["reviewThreads"];
    output["headSha"] = json!(text(&pr["headRefOid"], 64));
    output["mergeability"] = json!(match pr["mergeable"].as_str() {
        Some("MERGEABLE") => "mergeable",
        Some("CONFLICTING") => "conflicting",
        _ => "unknown",
    });
    output["behindBy"] = Value::Null;
    output["autoMergeEnabled"] = json!(
        !pr["autoMergeRequest"].is_null()
            || !pr["stackAuto"].is_null()
            || pr["isInMergeQueue"] == true
    );
    if let Some(stack) = github::Stack::read(pr, repo) {
        let layers:Vec<_> = stack.layers.iter().map(|layer| {
            use github::Stage;
            let state=match layer.stage {
                Stage::Open|Stage::Draft=>"open",
                Stage::Merged=>"merged",
                Stage::Closed=>"closed",
            };
            json!({"number":layer.number,"headSha":layer.head,"headBranch":clean(&layer.branch,256),
                "title":clean(&layer.title,256),"state":state,"isDraft":layer.stage==Stage::Draft})
        }).collect();
        output["stack"] = json!({"number":stack.number,"position":stack.position,"base":clean(&stack.base,256),"layers":layers});
    } else if !pr["stack"].is_null() {
        output["stackIncomplete"] = json!(true);
    }
    output["checks"] = checks;
    output["unresolvedThreads"] = json!(
        fields(threads)
            .iter()
            .filter(|t| t["isResolved"] == false)
            .count()
    );
    if threads["pageInfo"]["hasPreviousPage"] == true {
        output["unresolvedThreadsTruncated"] = json!(true);
    }
    if include_runs {
        output["checkRuns"] = Value::Array(listed);
    }
    Ok(output)
}

fn comment(note: &Value) -> Value {
    let mut result = json!({"body":text(&note["body"],2048),"author":actor(note),"createdAt":text(&note["createdAt"],64)});
    if note["lastEditedAt"].is_string() {
        result["editedAt"] = json!(text(&note["lastEditedAt"], 64));
    }
    result
}

pub(super) fn conversation(
    pr: &Value,
    comments: bool,
    threads: bool,
    resolved: bool,
    offset: usize,
    head: &str,
) -> Value {
    const PAGE: usize = 8;
    let mut dialogue = Vec::new();
    let mut review_threads = Vec::new();
    let mut truncated = false;
    if comments {
        for (kind, group) in [
            ("issue-comment", &pr["comments"]),
            ("review", &pr["reviews"]),
        ] {
            truncated |= group["pageInfo"]["hasPreviousPage"] == true;
            for note in fields(group)
                .iter()
                .filter(|note| note["isMinimized"] != true && note["state"] != "PENDING")
            {
                let mut item = comment(note);
                item["id"] = json!(text(&note["id"], 256));
                item["kind"] = json!(kind);
                item["path"] = Value::Null;
                item["reviewState"] = json!(note["state"].as_str().map(|s| clean(s, 64)));
                truncated |= note["body"].as_str().is_some_and(|s| s.len() > 2048);
                dialogue.push(item);
            }
        }
        dialogue.sort_by(|a, b| b["createdAt"].as_str().cmp(&a["createdAt"].as_str()));
    }
    if threads {
        let group = &pr["reviewThreads"];
        truncated |= group["pageInfo"]["hasPreviousPage"] == true;
        for thread in fields(group)
            .iter()
            .rev()
            .filter(|t| resolved || t["isResolved"] == false)
        {
            let group = &thread["comments"];
            let notes: Vec<_> = fields(group)
                .iter()
                .filter(|note| note["isMinimized"] != true)
                .map(comment)
                .collect();
            let more = group["pageInfo"]["hasPreviousPage"] == true;
            truncated |= more
                || fields(group)
                    .iter()
                    .any(|note| note["body"].as_str().is_some_and(|s| s.len() > 2048));
            review_threads.push(json!({"id":text(&thread["id"],256),"path":text(&thread["path"],512),
                "line":thread["line"].as_i64(),"isResolved":thread["isResolved"]==true,"isOutdated":thread["isOutdated"]==true,"comments":notes,"moreComments":more}));
        }
    }
    let next = offset + PAGE;
    let more = dialogue.len().max(review_threads.len()) > next;
    let kind = match (threads, comments) {
        (true, true) => "conversation",
        (true, false) => "threads",
        _ => "comments",
    };
    let mut output = json!({"nextCursor":more.then(||format!("{kind}:{head}:{next}")),"truncated":truncated||more});
    if threads {
        output["reviewThreads"] =
            Value::Array(review_threads.into_iter().skip(offset).take(PAGE).collect());
    }
    if comments {
        output["comments"] = Value::Array(dialogue.into_iter().skip(offset).take(PAGE).collect());
    }
    output
}

pub(super) fn diff(changes: Vec<github::Change>, count: u64, head: &str, page: u32) -> Value {
    const BYTES: usize = 64 << 10;
    let mut patch = String::new();
    let mut files = String::new();
    let mut truncated = false;
    for change in changes {
        let path = clean(&change.path, 512).replace(['\n', '\t'], " ");
        let _ = writeln!(
            files,
            "{}\t{}\t{}",
            change.additions, change.deletions, path
        );
        truncated |= !change.complete;
        let left = BYTES.saturating_sub(patch.len());
        if left == 0 {
            truncated = true;
            continue;
        }
        if let Some(hunks) = change.patch {
            let previous = change
                .previous
                .as_deref()
                .map(|s| clean(s, 512))
                .unwrap_or_else(|| path.clone());
            let value = format!("--- a/{previous}\n+++ b/{path}\n{}\n", clean(&hunks, left));
            truncated |= hunks.len() > left || value.len() > left;
            patch.push_str(&value[..value.floor_char_boundary(left.min(value.len()))]);
        }
    }
    let next = (u64::from(page) + 1) * github::FILES_PER_PAGE < count;
    json!({"files":files,"patch":patch,"truncated":truncated,"nextCursor":next.then(||format!("diff:{head}:{}",page+1))})
}

pub(super) fn artifacts(rows: &Value, head: &str, page: u32, selector: Option<&Artifact>) -> Value {
    let rows = rows.as_array().map_or(&[][..], Vec::as_slice);
    let mut items = Vec::new();
    for row in rows {
        let selected = match selector {
            None => true,
            Some(Artifact::Number(n)) => row["number"].as_u64() == Some(*n),
            Some(Artifact::Name(name)) => row["name"].as_str() == Some(name),
        };
        if !selected {
            continue;
        }
        let mut item = json!({"number":row["number"].as_u64(),"name":text(&row["name"],256),"type":text(&row["type"],64),
            "updatedAt":text(&row["updated_at"],64),"commitSha":row["commit_oid"].as_str().map(|s|clean(s,64))});
        if selector.is_some() {
            item["body"] = json!(text(&row["body"], 16 << 10));
            if row["body"].as_str().is_some_and(|s| s.len() > 16 << 10) {
                item["truncated"] = json!(true);
            }
        }
        items.push(item);
    }
    let more = rows.len() == 5 && (selector.is_none() || items.is_empty());
    json!({"items":items,"nextCursor":more.then(||format!("artifacts:{head}:{}",page+1))})
}
