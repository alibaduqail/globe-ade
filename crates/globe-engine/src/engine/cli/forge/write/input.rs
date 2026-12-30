use super::{
    EditPull, Environment, Inspection, Mutation, Proposal, Pull, Reply, ThreadHandle, UnixStream,
    Value, alter, github, json, report,
};
use github::{Action, LineComment, Verdict};
use serde::{Deserialize, Serialize};
use std::fmt::Write;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Create {
    environment_id: Option<Environment>,
    pub(super) head: Option<String>,
    pub(super) title: String,
    pub(super) body: String,
    pub(super) base: Option<String>,
    pub(super) draft: Option<bool>,
    pub(super) private: Option<bool>,
    pub(super) stack: Option<bool>,
    pub(super) labels: Option<Vec<String>>,
}

macro_rules! pull_edit {
    ($type:ident { $($field:ident: $ty:ty),* $(,)? }) => {
        #[derive(Serialize, Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        pub struct $type {
            environment_id: Option<Environment>,
            repository: Option<String>,
            number: Option<u64>,
            $($field: $ty),*
        }

        impl $type {
            pub(in crate::engine::cli) fn run(
                mut self,
                parent: &ThreadHandle,
                key: &str,
                peer: Option<&UnixStream>,
            ) -> Result<Reply, String> {
                let (repo, number) = (self.repository.take(), self.number);
                alter(self, repo.as_deref(), number, parent, key, peer)
            }
        }
    };
}

pull_edit!(Update {
    title: Option<String>,
    body: Option<String>,
    ready: Option<bool>,
    state: Option<String>,
    add_labels: Option<Vec<String>>,
    remove_labels: Option<Vec<String>>,
    request_reviewers: Option<Vec<String>>,
});
pull_edit!(Respond {
    review_thread_id: Option<String>,
    body: Option<String>,
    resolved: Option<bool>,
});
pull_edit!(Review {
    verdict: String,
    expected_head_sha: Option<String>,
    body: Option<String>,
    comments: Option<Vec<Line>>,
});
pull_edit!(Merge {
    expected_head_sha: String,
    method: Option<String>,
    auto: Option<bool>,
    stack: Option<bool>,
});
pull_edit!(Rerun {
    check: Option<String>,
});

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Line {
    path: String,
    line: u32,
    start_line: Option<u32>,
    side: Option<String>,
    body: String,
}

impl EditPull for Update {
    fn propose(self, _: &Inspection<'_>, _: &Pull, _: &mut Value) -> Result<Proposal, String> {
        let kinds = [
            self.title.is_some() || self.body.is_some(),
            self.ready.is_some(),
            self.state.is_some(),
            self.add_labels.is_some(),
            self.remove_labels.is_some(),
            self.request_reviewers.is_some(),
        ];
        if kinds.iter().filter(|present| **present).count() != 1 {
            return Err(
                "Choose one update at a time. Title and body can be changed together.".into(),
            );
        }
        if let Some(ready) = self.ready {
            return Ok(if ready {
                Proposal::change("Mark ready", Action::Ready)
            } else {
                Proposal::change("Convert to draft", Action::Draft)
            });
        }
        if let Some(state) = self.state {
            return match state.as_str() {
                "open" => Ok(Proposal::change("Reopen pull request", Action::Reopen)),
                "closed" => Ok(Proposal::change("Close pull request", Action::Close)),
                _ => Err("Use state open or closed.".into()),
            };
        }
        let validate = |names: &[String]| {
            if (1..=25).contains(&names.len())
                && names
                    .iter()
                    .all(|n| !n.trim().is_empty() && !n.chars().any(char::is_control))
            {
                Ok(names.join("\n"))
            } else {
                Err("Use one to 25 nonempty names.")
            }
        };
        if let Some(names) = self.add_labels {
            return Ok(Proposal::new(
                "Add labels",
                validate(&names)?,
                Mutation::Labels(names),
            ));
        }
        if let Some(mut names) = self.remove_labels {
            let details = validate(&names)?;
            if names.len() != 1 {
                return Err("Remove one label at a time.".into());
            }
            return Ok(Proposal::new(
                "Remove label",
                details,
                Mutation::RemoveLabel(names.remove(0)),
            ));
        }
        if let Some(names) = self.request_reviewers {
            return Ok(Proposal::new(
                "Request review",
                validate(&names)?,
                Mutation::Reviewers(names),
            ));
        }
        let mut details = String::new();
        if let Some(title) = &self.title {
            let _ = writeln!(details, "New title  {title}");
        }
        if let Some(body) = &self.body {
            if body.is_empty() {
                details.push_str("Remove the description");
            } else {
                let _ = write!(details, "New description\n{body}");
            }
        }
        Ok(Proposal::new(
            "Edit pull request",
            details,
            Mutation::Edit {
                title: self.title,
                body: self.body,
            },
        ))
    }
}

impl EditPull for Respond {
    fn propose(
        self,
        _: &Inspection<'_>,
        pull: &Pull,
        result: &mut Value,
    ) -> Result<Proposal, String> {
        result["replied"] = json!(self.body.is_some());
        result["resolved"] = json!(self.resolved);
        let Some(id) = self.review_thread_id else {
            if self.resolved.is_some() {
                return Err("Select a review thread first.".into());
            }
            let body = self.body.ok_or("Provide a comment.")?;
            return Ok(Proposal::new(
                "Post comment",
                body.clone(),
                Mutation::Comment(body),
            ));
        };
        let (note, thread) = pull
            .comments
            .iter()
            .find_map(|note| Some((note, note.thread.as_ref().filter(|thread| thread.id == id)?)))
            .ok_or("Read the current review threads and choose a thread ID.")?;
        let location = format!(
            "{} · {id}",
            note.location.as_deref().unwrap_or("Review thread")
        );
        match (self.resolved, self.body) {
            (Some(resolve), None) if resolve != thread.resolved => Ok(Proposal::new(
                if resolve {
                    "Resolve thread"
                } else {
                    "Reopen thread"
                },
                location,
                Mutation::Change(Action::Toggle(thread.clone())),
            )),
            (None, Some(body)) => Ok(Proposal::new(
                "Post reply",
                format!("{location}\n\n{body}"),
                Mutation::Change(Action::Reply(thread.clone(), body)),
            )),
            _ => Err(
                "Send a reply or change the resolution of the review thread in separate calls."
                    .into(),
            ),
        }
    }
}

impl Review {
    pub(in crate::engine::cli::forge) fn check_head(&self, head: &str) -> Result<(), String> {
        if (self.verdict == "approve" && self.expected_head_sha.is_none())
            || self
                .expected_head_sha
                .as_deref()
                .is_some_and(|expected| expected != head)
        {
            return Err(
                "Read the current pull request and supply its headSha as expectedHeadSha.".into(),
            );
        }
        Ok(())
    }
}

impl EditPull for Review {
    fn propose(self, _: &Inspection<'_>, pull: &Pull, _: &mut Value) -> Result<Proposal, String> {
        self.check_head(&pull.head)?;
        let (label, verdict) = match self.verdict.as_str() {
            "approve" => ("Approve pull request", Verdict::Approve),
            "request-changes" => ("Request changes", Verdict::RequestChanges),
            "comment" => ("Post review", Verdict::Comment),
            _ => return Err("Choose approve, comment or request-changes.".into()),
        };
        let body = self.body.unwrap_or_default();
        let mut details = body.clone();
        let mut comments = Vec::new();
        for line in self.comments.unwrap_or_default() {
            let side = line.side.as_deref().unwrap_or("new");
            if !matches!(side, "old" | "new") {
                return Err("Use the old or new side of the diff.".into());
            }
            let start = line.start_line.map(|n| format!("{n}–")).unwrap_or_default();
            let _ = write!(
                details,
                "\n\n{} · {side} {start}{}\n{}",
                line.path, line.line, line.body
            );
            comments.push(LineComment {
                path: line.path,
                line: line.line,
                start: line.start_line,
                before: side == "old",
                body: line.body,
            });
        }
        Ok(Proposal::new(
            label,
            details,
            Mutation::Review(verdict, body, comments),
        ))
    }
}

impl EditPull for Merge {
    fn propose(
        self,
        _: &Inspection<'_>,
        pull: &Pull,
        result: &mut Value,
    ) -> Result<Proposal, String> {
        if self.expected_head_sha != pull.head {
            return Err(
                "This pull request has changed. Review the new head before merging.".into(),
            );
        }
        use github::{Merge, MergePlan};
        let method = match self.method.as_deref() {
            Some("merge") => Some(Merge::Commit),
            Some("squash") => Some(Merge::Squash),
            Some("rebase") => Some(Merge::Rebase),
            None => None,
            _ => return Err("Choose merge, squash or rebase.".into()),
        };
        let stack = self.stack.unwrap_or_default();
        let auto = self.auto.unwrap_or_default();
        let plan = pull.access.merge.requested(method, auto, stack);
        let plan=plan.ok_or("That merge is unavailable. Check the stack scope and omit the method when GitHub requires a merge queue.")?;
        result["state"] = match plan {
            MergePlan::Now(_) => json!("merged"),
            MergePlan::Stack(_) => {
                result["note"] = json!(
                    "GitHub accepted the stack merge. Refresh before retrying because it may still be running."
                );
                Value::Null
            }
            _ => json!("open"),
        };
        Ok(Proposal::new(
            plan.label(),
            plan.details(pull),
            Mutation::Change(Action::Merge(plan)),
        ))
    }
}

impl EditPull for Rerun {
    fn propose(
        self,
        inspection: &Inspection<'_>,
        _: &Pull,
        result: &mut Value,
    ) -> Result<Proposal, String> {
        let mut ids = Vec::new();
        let mut details = String::new();
        let mut checks = Vec::new();
        for (i, run) in report::runs(inspection.data()).iter().enumerate() {
            let name = report::name(run);
            if !self
                .check
                .as_deref()
                .map_or_else(|| report::failed(run), |requested| requested == name)
            {
                continue;
            }
            let job = inspection.job(i)?;
            if ids.contains(&job) {
                continue;
            }
            let _ = writeln!(details, "{name} · GitHub Actions job {job}");
            ids.push(job);
            checks.push(json!({"name":name,"rerun":true,"detail":null}));
        }
        if ids.is_empty() || ids.len() > 5 || (self.check.is_some() && ids.len() > 1) {
            return Err(
                "Select a unique GitHub Actions check, or up to five failing checks.".into(),
            );
        }
        result["checks"] = json!(checks);
        Ok(Proposal::new("Rerun checks", details, Mutation::Rerun(ids)))
    }
}
