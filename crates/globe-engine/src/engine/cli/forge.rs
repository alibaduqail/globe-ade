//! GitHub tools. The live session selects the project and checkout.
//! Data from GitHub is untrusted, and is bounded before returning to a provider.
use super::{Reply, ThreadHandle};
use crate::history::Visibility;
use globe_core::git::{
    Workspace,
    github::{self, Reader},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

mod content;
mod guides;
mod report;
mod write;
pub use guides::{ReadGuide, WriteGuides};
pub use write::{Confirmation, Create, Merge, Rerun, Respond, Review, Update};
#[cfg(test)]
mod tests;
use content::{tail, text};
const LOG_LIMIT: usize = 24 << 10;

pub fn clean_tracker_text(input: &str, limit: usize) -> String {
    content::clean(input, limit)
}

pub fn log_preview(input: &str) -> (String, bool) {
    tail(input, 200)
}

const STALE: &str = "This GitHub tool session is no longer active.";
const INVALID: &str = "GitHub returned incomplete pull request data.";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Environment {
    Local,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Section {
    Body,
    Checks,
    Threads,
    Comments,
    Diff,
    Artifacts,
    #[serde(skip)]
    Conversation,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Artifact {
    Number(u64),
    Name(String),
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Read {
    environment_id: Option<Environment>,
    repository: Option<String>,
    number: Option<u64>,
    #[serde(default)]
    include: Vec<Section>,
    #[serde(default)]
    include_resolved: bool,
    artifact: Option<Artifact>,
    cursor: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct List {
    environment_id: Option<Environment>,
    state: Option<String>,
    involvement: Option<String>,
    query: Option<String>,
    limit: Option<usize>,
    cursor: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Logs {
    environment_id: Option<Environment>,
    repository: Option<String>,
    number: Option<u64>,
    check: Option<String>,
    tail_lines: Option<usize>,
}

fn active(parent: &ThreadHandle, key: &str) -> Result<Workspace, String> {
    parent.read(|thread| {
        if !thread.permits_tools(key)
            || thread.record().visibility == Visibility::Archived
            || thread.record().board_agent().is_some()
        {
            return Err(STALE.into());
        }
        thread.workspace().ok_or_else(|| STALE.into())
    })
}

fn inspect(
    parent: &ThreadHandle,
    key: &str,
    repo: Option<&str>,
    request: impl FnOnce(&Reader) -> Result<Value, String>,
) -> Result<Reply, String> {
    let workspace = active(parent, key)?;
    let reader = Reader::open(&workspace, repo)?;
    let result = request(&reader)?;
    reader.verify()?;
    if active(parent, key)? != workspace {
        return Err(STALE.into());
    }
    if serde_json::to_vec(&result).map_or(true, |data| data.len() > 512 << 10) {
        return Err("The response is too large. Request fewer sections or a smaller page.".into());
    }
    Ok(Reply::Tool(result))
}

fn fields(value: &Value) -> &[Value] {
    value["nodes"].as_array().map_or(&[], Vec::as_slice)
}

fn identity(repo: &str, pr: &Value) -> Result<Value, String> {
    let number = pr["number"].as_u64().filter(|&n| n > 0).ok_or(INVALID)?;
    Ok(
        json!({"host":"github.com","repository":repo,"number":number,
        "url":format!("https://github.com/{repo}/pull/{number}")}),
    )
}

impl List {
    pub(super) fn run(self, parent: &ThreadHandle, key: &str) -> Result<Reply, String> {
        let state = self.state.as_deref().unwrap_or("open");
        let involvement = self.involvement.as_deref().unwrap_or("all");
        let query = self.query.as_deref().map(str::trim);
        if !matches!(involvement, "all" | "reviewing" | "authored")
            || query.is_some_and(|s| s.is_empty() || s.chars().count() > 200)
        {
            return Err(
                "Use involvement all, authored or reviewing and a query of at most 200 characters."
                    .into(),
            );
        }
        inspect(parent, key, None, |reader| {
            let data = reader.list(state, self.limit.unwrap_or(30), self.cursor.as_deref())?;
            report::list(reader.repository(), &data, involvement, query)
        })
    }
}

impl Read {
    pub(super) fn run(self, parent: &ThreadHandle, key: &str) -> Result<Reply, String> {
        if self.include.len() > 6
            || matches!(self.artifact, Some(Artifact::Number(0)))
            || matches!(&self.artifact,Some(Artifact::Name(name)) if name.trim().is_empty() || name.len()>512)
        {
            return Err(
                "Choose valid pull request sections and an artifact number or name.".into(),
            );
        }
        inspect(parent, key, self.repository.as_deref(), |reader| {
            let section = |part: Section| self.include.contains(&part);
            let page = Page::parse(self.cursor.as_deref())?;
            let comments = section(Section::Comments)
                || matches!(
                    page.section(),
                    Some(Section::Comments | Section::Conversation)
                );
            let threads = section(Section::Threads)
                || matches!(
                    page.section(),
                    Some(Section::Threads | Section::Conversation)
                );
            let detail = reader.pull(self.number, comments || threads)?;
            let pr = detail.data();
            let head = pr["headRefOid"].as_str().ok_or(INVALID)?;
            page.verify(head)?;
            let mut output = report::summary(reader.repository(), pr, section(Section::Checks))?;
            if section(Section::Body) {
                output["body"] = json!(text(&pr["body"], 65_536));
            }
            if comments || threads {
                output["conversation"] = report::conversation(
                    pr,
                    comments,
                    threads,
                    self.include_resolved,
                    page.offset(),
                    head,
                );
            }
            if section(Section::Diff) || page.section() == Some(Section::Diff) {
                let index = page.index(Section::Diff);
                let files = detail.files(index as u64)?;
                output["diff"] = report::diff(
                    files,
                    pr["changedFiles"].as_u64().unwrap_or_default(),
                    head,
                    index,
                );
            }
            if section(Section::Artifacts)
                || self.artifact.is_some()
                || page.section() == Some(Section::Artifacts)
            {
                let index = page.index(Section::Artifacts);
                let artifacts = detail.artifacts(index + 1)?;
                output["artifacts"] =
                    report::artifacts(&artifacts, head, index, self.artifact.as_ref());
            }
            Ok(output)
        })
    }
}

impl Logs {
    pub(super) fn run(self, parent: &ThreadHandle, key: &str) -> Result<Reply, String> {
        let lines = self.tail_lines.unwrap_or(200);
        if !(1..=2000).contains(&lines)
            || self
                .check
                .as_ref()
                .is_some_and(|s| s.trim().is_empty() || s.len() > 512)
        {
            return Err("Use a check name and 1–2000 tail lines.".into());
        }
        inspect(parent, key, self.repository.as_deref(), |reader| {
            let detail = reader.pull(self.number, false)?;
            let mut result = identity(reader.repository(), detail.data())?;
            let mut checks = Vec::new();
            for (index, run) in report::runs(detail.data()).iter().enumerate() {
                let match_name = self.check.as_deref().map(|s| s == report::name(run));
                if !match_name.unwrap_or_else(|| report::failed(run)) {
                    continue;
                }
                let (log, truncated, detail) = if checks.len() >= 4 {
                    (None, true, Some("Request this check by name.".to_string()))
                } else {
                    match detail.log(index) {
                        Ok(raw)=>{
                            let (content,truncated)=tail(&raw,lines);
                            (Some(content),truncated,None)
                        }
                        Err(_)=>(None,false,Some("GitHub Actions did not return a log within the size and time limits.".into())),
                    }
                };
                checks.push(json!({"name":clean_tracker_text(report::name(run),256),"url":report::url(reader.repository(),run),"log":log,"truncated":truncated,"detail":detail}));
            }
            if self.check.is_some() && checks.is_empty() {
                return Err("No check with this name on the current pull request head.".into());
            }
            result["checks"] = Value::Array(checks);
            Ok(result)
        })
    }
}

struct Page(Option<(Section, String, u32)>);

impl Page {
    fn parse(input: Option<&str>) -> Result<Self, String> {
        const INVALID_CURSOR: &str = "Use the nextCursor from a pull request read.";
        let Some(value) = input else {
            return Ok(Self(None));
        };
        if value.len() > 100 {
            return Err(INVALID_CURSOR.into());
        }
        let mut parts = value.split(':');
        let section = match parts.next() {
            Some("diff") => Section::Diff,
            Some("artifacts") => Section::Artifacts,
            Some("conversation") => Section::Conversation,
            Some("comments") => Section::Comments,
            Some("threads") => Section::Threads,
            _ => return Err(INVALID_CURSOR.into()),
        };
        let head = parts.next().ok_or(INVALID_CURSOR)?;
        let index = parts
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|i| (1..=3000).contains(i))
            .ok_or(INVALID_CURSOR)?;
        if parts.next().is_some() {
            return Err(INVALID_CURSOR.into());
        }
        Ok(Self(Some((section, head.to_owned(), index))))
    }
    fn verify(&self, head: &str) -> Result<(), String> {
        if self.0.as_ref().is_some_and(|(_, h, _)| h != head) {
            return Err("The pull request changed. Read again without a cursor.".into());
        }
        Ok(())
    }
    fn section(&self) -> Option<Section> {
        self.0.as_ref().map(|v| v.0)
    }
    fn index(&self, part: Section) -> u32 {
        self.0.as_ref().filter(|v| v.0 == part).map_or(0, |v| v.2)
    }
    fn offset(&self) -> usize {
        self.index(Section::Conversation)
            .max(self.index(Section::Threads))
            .max(self.index(Section::Comments)) as usize
    }
}
