//! Linear, Jira, Azure DevOps and Bitbucket for one project on this computer, in the cloud or
//! on the user's own server. The connection is saved in the private Globe profile, and its
//! token in the user's keychain or 1Password. A repository can suggest a cloud scope, but it
//! never chooses an address or a login.
mod adf;
mod azure;
mod bitbucket;
mod bitbucket_server;
mod jira;
mod linear;
mod origin;
mod store;
#[cfg(test)]
mod tests;
mod vault;
mod web;

use super::write::Identity;
use super::*;
pub use store::{Connection, Service};
use web::Web;
pub use web::curl;

/// What a change sends. Resolving it again before publishing detects anything that moved.
struct Plan {
    payload: Value,
    note: Option<String>,
}

impl From<Value> for Plan {
    fn from(payload: Value) -> Self {
        Self {
            payload,
            note: None,
        }
    }
}

/// The services page with cursors. Like GitHub's search, stop after this many results.
const DEPTH: usize = 1000;
const COMMENTS: usize = 20;

fn skipped(page: u32, size: usize) -> Result<usize, String> {
    let skip = (page as usize - 1) * size;
    if skip + size > DEPTH {
        return Err("Narrow the search to see more than 1,000 results.".into());
    }
    Ok(skip)
}

fn required(raw: &Value, max: usize) -> Result<String, String> {
    raw.as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= max)
        .map(str::to_owned)
        .ok_or_else(|| INVALID.into())
}

fn body_of(text: &str) -> Result<String, String> {
    if text.len() > 512 * 1024 {
        return Err("This issue is too large. Open it on the tracker.".into());
    }
    Ok(text.into())
}

fn rows(raw: &Value, max: usize) -> Result<&Vec<Value>, String> {
    raw.as_array()
        .filter(|rows| rows.len() <= max)
        .ok_or_else(|| INVALID.into())
}

fn number(raw: &Value) -> Result<u64, String> {
    raw.as_u64()
        .filter(|n| (1..=i32::MAX as u64).contains(n))
        .ok_or_else(|| INVALID.into())
}

fn encode(segment: &str) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(byte as char);
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

fn decode(segment: &str) -> Option<String> {
    let mut out = Vec::with_capacity(segment.len());
    let mut bytes = segment.bytes();
    while let Some(byte) = bytes.next() {
        if byte != b'%' {
            out.push(byte);
            continue;
        }
        let high = (bytes.next()? as char).to_digit(16)?;
        let low = (bytes.next()? as char).to_digit(16)?;
        out.push(u8::try_from(high * 16 + low).ok()?);
    }
    String::from_utf8(out).ok()
}

/// `ENG-123`, with the letters in capitals as both services write them.
fn keyed(text: &str) -> Option<(String, u64)> {
    let (scope, digits) = text.rsplit_once('-')?;
    let scope = scope.to_ascii_uppercase();
    let number = digits
        .bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| digits.parse::<u64>().ok())??;
    (store::valid_key(&scope) && (1..=i32::MAX as u64).contains(&number)).then_some((scope, number))
}

pub struct WorkItem {
    pub url: String,
    pub scope: String,
    pub number: u64,
}

/// Reads the web address of a Linear issue, a Jira issue or an Azure DevOps work item.
pub fn work_item(url: &url::Url) -> Option<WorkItem> {
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let host = url.host_str()?;
    let parts = url
        .path_segments()?
        .map(decode)
        .collect::<Option<Vec<_>>>()?;
    let parts: Vec<&str> = parts
        .iter()
        .map(String::as_str)
        .filter(|part| !part.is_empty())
        .collect();
    let (service, site, scope, number) = match parts.as_slice() {
        [workspace, "issue", key] | [workspace, "issue", key, _] if host == "linear.app" => {
            let (team, number) = keyed(key)?;
            (Service::Linear, (*workspace).to_owned(), team, number)
        }
        ["browse", key] if host.ends_with(".atlassian.net") => {
            let (project, number) = keyed(key)?;
            (Service::Jira, host.to_owned(), project, number)
        }
        [organization, project, "_workitems", "edit", id] if host == "dev.azure.com" => (
            Service::Azure,
            (*organization).to_owned(),
            (*project).to_owned(),
            id.bytes()
                .all(|b| b.is_ascii_digit())
                .then(|| id.parse::<u64>().ok())??,
        ),
        _ => return None,
    };
    if !(1..=i32::MAX as u64).contains(&number) {
        return None;
    }
    let (site, scope) = service.place(&site, &scope).ok()?;
    let target = Target {
        host: Host::Service(service),
        repository: format!("{site}/{scope}"),
    };
    Some(WorkItem {
        url: target.url(number),
        scope: target.repository,
        number,
    })
}

impl Service {
    /// Match a link against an already selected server and project. A pasted
    /// URL cannot choose the server, a login or an API path.
    pub fn server_item(self, repository: &str, input: &str) -> Option<WorkItem> {
        if !self.self_managed() || input.len() > 2048 || repository.len() > 1024 {
            return None;
        }
        let (site, scope) = self.parts(repository);
        let (canonical, project) = self.place(site, scope).ok()?;
        if canonical != site || project != scope {
            return None;
        }
        let address = input.split(['?', '#']).next()?.trim_end_matches('/');
        let number = address.rsplit(['-', '/']).next()?.parse::<u64>().ok()?;
        if !(1..=i32::MAX as u64).contains(&number) || address != self.url(repository, number) {
            return None;
        }
        Some(WorkItem {
            url: address.to_owned(),
            scope: repository.to_owned(),
            number,
        })
    }

    /// Splits a repository that [`Connection::target`] wrote. A server's site can hold
    /// slashes, and only a Bitbucket Data Center scope does.
    fn parts(self, repository: &str) -> (&str, &str) {
        let at = match self {
            Self::BitbucketDataCenter => repository.rmatch_indices('/').nth(1).map(|(at, _)| at),
            _ => repository.rfind('/'),
        };
        at.map_or((repository, ""), |at| {
            (&repository[..at], &repository[at + 1..])
        })
    }

    pub(super) fn url(self, repository: &str, number: u64) -> String {
        let (site, scope) = self.parts(repository);
        // The site was checked when the connection was made.
        let server = || origin::Origin::typed(site).map(|origin| origin.base());
        match self {
            Self::Linear => format!("https://linear.app/{site}/issue/{scope}-{number}"),
            Self::Jira => format!("https://{site}/browse/{scope}-{number}"),
            Self::Azure => format!(
                "https://dev.azure.com/{}/{}/_workitems/edit/{number}",
                encode(site),
                encode(scope)
            ),
            Self::Bitbucket => {
                format!("https://bitbucket.org/{site}/{scope}/pull-requests/{number}")
            }
            Self::JiraDataCenter => server()
                .map(|base| format!("{base}/browse/{scope}-{number}"))
                .unwrap_or_default(),
            Self::AzureServer => server()
                .map(|base| format!("{base}/{}/_workitems/edit/{number}", encode(scope)))
                .unwrap_or_default(),
            Self::BitbucketDataCenter => {
                let (project, name) = scope.split_once('/').unwrap_or_default();
                server()
                    .map(|base| {
                        format!("{base}/projects/{project}/repos/{name}/pull-requests/{number}")
                    })
                    .unwrap_or_default()
            }
        }
    }

    pub(super) fn label(self, repository: &str, number: u64) -> String {
        match self {
            Self::Linear | Self::Jira | Self::JiraDataCenter => {
                let scope = repository.rsplit('/').next().unwrap_or_default();
                format!("{scope}-{number}")
            }
            Self::Azure | Self::Bitbucket | Self::AzureServer | Self::BitbucketDataCenter => {
                format!("#{number}")
            }
        }
    }
}

/// A client reads the saved connection again before each request, so that removing it ends
/// every window and review that used it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Link {
    connection: Connection,
    profile: PathBuf,
    /// False while a new connection is tried.
    saved: bool,
}

impl Link {
    pub(super) fn verify(&self, workspace: &Workspace) -> Result<(), String> {
        workspace.check().map_err(|_| STALE)?;
        if self.saved
            && store::find(&self.profile, workspace.project())?.as_ref() != Some(&self.connection)
        {
            return Err("The tracker connection changed. Reopen Issues before continuing.".into());
        }
        Ok(())
    }
}

impl Client {
    fn linked(
        workspace: &Workspace,
        profile: &Path,
        connection: Connection,
        program: PathBuf,
        saved: bool,
    ) -> Self {
        Self {
            workspace: workspace.clone(),
            target: connection.target(),
            program,
            link: Some(Box::new(Link {
                connection,
                profile: profile.into(),
                saved,
            })),
        }
    }

    /// The tracker that was connected to this project on this computer. The app's own window
    /// and the owner's issue triggers use it. Shared projects and agents keep to the
    /// repository's host.
    pub fn connected(
        workspace: &Workspace,
        profile: &Path,
        program: impl FnOnce() -> Result<PathBuf, String>,
    ) -> Result<Option<Self>, String> {
        let Some(connection) = store::find(profile, workspace.project())? else {
            return Ok(None);
        };
        let client = Self::linked(workspace, profile, connection, program()?, true);
        client.verify()?;
        Ok(Some(client))
    }

    /// Signs in and finds the scope before anything is saved.
    pub fn connect(
        workspace: &Workspace,
        profile: &Path,
        mut connection: Connection,
        program: PathBuf,
        stop: &Stop,
    ) -> Result<Self, String> {
        let before = store::find(profile, workspace.project())?;
        let trial =
            |c: &Connection| Self::linked(workspace, profile, c.clone(), program.clone(), false);
        if connection.service() == Service::Linear {
            let client = trial(&connection);
            connection.set_workspace(&linear::workspace(&Web::open(&client, stop)?)?)?;
        }
        let client = trial(&connection);
        Web::open(&client, stop)?.identity()?;
        if stop.stopped() {
            return Err(FAILED.into());
        }
        let connection = store::connect(
            profile,
            workspace.project(),
            before.as_ref(),
            connection,
            stop,
        )?;
        Ok(Self::linked(workspace, profile, connection, program, true))
    }

    pub fn disconnect(&self) -> Result<(), String> {
        let link = self.link.as_ref().ok_or(STALE)?;
        store::disconnect(&link.profile, self.workspace.project(), &link.connection)
    }

    pub fn service(&self) -> Option<Service> {
        self.link.as_ref().map(|link| link.connection.service())
    }

    pub(super) fn web<'a>(&'a self, stop: &'a Stop) -> Result<Option<Web<'a>>, String> {
        self.link
            .is_some()
            .then(|| Web::open(self, stop))
            .transpose()
    }
}

impl Web<'_> {
    fn service(&self) -> Service {
        self.connection().service()
    }

    pub(super) fn list(&self, filter: &Filter, page: u32, limit: usize) -> Result<Page, String> {
        if filter.involvement == Involvement::Mentioned {
            return Err("This tracker does not support a mentions filter.".into());
        }
        let skip = skipped(page, limit)?;
        let mut page = match self.service() {
            Service::Linear => linear::list(self, filter, skip, limit),
            Service::Jira | Service::JiraDataCenter => jira::list(self, filter, skip, limit),
            Service::Azure | Service::AzureServer => azure::list(self, filter, skip, limit),
            Service::Bitbucket => bitbucket::list(self, filter, page, limit),
            Service::BitbucketDataCenter => bitbucket_server::list(self, filter, skip, limit),
        }?;
        if page.issues.len() > limit {
            return Err(INVALID.into());
        }
        page.more &= skip + 2 * limit <= DEPTH;
        Ok(page)
    }

    pub(super) fn issue(&self, number: u64) -> Result<Issue, String> {
        if !(1..=i32::MAX as u64).contains(&number) {
            return Err("Choose a valid issue number.".into());
        }
        let issue = match self.service() {
            Service::Linear => linear::read(self, number),
            Service::Jira | Service::JiraDataCenter => jira::read(self, number),
            Service::Azure | Service::AzureServer => azure::read(self, number),
            Service::Bitbucket => bitbucket::read(self, number),
            Service::BitbucketDataCenter => bitbucket_server::read(self, number),
        }?;
        if issue.number != number {
            return Err(INVALID.into());
        }
        Ok(issue)
    }

    pub(super) fn detail(&self, number: u64, page: u32, related: bool) -> Result<Detail, String> {
        let issue = self.issue(number)?;
        let comments = skipped(page, COMMENTS).and_then(|skip| match self.service() {
            Service::Linear => linear::comments(self, number, skip),
            Service::Jira | Service::JiraDataCenter => jira::comments(self, number, skip),
            Service::Azure | Service::AzureServer => azure::comments(self, number, skip),
            Service::Bitbucket => bitbucket::comments(self, number, page),
            Service::BitbucketDataCenter => bitbucket_server::comments(self, number, skip),
        });
        let (mut comments, more, comments_unavailable) = match comments {
            Ok((rows, more)) => (rows, more, false),
            Err(_) => (Vec::new(), false, true),
        };
        // Each page holds the newest comments first. Show them in reading order.
        comments.reverse();
        let moves = match self.service() {
            Service::Linear => linear::moves(self, &issue),
            Service::Jira | Service::JiraDataCenter => jira::moves(self, &issue),
            Service::Azure | Service::AzureServer => azure::moves(self, &issue),
            Service::Bitbucket | Service::BitbucketDataCenter => Ok(bitbucket::moves(&issue)),
        };
        let related = if related && page == 1 {
            match self.service() {
                Service::Linear => linear::related(self, number).ok(),
                Service::Azure | Service::AzureServer => azure::related(self, number).ok(),
                Service::Jira
                | Service::JiraDataCenter
                | Service::Bitbucket
                | Service::BitbucketDataCenter => None,
            }
        } else {
            None
        };
        Ok(Detail {
            issue,
            related,
            comments,
            more,
            comments_unavailable,
            moves: moves.unwrap_or_default(),
        })
    }

    fn identity(&self) -> Result<Identity, String> {
        let (repository, id, name) = match self.service() {
            Service::Linear => linear::identity(self),
            Service::Jira | Service::JiraDataCenter => jira::identity(self),
            Service::Azure | Service::AzureServer => azure::identity(self),
            Service::Bitbucket => bitbucket::identity(self),
            Service::BitbucketDataCenter => bitbucket_server::identity(self),
        }?;
        Ok(Identity {
            repository,
            viewer: (id, name),
        })
    }

    fn plan(&self, issue: Option<&Issue>, change: &Change) -> Result<Plan, String> {
        match (issue, change) {
            (None, Change::Create(next)) => check(None, next)?,
            (Some(old), Change::Edit(next)) => {
                check(Some(old), next)?;
                if *next == Fields::from(old) {
                    return Err("Make a change before reviewing.".into());
                }
            }
            (Some(_), Change::Comment(body)) => {
                if body.trim().is_empty() {
                    return Err("Write a comment first.".into());
                }
                super::write::validate_body(body)?;
            }
            (Some(_), Change::Move(_)) => {}
            (_, Change::SetState(_)) => {
                return Err("Choose one of this tracker's own states.".into());
            }
            _ => return Err(super::write::CHANGED.into()),
        }
        match self.service() {
            Service::Linear => linear::plan(self, issue, change),
            Service::Jira | Service::JiraDataCenter => jira::plan(self, issue, change),
            Service::Azure | Service::AzureServer => azure::plan(self, issue, change),
            Service::Bitbucket => bitbucket::plan(self, issue, change),
            Service::BitbucketDataCenter => bitbucket_server::plan(self, issue, change),
        }
    }

    pub(super) fn review(
        &self,
        issue: Option<&Issue>,
        change: Change,
    ) -> Result<super::write::Review, String> {
        let plan = self.plan(issue, &change)?;
        let identity = self.identity()?;
        let client = self.client();
        client.verify()?;
        Ok(super::write::Review {
            client: client.clone(),
            identity,
            issue: issue.cloned(),
            change,
            payload: plan.payload,
            note: plan.note,
        })
    }

    pub(super) fn publish(
        &self,
        review: &super::write::Review,
        authorize: impl FnOnce() -> Result<(), String>,
    ) -> Result<u64, String> {
        let changed = || Err(super::write::CHANGED.to_owned());
        let issue = review.issue.as_ref();
        if self.plan(issue, &review.change)?.payload != review.payload {
            return changed();
        }
        if let Some(old) = issue
            && self.issue(old.number)? != *old
        {
            return changed();
        }
        if self.identity()? != review.identity {
            return changed();
        }
        let (change, payload) = (&review.change, &review.payload);
        match self.service() {
            Service::Linear => linear::apply(self, issue, change, payload, authorize),
            Service::Jira | Service::JiraDataCenter => {
                jira::apply(self, issue, change, payload, authorize)
            }
            Service::Azure | Service::AzureServer => {
                azure::apply(self, issue, change, payload, authorize)
            }
            Service::Bitbucket => bitbucket::apply(self, issue, change, payload, authorize),
            Service::BitbucketDataCenter => {
                bitbucket_server::apply(self, issue, change, payload, authorize)
            }
        }
    }
}

fn check(old: Option<&Issue>, next: &Fields) -> Result<(), String> {
    if next.title.trim().is_empty()
        || next.title.chars().count() > 255
        || next.title.chars().any(char::is_control)
    {
        return Err("Use a one-line title with 1 to 255 characters.".into());
    }
    if old.is_none_or(|old| old.body != next.body) {
        super::write::validate_body(&next.body)?;
    }
    if next.labels.len() > 50
        || super::write::repeated(&next.labels)
        || next
            .labels
            .iter()
            .any(|l| l.trim().is_empty() || l.len() > 512 || l.chars().any(char::is_control))
    {
        return Err("Use up to 50 different label names.".into());
    }
    if old.is_none_or(|old| old.assignees != next.assignees) && next.assignees.len() > 1 {
        return Err("This tracker allows one assignee.".into());
    }
    Ok(())
}

fn partly(web: &Web, number: u64) -> String {
    format!(
        "The tracker did not apply all fields on {}. Check it and your permissions before trying again.",
        web.client().target.label(number)
    )
}
