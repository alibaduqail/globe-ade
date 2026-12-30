//! Mutations use the reviewed GitHub node and a fresh read of its permissions.
use super::{Gh, INVALID, MergePlan, MergeStatus, Pull, STALE, Snapshot, Stage, Workspace};
use serde_json::Value;

#[derive(Clone, Debug, Default)]
pub struct Access {
    pub viewer: String,
    pub change_draft: bool,
    pub close: bool,
    pub reopen: bool,
    pub review: bool,
    pub can_stack: bool,
    pub merge: MergeStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Merge {
    Commit,
    Squash,
    Rebase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Comment,
    Approve,
    RequestChanges,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thread {
    pub id: String,
    pub last_comment: String,
    pub resolved: bool,
    pub outdated: bool,
    pub can_reply: bool,
    pub can_toggle: bool,
}

impl Thread {
    pub(super) fn read(thread: &Value) -> Option<Self> {
        let resolved = thread["isResolved"].as_bool()?;
        Some(Self {
            id: thread["id"].as_str()?.into(),
            last_comment: thread["comments"]["nodes"].as_array()?.last()?["id"]
                .as_str()?
                .into(),
            resolved,
            outdated: thread["isOutdated"] == true,
            can_reply: thread["viewerCanReply"] == true,
            can_toggle: if resolved {
                thread["viewerCanUnresolve"] == true
            } else {
                thread["viewerCanResolve"] == true
            },
        })
    }
}

#[derive(Clone, Debug)]
pub struct ReviewLine {
    pub page: u64,
    pub path: String,
    pub before: bool,
    pub number: u32,
    pub row: usize,
    pub quote: String,
}

#[derive(Clone, Debug)]
pub enum Action {
    Ready,
    Draft,
    Close,
    Reopen,
    Merge(MergePlan),
    Review(Verdict, String),
    Inline(ReviewLine, String),
    Reply(Thread, String),
    Toggle(Thread),
}

impl Access {
    pub(super) fn read(pr: &Value, repo: &Value, stage: Stage, viewer: &str) -> Self {
        let open = matches!(stage, Stage::Open | Stage::Draft);
        Self {
            viewer: viewer.to_owned(),
            change_draft: open && pr["viewerCanUpdate"] == true,
            close: open && pr["viewerCanClose"] == true,
            reopen: stage == Stage::Closed && pr["viewerCanReopen"] == true,
            review: open && pr["viewerDidAuthor"] == false,
            can_stack: open && super::join::eligible(pr, repo),
            merge: MergeStatus::read(pr, repo, stage),
        }
    }
}

impl Pull {
    pub fn open(&self) -> bool {
        matches!(self.stage, Stage::Draft | Stage::Open)
    }

    fn allows(&self, action: &Action) -> bool {
        let same = |thread: &Thread| {
            self.comments
                .iter()
                .any(|note| note.thread.as_ref() == Some(thread))
        };
        match action {
            Action::Ready => self.access.change_draft && self.stage == Stage::Draft,
            Action::Draft => self.access.change_draft && self.stage == Stage::Open,
            Action::Close => self.access.close,
            Action::Reopen => self.access.reopen,
            Action::Merge(method) => self.access.merge.plans.contains(method),
            Action::Review(verdict, _) => {
                self.open() && (*verdict == Verdict::Comment || self.access.review)
            }
            Action::Inline(line, _) => {
                self.open()
                    && line.number > 0
                    && line.number <= i32::MAX as u32
                    && line.quote.len() <= 4096
                    && line.quote.starts_with(if line.before { '-' } else { '+' })
            }
            Action::Reply(thread, _) => same(thread) && thread.can_reply,
            Action::Toggle(thread) => same(thread) && thread.can_toggle,
        }
    }
}

impl Action {
    pub fn validate(&self, pr: &Pull) -> Result<(), String> {
        if !pr.allows(self) {
            return Err(STALE.into());
        }
        if let Self::Review(_, body) | Self::Reply(_, body) | Self::Inline(_, body) = self {
            if !matches!(self, Self::Review(Verdict::Approve, _)) && body.trim().is_empty() {
                return Err("Write a message first.".into());
            }
            if body.len() > 65_536 || body.contains('\0') {
                return Err(
                    "Use a message of at most 65,536 bytes without null characters.".into(),
                );
            }
        }
        Ok(())
    }
}

pub fn apply(
    target: impl Into<Workspace>,
    reviewed: &Snapshot,
    action: &Action,
) -> Result<(), String> {
    Gh::find()?.apply(target, reviewed, action)
}

impl Gh {
    pub(super) fn check_line(line: &ReviewLine, page: &[super::Change]) -> Result<(), String> {
        let quote = page
            .iter()
            .find(|change| change.path == line.path)
            .and_then(|change| change.patch.as_deref())
            .and_then(|patch| patch.lines().nth(line.row));
        if quote != Some(&line.quote) {
            return Err(STALE.into());
        }
        Ok(())
    }

    pub(super) fn mutate(
        &self,
        field: &str,
        variables: &str,
        input: &str,
        selection: &str,
        values: &[(&str, &str)],
    ) -> Result<Value, String> {
        // Only the operation templates below become GraphQL. All data, even IDs, go in variables.
        let query =
            format!("query=mutation({variables}){{{field}(input:{{{input}}}){{{selection}}}}}");
        let mut args = vec![query];
        args.extend(values.iter().map(|(key, value)| format!("{key}={value}")));
        let fields: Vec<_> = args
            .iter()
            .flat_map(|arg| {
                [
                    if arg.starts_with("line=") { "-F" } else { "-f" },
                    arg.as_str(),
                ]
            })
            .collect();
        let mut response = self.api("graphql", &fields)?;
        if !response["errors"].is_null() || !response["data"][field].is_object() {
            return Err(INVALID.into());
        }
        Ok(response["data"][field].take())
    }

    pub(super) fn apply(
        &self,
        target: impl Into<Workspace>,
        reviewed: &Snapshot,
        action: &Action,
    ) -> Result<(), String> {
        action.validate(reviewed.pr.as_ref().ok_or(STALE)?)?;
        let target = target.into();
        if let Action::Inline(line, _) = action {
            let page = self.files(target.clone(), reviewed, line.page)?;
            Self::check_line(line, &page)?;
        }
        let (snapshot, remote) = self.inspect(target, Some(reviewed))?;
        let pr = snapshot.pr.ok_or(STALE)?;
        action.validate(&pr)?;
        if matches!(action, Action::Merge(_))
            && reviewed
                .pr
                .as_ref()
                .is_none_or(|old| old.access.merge != pr.access.merge)
        {
            return Err(STALE.into());
        }
        if remote.as_ref() != Some(&pr.head) {
            return Err(STALE.into());
        }
        self.apply_verified(&snapshot.repo, &pr, action)
    }

    pub(super) fn apply_verified(
        &self,
        repo: &str,
        pr: &Pull,
        action: &Action,
    ) -> Result<(), String> {
        action.validate(pr)?;
        let id = ("id", pr.id.as_str());
        let head = ("head", pr.head.as_str());
        let response = "pullRequest{id state isDraft}";
        let success = match action {
            Action::Inline(line, text) => {
                let side = if line.before { "LEFT" } else { "RIGHT" };
                let result=self.mutate(
                    "addPullRequestReview",
                    "$id:ID!,$head:GitObjectID!,$path:String!,$line:Int!,$side:DiffSide!,$body:String!",
                    "pullRequestId:$id,commitOID:$head,event:COMMENT,threads:[{path:$path,line:$line,side:$side,body:$body}]",
                    "pullRequestReview{id}",
                    &[id,head,("path",&line.path),("line",&line.number.to_string()),("side",side),("body",text)],
                )?;
                result["pullRequestReview"]["id"].is_string()
            }
            Action::Review(verdict, text) => {
                let event = match verdict {
                    Verdict::Approve => "APPROVE",
                    Verdict::Comment => "COMMENT",
                    Verdict::RequestChanges => "REQUEST_CHANGES",
                };
                let result = self.mutate(
                    "addPullRequestReview",
                    "$id:ID!,$head:GitObjectID!,$event:PullRequestReviewEvent!,$body:String!",
                    "pullRequestId:$id,commitOID:$head,event:$event,body:$body",
                    "pullRequestReview{id}",
                    &[id, head, ("event", event), ("body", text)],
                )?;
                result["pullRequestReview"]["id"].is_string()
            }
            Action::Reply(thread, text) => {
                let result = self.mutate(
                    "addPullRequestReviewThreadReply",
                    "$id:ID!,$body:String!",
                    "pullRequestReviewThreadId:$id,body:$body",
                    "comment{id}",
                    &[("id", &thread.id), ("body", text)],
                )?;
                result["comment"]["id"].is_string()
            }
            Action::Toggle(thread) => {
                let field = if thread.resolved {
                    "unresolveReviewThread"
                } else {
                    "resolveReviewThread"
                };
                let result = self.mutate(
                    field,
                    "$id:ID!",
                    "threadId:$id",
                    "thread{id isResolved}",
                    &[("id", &thread.id)],
                )?;
                result["thread"]["id"] == thread.id
                    && result["thread"]["isResolved"] == !thread.resolved
            }
            Action::Merge(plan) => return self.merge(repo, pr, *plan),
            Action::Ready | Action::Draft | Action::Close | Action::Reopen => {
                let (field, state, draft) = match action {
                    Action::Ready => ("markPullRequestReadyForReview", "OPEN", Some(false)),
                    Action::Draft => ("convertPullRequestToDraft", "OPEN", Some(true)),
                    Action::Close => ("closePullRequest", "CLOSED", None),
                    Action::Reopen => ("reopenPullRequest", "OPEN", None),
                    _ => unreachable!(),
                };
                let result = self.mutate(field, "$id:ID!", "pullRequestId:$id", response, &[id])?;
                let updated = &result["pullRequest"];
                updated["id"] == pr.id
                    && updated["state"] == state
                    && draft.is_none_or(|value| updated["isDraft"] == value)
            }
        };
        if success { Ok(()) } else { Err(INVALID.into()) }
    }
}
