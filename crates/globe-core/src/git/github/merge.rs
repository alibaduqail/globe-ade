//! Bind the operation shown in review to the same commit and merge path on GitHub.
use super::{Gh, INVALID, Merge, Pull, Stack, Stage};
use serde_json::Value;

pub(super) const FIELDS: &str = r#"
fragment MergeDetails on PullRequest {
  mergeable mergeStateStatus viewerCanEnableAutoMerge viewerCanDisableAutoMerge
  isInMergeQueue isMergeQueueEnabled mergeQueueEntry { id position state }
  autoMergeRequest { enabledAt enabledBy { login } mergeMethod pullRequest { number } }
  viewerCanEnableStack: viewerCanEnableAutoMerge(includeStack:true)
  viewerCanDisableStack: viewerCanDisableAutoMerge(includeStack:true)
  stackAuto: autoMergeRequest(includeStack:true) { enabledAt enabledBy{login} mergeMethod pullRequest{number} }
  stack {
    id number size baseRefName
    entries(first:30) { pageInfo { hasNextPage } nodes {
      position
      pullRequest {
        id number title state isDraft repository { nameWithOwner }
        headRefName headRefOid baseRefName baseRefOid mergeable mergeStateStatus reviewDecision
        isInMergeQueue isMergeQueueEnabled autoMergeRequest { enabledAt }
        commits(last:1) { nodes { commit { statusCheckRollup { state } } } }
      }
    } }
  }
}
"#;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MergePlan {
    Now(Merge),
    Auto(Merge),
    Stack(Merge),
    AutoStack(Merge),
    CancelStack,
    Queue,
    AutoQueue,
    Cancel,
    Dequeue,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Automatic {
    at: String,
    by: String,
    method: Merge,
    number: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Entry {
    id: String,
    position: u64,
    state: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MergeStatus {
    automatic: Option<Automatic>,
    stack_auto: Option<Automatic>,
    queued: Option<Entry>,
    queue_required: bool,
    pub stack: Option<Stack>,
    incomplete_stack: bool,
    pub plans: Vec<MergePlan>,
}

impl Merge {
    fn graphql(self) -> &'static str {
        match self {
            Self::Commit => "MERGE",
            Self::Squash => "SQUASH",
            Self::Rebase => "REBASE",
        }
    }

    fn allowed(repository: &Value) -> impl Iterator<Item = Self> + '_ {
        [
            ("mergeCommitAllowed", Self::Commit),
            ("squashMergeAllowed", Self::Squash),
            ("rebaseMergeAllowed", Self::Rebase),
        ]
        .into_iter()
        .filter_map(|(key, method)| (repository[key] == true).then_some(method))
    }
}

impl Automatic {
    fn read(value: &Value) -> Option<Self> {
        Some(Self {
            at: value["enabledAt"].as_str()?.to_owned(),
            by: value["enabledBy"]["login"].as_str()?.to_owned(),
            method: match value["mergeMethod"].as_str()? {
                "MERGE" => Merge::Commit,
                "SQUASH" => Merge::Squash,
                "REBASE" => Merge::Rebase,
                _ => return None,
            },
            number: value["pullRequest"]["number"].as_u64()?,
        })
    }
}

pub(super) fn ready(pr: &Value) -> bool {
    pr["mergeStateStatus"] == "CLEAN"
        && matches!(
            pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["state"].as_str(),
            None | Some("SUCCESS")
        )
        && pr["reviewDecision"] != "CHANGES_REQUESTED"
        && pr["reviewDecision"] != "REVIEW_REQUIRED"
}

impl MergeStatus {
    pub(super) fn read(pr: &Value, repository: &Value, stage: Stage) -> Self {
        let entry = &pr["mergeQueueEntry"];
        let stack = repository["nameWithOwner"]
            .as_str()
            .and_then(|repo| Stack::read(pr, repo));
        let mut status = Self {
            automatic: Automatic::read(&pr["autoMergeRequest"]),
            stack_auto: stack
                .as_ref()
                .and_then(|_| Automatic::read(&pr["stackAuto"])),
            queued: entry["id"].as_str().map(|id| Entry {
                id: id.into(),
                position: entry["position"].as_u64().unwrap_or_default(),
                state: entry["state"].as_str().unwrap_or_default().into(),
            }),
            queue_required: pr["isMergeQueueEnabled"] == true,
            incomplete_stack: !pr["stack"].is_null() && stack.is_none(),
            stack,
            plans: Vec::new(),
        };
        if !matches!(
            repository["viewerPermission"].as_str(),
            Some("WRITE" | "MAINTAIN" | "ADMIN")
        ) || !matches!(stage, Stage::Open | Stage::Draft)
        {
            return status;
        }
        if status.incomplete_stack {
            return status;
        }
        if pr["isInMergeQueue"] == true || !entry.is_null() {
            if pr["isInMergeQueue"] == true && status.queued.is_some() {
                status.plans.push(MergePlan::Dequeue);
            }
            return status;
        }
        if status.stack.is_some() && !pr["stackAuto"].is_null() {
            if pr["viewerCanDisableStack"] == true
                && status
                    .stack_auto
                    .as_ref()
                    .is_some_and(|a| pr["number"] == a.number)
            {
                status.plans.push(MergePlan::CancelStack);
            }
            return status;
        }
        if !pr["autoMergeRequest"].is_null() {
            if pr["viewerCanDisableAutoMerge"] == true
                && status
                    .automatic
                    .as_ref()
                    .is_some_and(|a| pr["number"] == a.number)
            {
                status.plans.push(MergePlan::Cancel);
            }
            return status;
        }
        if stage != Stage::Open
            || pr["mergeable"] == "CONFLICTING"
            || pr["mergeStateStatus"] == "DIRTY"
        {
            return status;
        }
        let methods = Merge::allowed(repository);
        let auto = repository["autoMergeAllowed"] == true;
        if let Some(stack) = &status.stack
            && stack.affected().count() > 1
        {
            if stack
                .affected()
                .any(|layer| layer.stage != Stage::Open || layer.blocked)
            {
                return status;
            }
            if ready(pr) && stack.affected().all(|layer| layer.ready) {
                status.plans.extend(methods.map(MergePlan::Stack));
            } else if auto && pr["viewerCanEnableStack"] == true {
                status.plans.extend(methods.map(MergePlan::AutoStack));
            }
        } else if ready(pr) {
            if status.queue_required {
                status.plans.push(MergePlan::Queue);
            } else {
                status.plans.extend(methods.map(MergePlan::Now));
            }
        } else if auto && pr["viewerCanEnableAutoMerge"] == true {
            if status.queue_required {
                status.plans.push(MergePlan::AutoQueue);
            } else {
                status.plans.extend(methods.map(MergePlan::Auto));
            }
        }
        status
    }

    pub fn requested(&self, method: Option<Merge>, auto: bool, stack: bool) -> Option<MergePlan> {
        let requested = |m: Merge| method.is_none_or(|want| want == m);
        self.plans.iter().copied().find(|p| match *p {
            MergePlan::Now(m) => !stack && requested(m),
            MergePlan::Auto(m) => !stack && auto && requested(m),
            MergePlan::Stack(m) => stack && requested(m),
            MergePlan::AutoStack(m) => stack && auto && requested(m),
            MergePlan::Queue => !stack && method.is_none(),
            MergePlan::AutoQueue => !stack && auto && method.is_none(),
            MergePlan::Cancel | MergePlan::CancelStack | MergePlan::Dequeue => false,
        })
    }

    pub fn summary(&self) -> Option<String> {
        if self.incomplete_stack {
            return Some("GitHub did not return a complete stack. Refresh before merging.".into());
        }
        if let Some(entry) = &self.queued {
            return Some(format!(
                "Merge queue · position {} · {}",
                entry.position,
                entry.state.to_ascii_lowercase().replace('_', " ")
            ));
        }
        if let Some(auto) = &self.stack_auto {
            return Some(format!(
                "Stack auto-merge through #{} · @{}",
                auto.number, auto.by
            ));
        }
        self.automatic.as_ref().map(|a| {
            format!(
                "Auto-merge · {} · @{}",
                a.method.graphql().to_ascii_lowercase(),
                a.by
            )
        })
    }
}

impl MergePlan {
    pub fn label(self) -> &'static str {
        match self {
            Self::Now(Merge::Commit) => "Merge commit",
            Self::Now(Merge::Squash) => "Squash and merge",
            Self::Now(Merge::Rebase) => "Rebase and merge",
            Self::Auto(Merge::Commit) => "Merge when ready",
            Self::Auto(Merge::Squash) => "Squash when ready",
            Self::Auto(Merge::Rebase) => "Rebase when ready",
            Self::Stack(Merge::Commit) => "Merge stack",
            Self::Stack(Merge::Squash) => "Squash stack",
            Self::Stack(Merge::Rebase) => "Rebase and merge stack",
            Self::AutoStack(Merge::Commit) => "Merge stack when ready",
            Self::AutoStack(Merge::Squash) => "Squash stack when ready",
            Self::AutoStack(Merge::Rebase) => "Rebase stack when ready",
            Self::CancelStack => "Disable stack auto-merge",
            Self::Queue => "Join merge queue",
            Self::AutoQueue => "Queue when ready",
            Self::Cancel => "Disable auto-merge",
            Self::Dequeue => "Leave merge queue",
        }
    }

    pub fn details(self, pr: &Pull) -> String {
        let effect = match self {
            Self::Now(_) => "Merge this pull request now.",
            Self::Auto(_) => {
                "GitHub will merge once its requirements pass. Later pushes may also be merged without another confirmation."
            }
            Self::Stack(_) => "Merge every listed layer into the stack base now.",
            Self::AutoStack(_) => {
                "GitHub will merge the listed layers when requirements pass. Later pushes may also be merged without another confirmation."
            }
            Self::CancelStack => {
                "Disable auto-merge for every listed layer. They will remain open."
            }
            Self::Queue => {
                "Join the merge queue now. GitHub chooses the merge method and may merge automatically."
            }
            Self::AutoQueue => {
                "GitHub will queue this pull request once requirements pass. The queue chooses the merge method. Later pushes may be included."
            }
            Self::Cancel => "Stop automatic merging. The pull request will remain open.",
            Self::Dequeue => "Remove the pull request from the merge queue. It will remain open.",
        };
        if matches!(
            self,
            Self::Stack(_) | Self::AutoStack(_) | Self::CancelStack
        ) && let Some(stack) = &pr.access.merge.stack
        {
            let mut details = format!(
                "{effect}\nStack #{} into {} · bottom to top",
                stack.number, stack.base
            );
            for layer in stack.affected() {
                details.push_str(&format!(
                    "\n#{} {}\n{} at {}\ninto {} at {}",
                    layer.number, layer.title, layer.branch, layer.head, layer.base, layer.base_oid
                ));
            }
            return details;
        }
        format!("{}\nBase {} at {}", effect, pr.base, pr.base_oid)
    }
}

impl Gh {
    pub(super) fn merge(&self, repo: &str, pr: &Pull, plan: MergePlan) -> Result<(), String> {
        let id = ("id", pr.id.as_str());
        let head = ("head", pr.head.as_str());
        let valid = match plan {
            MergePlan::Now(method) => {
                let result = self.mutate(
                    "mergePullRequest",
                    "$id:ID!,$head:GitObjectID!,$method:PullRequestMergeMethod!",
                    "pullRequestId:$id,expectedHeadOid:$head,mergeMethod:$method",
                    "pullRequest{id state}",
                    &[id, head, ("method", method.graphql())],
                )?;
                result["pullRequest"]["id"] == pr.id && result["pullRequest"]["state"] == "MERGED"
            }
            MergePlan::Stack(method) => {
                let result = self.api(
                    &format!("repos/{repo}/pulls/{}/merge-async", pr.number),
                    &[
                        "-X",
                        "PUT",
                        "-f",
                        &format!("merge_method={}", method.graphql().to_ascii_lowercase()),
                        "-f",
                        "merge_action=default",
                        "-f",
                        &format!("sha={}", pr.head),
                    ],
                )?;
                match result["status"].as_str() {
                    Some("merged"|"enqueued")=>true,
                    Some("pending")=>result["details"]["uuid"].as_str().is_some_and(|s|!s.is_empty()),
                    Some("failed")=>return Err("GitHub declined the stack merge. Refresh and review the branch requirements.".into()),
                    _=>false,
                }
            }
            MergePlan::Auto(_) | MergePlan::AutoQueue | MergePlan::AutoStack(_) => {
                let mut args = vec![id, head];
                let mut variables = String::from("$id:ID!,$head:GitObjectID!");
                let mut fields = String::from("pullRequestId:$id,expectedHeadOid:$head");
                if let MergePlan::Auto(method) | MergePlan::AutoStack(method) = plan {
                    args.push(("method", method.graphql()));
                    variables.push_str(",$method:PullRequestMergeMethod!");
                    fields.push_str(",mergeMethod:$method");
                }
                let selection = if matches!(plan, MergePlan::AutoStack(_)) {
                    fields.push_str(",includeStack:true");
                    "pullRequest{id headRefOid autoMergeRequest(includeStack:true){mergeMethod pullRequest{number}}}"
                } else {
                    "pullRequest{id headRefOid autoMergeRequest{mergeMethod} isInMergeQueue}"
                };
                let result = self.mutate(
                    "enablePullRequestAutoMerge",
                    &variables,
                    &fields,
                    selection,
                    &args,
                )?;
                let now = &result["pullRequest"];
                now["id"] == pr.id
                    && now["headRefOid"] == pr.head
                    && match plan {
                        MergePlan::Auto(method) => {
                            now["autoMergeRequest"]["mergeMethod"] == method.graphql()
                        }
                        MergePlan::AutoStack(method) => {
                            now["autoMergeRequest"]["mergeMethod"] == method.graphql()
                                && now["autoMergeRequest"]["pullRequest"]["number"] == pr.number
                        }
                        _ => now["autoMergeRequest"].is_object() || now["isInMergeQueue"] == true,
                    }
            }
            MergePlan::Cancel | MergePlan::CancelStack => {
                let (input, selection) = if plan == MergePlan::CancelStack {
                    (
                        "pullRequestId:$id,includeStack:true",
                        "pullRequest{id headRefOid autoMergeRequest(includeStack:true){enabledAt}}",
                    )
                } else {
                    (
                        "pullRequestId:$id",
                        "pullRequest{id headRefOid autoMergeRequest{enabledAt}}",
                    )
                };
                let result = self.mutate(
                    "disablePullRequestAutoMerge",
                    "$id:ID!",
                    input,
                    selection,
                    &[id],
                )?;
                let now = &result["pullRequest"];
                now["id"] == pr.id
                    && now["headRefOid"] == pr.head
                    && now.get("autoMergeRequest").is_some_and(Value::is_null)
            }
            MergePlan::Queue | MergePlan::Dequeue => {
                let selection = "mergeQueueEntry{id pullRequest{id headRefOid isInMergeQueue}}";
                let result = if plan == MergePlan::Queue {
                    self.mutate(
                        "enqueuePullRequest",
                        "$id:ID!,$head:GitObjectID!",
                        "pullRequestId:$id,expectedHeadOid:$head",
                        selection,
                        &[id, head],
                    )?
                } else {
                    self.mutate("dequeuePullRequest", "$id:ID!", "id:$id", selection, &[id])?
                };
                let now = &result["mergeQueueEntry"]["pullRequest"];
                now["id"] == pr.id
                    && now["headRefOid"] == pr.head
                    && now["isInMergeQueue"] == (plan == MergePlan::Queue)
            }
        };
        valid.then_some(()).ok_or_else(|| INVALID.into())
    }
}
