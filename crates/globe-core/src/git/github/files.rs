//! Pages of the published PR's diff. No local file is opened for a GitHub path.
use super::{Gh, INVALID, Pull, STALE, Snapshot, Workspace, string};
use serde_json::Value;

pub const FILES_PER_PAGE: u64 = 20;

pub struct Change {
    pub path: String,
    pub previous: Option<String>,
    pub status: String,
    pub additions: u64,
    pub deletions: u64,
    pub patch: Option<String>,
    pub complete: bool,
}

pub fn files(
    target: impl Into<Workspace>,
    reviewed: &Snapshot,
    page: u64,
) -> Result<Vec<Change>, String> {
    Gh::find()?.files(target, reviewed, page)
}

impl Gh {
    pub(super) fn files(
        &self,
        target: impl Into<Workspace>,
        reviewed: &Snapshot,
        page: u64,
    ) -> Result<Vec<Change>, String> {
        let target = target.into();
        let (snapshot, _) = self.inspect(target.clone(), Some(reviewed))?;
        let pr = snapshot.pr.filter(Pull::open).ok_or(STALE)?;
        let changes = self.file_page(&snapshot.repo, pr.number, pr.files, page)?;
        // The files endpoint takes a PR number, not a commit. Discard a page fetched across a push.
        self.inspect(target, Some(reviewed))?;
        Ok(changes)
    }

    pub(super) fn file_page(
        &self,
        repo: &str,
        number: u64,
        count: u64,
        page: u64,
    ) -> Result<Vec<Change>, String> {
        if page >= count.div_ceil(FILES_PER_PAGE) {
            return Err(STALE.into());
        }
        let url = format!(
            "repos/{}/pulls/{}/files?per_page={FILES_PER_PAGE}&page={}",
            repo,
            number,
            page + 1
        );
        let result = self.api(&url, &[])?;
        let files = result.as_array().ok_or(INVALID)?;
        let expected = (count - page * FILES_PER_PAGE).min(FILES_PER_PAGE);
        if files.len() as u64 != expected {
            return Err("GitHub did not return the expected files. Refresh or open the pull request on GitHub.".into());
        }
        let changes = files.iter().map(change).collect::<Result<_, _>>()?;
        Ok(changes)
    }
}

fn change(value: &Value) -> Result<Change, String> {
    let additions = value["additions"].as_u64().ok_or(INVALID)?;
    let deletions = value["deletions"].as_u64().ok_or(INVALID)?;
    let patch = value["patch"].as_str();
    let complete = patch.is_some_and(|text| {
        let count = |sign: char| text.lines().filter(|line| line.starts_with(sign)).count() as u64;
        count('+') == additions && count('-') == deletions
    });
    Ok(Change {
        path: string(&value["filename"])?.into(),
        previous: value["previous_filename"].as_str().map(str::to_owned),
        status: string(&value["status"])?.into(),
        additions,
        deletions,
        patch: patch.map(str::to_owned),
        complete,
    })
}
