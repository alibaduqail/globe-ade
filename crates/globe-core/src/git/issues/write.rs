use super::*;
use serde_json::json;

pub(super) const CHANGED: &str =
    "The issue, repository or signed-in account changed. Refresh and review the change again.";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fields {
    pub title: String,
    pub body: String,
    pub labels: Vec<String>,
    pub assignees: Vec<String>,
}

impl From<&Issue> for Fields {
    fn from(issue: &Issue) -> Self {
        Self {
            title: issue.title.clone(),
            body: issue.body.clone(),
            labels: issue.labels.clone(),
            assignees: issue.assignees.clone(),
        }
    }
}

pub enum Change {
    Create(Fields),
    Edit(Fields),
    Comment(String),
    SetState(State),
    /// To one of the tracker's own states, as [`Detail`] offered it.
    Move(Move),
}

#[derive(PartialEq, Eq)]
pub(super) struct Identity {
    pub(super) repository: String,
    pub(super) viewer: (String, String),
}

/// Consuming a review can submit its exact change once. A retry needs a fresh review.
pub struct Review {
    pub(super) client: Client,
    pub(super) identity: Identity,
    pub(super) issue: Option<Issue>,
    pub(super) change: Change,
    pub(super) payload: Value,
    pub(super) note: Option<String>,
}

pub(super) fn validate_body(body: &str) -> Result<(), String> {
    if body.len() > 65_536 || body.contains('\0') {
        return Err("Use at most 65,536 bytes and remove any null characters.".into());
    }
    Ok(())
}

fn same_names(first: &[String], second: &[String]) -> bool {
    first.len() == second.len()
        && first
            .iter()
            .all(|a| second.iter().any(|b| a.eq_ignore_ascii_case(b)))
}

pub(super) fn repeated(names: &[String]) -> bool {
    names.iter().enumerate().any(|(at, name)| {
        names[..at]
            .iter()
            .any(|other| other.eq_ignore_ascii_case(name))
    })
}

impl Requests<'_> {
    fn identity(&self) -> Result<Identity, String> {
        let target = &self.client.target;
        let repo = self.get(&target.path())?;
        let name = if target.host == Host::GitLab {
            "path_with_namespace"
        } else {
            "full_name"
        };
        if !repo[name]
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case(&target.repository))
            || repo["archived"] == true
            || repo["has_issues"] == false
        {
            return Err("This repository moved, is archived or has issues turned off.".into());
        }
        Ok(Identity {
            repository: repo["id"]
                .as_u64()
                .filter(|n| *n > 0)
                .ok_or(INVALID)?
                .to_string(),
            viewer: self.viewer()?,
        })
    }

    fn gitlab_assignees(&self, names: &[String]) -> Result<Vec<u64>, String> {
        let mut ids = Vec::new();
        for name in names {
            let users = self.get(&format!("users?username={name}"))?;
            let id = users
                .as_array()
                .and_then(|list| {
                    list.iter().find(|u| {
                        u["username"]
                            .as_str()
                            .is_some_and(|s| s.eq_ignore_ascii_case(name))
                    })
                })
                .and_then(|user| user["id"].as_u64())
                .filter(|id| *id > 0)
                .ok_or("GitLab could not match an assignee. Check the usernames.")?;
            ids.push(id);
        }
        Ok(ids)
    }

    fn forgejo_labels(&self, names: &[String]) -> Result<Vec<u64>, String> {
        let target = self.client.target();
        let owner = target.repository.split_once('/').ok_or(INVALID)?.0;
        let mut ids = vec![None; names.len()];
        let missing = "Check the label names against this repository and organization.";
        for path in [target.path(), format!("orgs/{owner}")] {
            for page in 1..=10 {
                if ids.iter().all(Option::is_some) {
                    break;
                }
                let response = self
                    .get(&format!("{path}/labels?limit=50&page={page}"))
                    .map_err(|_| missing)?;
                if response.is_null() {
                    break;
                }
                let labels = response
                    .as_array()
                    .filter(|rows| rows.len() <= 50)
                    .ok_or(INVALID)?;
                for label in labels {
                    if let Some(index) = names.iter().position(|name| label["name"] == *name)
                        && ids[index].is_none()
                    {
                        ids[index] = Some(label["id"].as_u64().filter(|n| *n > 0).ok_or(INVALID)?);
                    }
                }
                if labels.len() < 50 {
                    break;
                }
            }
        }
        ids.into_iter()
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| missing.into())
    }

    fn fields(&self, old: Option<&Issue>, next: &Fields) -> Result<Value, String> {
        let host = self.client.target.host;
        let gitlab = host == Host::GitLab;
        let mut body = json!({});
        if old.is_none_or(|i| i.title != next.title) {
            if next.title.trim().is_empty()
                || next.title.chars().count() > 1024
                || next.title.chars().any(char::is_control)
            {
                return Err("Use a one-line title with 1 to 1,024 characters.".into());
            }
            body["title"] = json!(next.title);
        }
        if old.is_none_or(|i| i.body != next.body) {
            validate_body(&next.body)?;
            body[if gitlab { "description" } else { "body" }] = json!(next.body);
        }
        if old.map_or(!next.labels.is_empty(), |i| {
            !same_names(&i.labels, &next.labels)
        }) {
            if next.labels.len() > 50
                || repeated(&next.labels)
                || next.labels.iter().any(|l| {
                    l.trim().is_empty()
                        || l.len() > 512
                        || l.chars().any(char::is_control)
                        || (gitlab && l.contains(','))
                })
            {
                return Err("Use up to 50 valid label names.".into());
            }
            body["labels"] = match host {
                Host::GitHub => json!(next.labels),
                Host::GitLab => json!(next.labels.join(",")),
                _ => {
                    if old.is_some_and(|i| {
                        i.title != next.title
                            || i.body != next.body
                            || !same_names(&i.assignees, &next.assignees)
                    }) {
                        return Err(
                            "On this tracker, save label edits separately from other changes."
                                .into(),
                        );
                    }
                    json!(self.forgejo_labels(&next.labels)?)
                }
            }
        }
        if old.map_or(!next.assignees.is_empty(), |i| {
            !same_names(&i.assignees, &next.assignees)
        }) {
            if next.assignees.len() > 25
                || repeated(&next.assignees)
                || next.assignees.iter().any(|s| {
                    s.is_empty()
                        || s.len() > 320
                        || !s
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                })
            {
                return Err("Use up to 25 assignee usernames.".into());
            }
            if gitlab {
                body["assignee_ids"] = json!(self.gitlab_assignees(&next.assignees)?);
            } else {
                body["assignees"] = json!(next.assignees);
            }
        }
        if body == json!({}) {
            return Err("Make a change before reviewing.".into());
        }
        Ok(body)
    }

    fn payload(&self, issue: Option<&Issue>, change: &Change) -> Result<Value, String> {
        match (issue, change) {
            (None, Change::Create(fields)) | (Some(_), Change::Edit(fields)) => {
                self.fields(issue, fields)
            }
            (Some(_), Change::Comment(body)) => {
                if body.trim().is_empty() {
                    return Err("Write a comment first.".into());
                }
                validate_body(body)?;
                Ok(json!({"body":body}))
            }
            (Some(old), Change::SetState(state)) if old.state != *state => {
                if self.client.target.host == Host::GitLab {
                    Ok(json!({"state_event":if *state==State::Open {"reopen"} else {"close"}}))
                } else {
                    Ok(json!({"state":state}))
                }
            }
            _ => Err(CHANGED.into()),
        }
    }
}

impl Client {
    /// A write review needs the issue itself without its comments and related pull requests.
    pub fn issue(&self, number: u64, stop: &Stop) -> Result<Issue, String> {
        let issue = match self.web(stop)? {
            Some(web) => web.issue(number)?,
            None => self.requests(stop).issue(number)?,
        };
        self.verify()?;
        Ok(issue)
    }

    pub fn review(
        &self,
        issue: Option<&Issue>,
        change: Change,
        stop: &Stop,
    ) -> Result<Review, String> {
        if issue.is_some_and(|i| i.url != self.target.url(i.number)) {
            return Err(CHANGED.into());
        }
        if let Some(web) = self.web(stop)? {
            return web.review(issue, change);
        }
        let requests = self.requests(stop);
        let payload = requests.payload(issue, &change)?;
        let identity = requests.identity()?;
        self.verify()?;
        Ok(Review {
            client: self.clone(),
            identity,
            issue: issue.cloned(),
            change,
            payload,
            note: None,
        })
    }
}

impl Review {
    pub fn viewer(&self) -> &str {
        &self.identity.viewer.1
    }

    pub fn change(&self) -> &Change {
        &self.change
    }

    /// What the change decides beyond the fields, such as the type of a new issue.
    pub fn note(&self) -> Option<&str> {
        self.note.as_deref()
    }

    pub fn publish(self) -> Result<u64, String> {
        self.publish_if(|| Ok(()))
    }

    pub fn publish_if(self, authorize: impl FnOnce() -> Result<(), String>) -> Result<u64, String> {
        let stop = Stop::default();
        if let Some(web) = self.client.web(&stop)? {
            return web.publish(&self, authorize);
        }
        let requests = self.client.requests(&stop);
        let target = &self.client.target;
        let gitlab = target.host == Host::GitLab;
        if requests.payload(self.issue.as_ref(), &self.change)? != self.payload {
            return Err(CHANGED.into());
        }
        if let Some(old) = &self.issue
            && requests.issue(old.number)? != *old
        {
            return Err(CHANGED.into());
        }
        if requests.identity()? != self.identity {
            return Err(CHANGED.into());
        }
        let mut path = format!("{}/issues", target.path());
        if let Some(old) = &self.issue {
            path.push_str(&format!("/{}", old.number));
            // Forgejo replaces labels on a separate endpoint. Each review authorizes one write.
            if matches!(target.host, Host::Codeberg | Host::Gitea)
                && let Change::Edit(fields) = &self.change
                && self.payload["labels"].is_array()
            {
                let labels = requests.api_if(
                    "PUT",
                    &format!("{path}/labels"),
                    Some(&self.payload),
                    authorize,
                )?;
                let applied = super::read::names(&labels, "name").map_err(|_| UNKNOWN)?;
                if !same_names(&fields.labels, &applied) {
                    return Err(UNKNOWN.into());
                }
                return Ok(old.number);
            }
        }
        let method = match &self.change {
            Change::Create(_) => "POST",
            Change::Comment(_) => {
                path.push_str(if gitlab { "/notes" } else { "/comments" });
                "POST"
            }
            Change::Move(_) => return Err(CHANGED.into()),
            Change::Edit(_) | Change::SetState(_) => {
                if gitlab {
                    "PUT"
                } else {
                    "PATCH"
                }
            }
        };
        let result = requests.api_if(method, &path, Some(&self.payload), authorize)?;
        if let Change::Comment(body) = &self.change {
            let issue = self.issue.as_ref().ok_or(CHANGED)?;
            if result["id"].as_u64().is_none_or(|n| n == 0)
                || result["body"].as_str() != Some(body)
                || !target.comment_for(issue, &result)
            {
                return Err(UNKNOWN.into());
            }
            return Ok(issue.number);
        }
        let applied = target.issue(&result).map_err(|_| UNKNOWN)?;
        if self
            .issue
            .is_some_and(|old| old.id != applied.id || old.number != applied.number)
        {
            return Err(UNKNOWN.into());
        }
        match self.change {
            Change::Create(fields) | Change::Edit(fields) => {
                if (!self.payload["title"].is_null() && applied.title != fields.title)
                    || ((!self.payload["description"].is_null() || !self.payload["body"].is_null())
                        && applied.body != fields.body)
                    || (!self.payload["labels"].is_null()
                        && !same_names(&fields.labels, &applied.labels))
                    || ((!self.payload["assignees"].is_null()
                        || !self.payload["assignee_ids"].is_null())
                        && !same_names(&fields.assignees, &applied.assignees))
                {
                    return Err(format!(
                        "The tracker did not apply all fields on #{}. Check the issue and your permissions before trying again.",
                        applied.number
                    ));
                }
            }
            Change::SetState(state) if applied.state != state => return Err(UNKNOWN.into()),
            _ => {}
        }
        Ok(applied.number)
    }
}
