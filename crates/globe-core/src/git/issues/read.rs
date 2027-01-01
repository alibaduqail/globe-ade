use super::*;
use url::form_urlencoded::Serializer;

fn string(raw: &Value, max: usize) -> Result<String, String> {
    raw.as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= max)
        .map(str::to_owned)
        .ok_or_else(|| INVALID.into())
}

pub(super) fn names(raw: &Value, key: &str) -> Result<Vec<String>, String> {
    if raw.is_null() {
        return Ok(Vec::new());
    }
    let rows = raw.as_array().filter(|a| a.len() <= 200).ok_or(INVALID)?;
    rows.iter()
        .map(|v| {
            string(
                if key == "name" && v.is_string() {
                    v
                } else {
                    &v[key]
                },
                512,
            )
        })
        .collect()
}

fn quoted(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

impl Filter {
    pub fn validate(&self) -> Result<(), String> {
        if self.query.chars().count() > 200
            || self.query.chars().any(char::is_control)
            || self.labels.len() > 20
            || self.labels.iter().any(|s| {
                s.trim().is_empty()
                    || s.chars().count() > 200
                    || s.contains(',')
                    || s.chars().any(char::is_control)
            })
            || self.assignee.chars().count() > 320
            || self.assignee.chars().any(char::is_control)
        {
            return Err("Use up to 200 characters for search and up to 20 labels.".into());
        }
        Ok(())
    }
}

impl Target {
    pub(super) fn comment_for(&self, issue: &Issue, row: &Value) -> bool {
        match self.host {
            Host::GitLab => {
                (row["noteable_iid"].is_null() || row["noteable_iid"] == issue.number)
                    && (row["noteable_id"].is_null()
                        || row["noteable_id"]
                            .as_u64()
                            .is_some_and(|id| id.to_string() == issue.id))
            }
            Host::GitHub => {
                row["issue_url"].is_null()
                    || row["issue_url"].as_str().is_some_and(|url| {
                        url.eq_ignore_ascii_case(&format!(
                            "https://api.github.com/{}/issues/{}",
                            self.path(),
                            issue.number
                        ))
                    })
            }
            Host::Codeberg | Host::Gitea => {
                row["html_url"].is_null()
                    || row["html_url"].as_str().is_some_and(|url| {
                        url.split('#')
                            .next()
                            .is_some_and(|base| base.eq_ignore_ascii_case(&issue.url))
                    })
            }
            Host::Service(_) => false,
        }
    }

    fn actor(&self, value: &Value) -> Option<String> {
        let (user, key) = if self.host == Host::GitLab {
            ("author", "username")
        } else {
            ("user", "login")
        };
        string(&value[user][key], 320).ok()
    }

    pub(super) fn issue(&self, raw: &Value) -> Result<Issue, String> {
        let gitlab = self.host == Host::GitLab;
        let number = raw[if gitlab { "iid" } else { "number" }]
            .as_u64()
            .filter(|n| (1..=i32::MAX as u64).contains(n))
            .ok_or(INVALID)?;
        let url = self.url(number);
        if !raw["pull_request"].is_null()
            || !raw[if gitlab { "web_url" } else { "html_url" }]
                .as_str()
                .is_some_and(|actual| actual.eq_ignore_ascii_case(&url))
        {
            return Err(INVALID.into());
        }
        let body = &raw[if gitlab { "description" } else { "body" }];
        let body = if body.is_null() {
            ""
        } else {
            body.as_str().ok_or(INVALID)?
        };
        if body.len() > 512 * 1024 {
            return Err("This issue is too large. Open it on the tracker.".into());
        }
        Ok(Issue {
            id: raw["id"]
                .as_u64()
                .filter(|id| *id > 0)
                .ok_or(INVALID)?
                .to_string(),
            number,
            url,
            title: string(&raw["title"], 4096)?,
            body: body.into(),
            state: match raw["state"].as_str() {
                Some("open" | "opened") => State::Open,
                Some("closed") => State::Closed,
                _ => return Err(INVALID.into()),
            },
            status: None,
            author: self.actor(raw),
            labels: names(&raw["labels"], "name")?,
            assignees: names(&raw["assignees"], if gitlab { "username" } else { "login" })?,
            comment_count: raw[if gitlab {
                "user_notes_count"
            } else {
                "comments"
            }]
            .as_u64()
            .unwrap_or_default(),
            created_at: string(&raw["created_at"], 60)?,
            updated_at: string(&raw["updated_at"], 60)?,
            closed_at: raw["closed_at"].as_str().map(str::to_owned),
        })
    }
}

impl Requests<'_> {
    pub(super) fn viewer(&self) -> Result<(String, String), String> {
        let raw = self.get("user")?;
        let key = if self.client.target.host == Host::GitLab {
            "username"
        } else {
            "login"
        };
        let login = string(&raw[key], 320)?;
        if !login
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return Err(INVALID.into());
        }
        let id = raw["id"].as_u64().filter(|n| *n > 0).ok_or(INVALID)?;
        Ok((id.to_string(), login))
    }

    fn search(
        &self,
        f: &Filter,
        page: u32,
        limit: usize,
    ) -> Result<(String, Option<String>), String> {
        let target = &self.client.target;
        let mut params = Serializer::new(String::new());
        let state = f.state.map_or("all", State::name);
        let query = f.query.trim();
        let who = f.assignee.trim();
        let qualifier = match f.involvement {
            Involvement::All => None,
            Involvement::Assigned => Some(("assignee", "assignee_username", "assigned_by")),
            Involvement::Authored => Some(("author", "author_username", "created_by")),
            Involvement::Mentioned if target.host == Host::GitLab => {
                return Err("GitLab does not support a mentions filter.".into());
            }
            Involvement::Mentioned => Some(("mentions", "", "mentioned_by")),
        };
        let viewer = if qualifier.is_some() {
            self.viewer()?.1
        } else {
            String::new()
        };
        // GitLab and Forgejo accept one named assignee. Apply the second filter locally.
        let also_assigned = target.host != Host::GitHub
            && f.involvement == Involvement::Assigned
            && !who.is_empty();
        let path = if target.host == Host::GitHub {
            let mut terms = vec!["is:issue".to_owned(), format!("repo:{}", target.repository)];
            if state != "all" {
                terms.push(format!("is:{state}"));
            }
            if let Some((key, _, _)) = qualifier {
                terms.push(format!("{key}:{viewer}"));
            }
            terms.extend(f.labels.iter().map(|s| format!("label:{}", quoted(s))));
            if !who.is_empty() {
                terms.push(format!("assignee:{}", quoted(who)));
            }
            terms.extend(query.split_whitespace().map(quoted));
            params
                .append_pair("q", &terms.join(" "))
                .append_pair("order", "desc")
                .append_pair(
                    "sort",
                    if f.sort == Sort::Created {
                        "created"
                    } else {
                        "updated"
                    },
                )
                .append_pair("per_page", &limit.to_string());
            "search/issues".to_owned()
        } else {
            let gitlab = target.host == Host::GitLab;
            if gitlab {
                params
                    .append_pair("state", if state == "open" { "opened" } else { state })
                    .append_pair(
                        "order_by",
                        if f.sort == Sort::Created {
                            "created_at"
                        } else {
                            "updated_at"
                        },
                    )
                    .append_pair("sort", "desc")
                    .append_pair("per_page", &limit.to_string());
            } else {
                params
                    .append_pair("type", "issues")
                    .append_pair("state", state)
                    .append_pair(
                        "sort",
                        if f.sort == Sort::Created {
                            "latest"
                        } else {
                            "recentupdate"
                        },
                    )
                    .append_pair("limit", &limit.to_string());
            }
            if let Some((_, lab, forge)) = qualifier
                && !also_assigned
            {
                params.append_pair(if gitlab { lab } else { forge }, &viewer);
            }
            if !query.is_empty() {
                params.append_pair(if gitlab { "search" } else { "q" }, query);
            }
            if !f.labels.is_empty() {
                params.append_pair("labels", &f.labels.join(","));
            }
            if !who.is_empty() {
                params.append_pair(
                    if gitlab {
                        "assignee_username"
                    } else {
                        "assigned_by"
                    },
                    who,
                );
            }
            format!("{}/issues", target.path())
        };
        params.append_pair("page", &page.to_string());
        Ok((
            format!("{path}?{}", params.finish()),
            also_assigned.then_some(viewer),
        ))
    }
}

impl Client {
    pub fn list(
        &self,
        filter: &Filter,
        page: u32,
        limit: usize,
        stop: &Stop,
    ) -> Result<Page, String> {
        filter.validate()?;
        if !(1..=10_000).contains(&page) || !(1..=50).contains(&limit) {
            return Err("Choose a page from 1 to 10,000 and 1 to 50 issues.".into());
        }
        if let Some(web) = self.web(stop)? {
            let found = web.list(filter, page, limit)?;
            self.verify()?;
            return Ok(found);
        }
        let requests = self.requests(stop);
        let (path, also_assigned) = requests.search(filter, page, limit)?;
        let raw = requests.get(&path)?;
        let end = page as usize * limit;
        let (rows, more) = if self.target.host == Host::GitHub {
            if raw["incomplete_results"] == true {
                return Err(
                    "GitHub returned a partial search. Narrow your filters or retry.".into(),
                );
            }
            let total = raw["total_count"].as_u64().ok_or(INVALID)?;
            (
                raw["items"].as_array().ok_or(INVALID)?,
                end < 1000 && (end as u64) < total,
            )
        } else {
            let rows = raw.as_array().ok_or(INVALID)?;
            (rows, rows.len() == limit && page < 10_000)
        };
        if rows.len() > limit {
            return Err(INVALID.into());
        }
        let mut issues = rows
            .iter()
            .map(|row| self.target.issue(row))
            .collect::<Result<Vec<_>, _>>()?;
        if matches!(self.target.host, Host::Codeberg | Host::Gitea) {
            issues.retain(|issue| {
                filter.labels.iter().all(|l| {
                    issue
                        .labels
                        .iter()
                        .any(|label| label.eq_ignore_ascii_case(l))
                })
            });
        }
        if let Some(viewer) = also_assigned {
            issues.retain(|i| i.assignees.iter().any(|a| a.eq_ignore_ascii_case(&viewer)));
        }
        self.verify()?;
        Ok(Page { issues, more })
    }
}

const COMMENTS: usize = 20;

impl Requests<'_> {
    pub(super) fn issue(&self, number: u64) -> Result<Issue, String> {
        if !(1..=i32::MAX as u64).contains(&number) {
            return Err("Choose a valid issue number.".into());
        }
        let target = &self.client.target;
        let raw = self.get(&format!("{}/issues/{number}", target.path()))?;
        let issue = target.issue(&raw)?;
        if issue.number != number {
            return Err(INVALID.into());
        }
        Ok(issue)
    }

    fn comments(&self, issue: &Issue, page: u32) -> Result<(Vec<Comment>, bool), String> {
        if issue.comment_count == 0 {
            return Ok((Vec::new(), false));
        }
        let target = &self.client.target;
        let path = format!("{}/issues/{}", target.path(), issue.number);
        let fetch = |tail: &str| match self.get(&format!("{path}/{tail}"))? {
            Value::Array(rows) => Ok(rows),
            _ => Err(INVALID.to_owned()),
        };
        let (rows, more) = match target.host {
            Host::GitLab => {
                let rows = fetch(&format!(
                    "notes?order_by=created_at&sort=desc&per_page={COMMENTS}&page={page}"
                ))?;
                let more = rows.len() == COMMENTS;
                (rows, more)
            }
            Host::GitHub => {
                // GitHub pages start at the oldest comment. The newest 20 can straddle two pages.
                let size = COMMENTS as u64;
                let end = issue.comment_count.saturating_sub((page as u64 - 1) * size);
                let start = end.saturating_sub(size);
                let mut rows = Vec::with_capacity(COMMENTS);
                for index in start / size..end.div_ceil(size) {
                    let batch = fetch(&format!("comments?per_page={COMMENTS}&page={}", index + 1))?;
                    if batch.len() > COMMENTS {
                        return Err(INVALID.into());
                    }
                    let skip = start.saturating_sub(index * size) as usize;
                    let take = (end - start) as usize - rows.len();
                    rows.extend(batch.into_iter().skip(skip).take(take));
                }
                (rows, start > 0)
            }
            Host::Codeberg | Host::Gitea => {
                let mut rows = fetch("comments")?;
                let end = rows.len().saturating_sub((page as usize - 1) * COMMENTS);
                let start = end.saturating_sub(COMMENTS);
                rows.truncate(end);
                (rows.split_off(start), start != 0)
            }
            Host::Service(_) => return Err(INVALID.into()),
        };
        if rows.len() > COMMENTS {
            return Err(INVALID.into());
        }
        let mut comments = Vec::new();
        for row in &rows {
            if target.host == Host::GitLab && row["system"] == true {
                continue;
            }
            if !target.comment_for(issue, row) {
                return Err(INVALID.into());
            }
            let body = row["body"]
                .as_str()
                .filter(|s| s.len() <= 512 * 1024)
                .ok_or(INVALID)?;
            comments.push(Comment {
                id: row["id"]
                    .as_u64()
                    .filter(|n| *n > 0)
                    .ok_or(INVALID)?
                    .to_string(),
                author: target.actor(row),
                body: body.into(),
                created_at: string(&row["created_at"], 60)?,
            });
        }
        if target.host == Host::GitLab {
            comments.reverse();
        }
        Ok((comments, more))
    }
}

impl Client {
    pub fn read(&self, number: u64, page: u32, stop: &Stop) -> Result<Detail, String> {
        self.read_detail(number, page, stop, true)
    }

    /// Related pull requests may belong to a different, unshared repository.
    pub fn read_project_issue(
        &self,
        number: u64,
        page: u32,
        stop: &Stop,
    ) -> Result<Detail, String> {
        self.read_detail(number, page, stop, false)
    }

    fn read_detail(
        &self,
        number: u64,
        page: u32,
        stop: &Stop,
        include_related: bool,
    ) -> Result<Detail, String> {
        if !(1..=10_000).contains(&page) {
            return Err("Choose a valid comment page.".into());
        }
        if let Some(web) = self.web(stop)? {
            let detail = web.detail(number, page, include_related)?;
            self.verify()?;
            return Ok(detail);
        }
        let requests = self.requests(stop);
        let issue = requests.issue(number)?;
        let (comments, more, comments_unavailable) = match requests.comments(&issue, page) {
            Ok((rows, more)) => (rows, more, false),
            Err(_) => (Vec::new(), false, true),
        };
        let related = if include_related && page == 1 {
            let deadline = requests
                .deadline
                .min(Instant::now() + Duration::from_secs(8));
            Requests {
                deadline,
                ..requests
            }
            .related(number)
        } else {
            None
        };
        self.verify()?;
        Ok(Detail {
            issue,
            related,
            comments,
            more,
            comments_unavailable,
            moves: Vec::new(),
        })
    }
}
