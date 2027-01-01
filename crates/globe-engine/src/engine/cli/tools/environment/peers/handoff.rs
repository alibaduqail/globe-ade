use super::{
    balance::{Candidate, Health, Load, Plan, Preference, Settings},
    *,
};
use crate::{
    engine::cli::tools::{independent, tasks},
    thread::Thread,
};
use globe_core::{
    git::handoff,
    portable::{DraftPatch, HandoffPatch, RepositoryPatch, ThreadCopy, shareable_text},
};
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Handoff {
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    thread_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    environment_id: Option<PeerId>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    project_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    continuation_prompt: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    new_file_paths: Option<Vec<String>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    patch_paths: Option<Vec<String>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    repository_patches: Option<Vec<RepositorySelection>>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RepositorySelection {
    repository: std::path::PathBuf,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    patch_paths: Option<Vec<String>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    new_file_paths: Option<Vec<String>>,
}

fn selection_size(modified: Option<&[String]>, added: Option<&[String]>) -> Option<usize> {
    let mut total = 0;
    for files in [modified, added].into_iter().flatten() {
        if files.is_empty() || files.iter().any(|file| file.is_empty() || file.len() > 256) {
            return None;
        }
        total += files.len();
    }
    (total > 0).then_some(total)
}

#[derive(PartialEq, Eq)]
struct Changes {
    primary: handoff::Patch,
    others: Vec<(String, handoff::Patch)>,
}

impl Changes {
    fn portable(&self) -> HandoffPatch {
        // Revalidation keeps each full checkout identity local.
        if self.others.is_empty() {
            return HandoffPatch::Single(DraftPatch {
                base: self.primary.base[..12].to_owned(),
                diff: self.primary.diff.clone(),
            });
        }
        let repositories = std::iter::once(("primary", &self.primary))
            .chain(
                self.others
                    .iter()
                    .map(|(name, patch)| (name.as_str(), patch)),
            )
            .map(|(name, patch)| RepositoryPatch {
                repository: name.to_owned(),
                base: patch.base[..12].to_owned(),
                diff: patch.diff.clone(),
            })
            .collect();
        HandoffPatch::Multiple { repositories }
    }
}

/// The chosen server and, when balancing was used, the explanation for the owner.
type Destination = (Arc<Peer>, Option<String>);

/// Threads that keep a computer busy, in the words of `t3_thread_list`.
const BUSY: [&str; 4] = ["starting", "preparing", "running", "queued"];

fn project_id(text: &str) -> bool {
    Uuid::try_parse(text).is_ok_and(|id| !id.is_nil() && id.to_string() == text)
}

/// The id as it travels, which is also the key of its saved preference.
fn environment(id: &PeerId) -> String {
    json!(id).as_str().unwrap_or_default().to_owned()
}

#[derive(PartialEq, Eq)]
struct Transcript {
    source: String,
    thread: String,
    title: String,
    copy: ThreadCopy,
}

impl Request<'_> {
    fn choose<T>(&self, choices: Vec<(T, String)>) -> Result<Option<T>, String> {
        if choices.is_empty() {
            return Err(MISSING.into());
        }
        let (options, choices): (Vec<_>, Vec<_>) = choices.into_iter().unzip();
        let answer = desktop::private(
            self.parent,
            self.key,
            Some(self.socket),
            DesktopAction::PeerDestination {
                project: self.owner.project.clone(),
                choices,
            },
            Duration::from_secs(300),
        )?;
        self.current(|_| Ok(()))?;
        match answer {
            Reply::Tool(Value::Bool(false)) => Ok(None),
            Reply::Tool(value) => {
                let index = value
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .ok_or(CHANGED)?;
                Ok(Some(options.into_iter().nth(index).ok_or(CHANGED)?))
            }
            _ => Err(CHANGED.into()),
        }
    }

    /// Also returns, for the review, how load balancing chose the destination.
    fn destination(
        &self,
        expected: Option<&PeerId>,
        source: &str,
        project: Option<&str>,
        draft_support: Option<(bool, bool)>,
    ) -> Result<Option<Destination>, String> {
        let now = Timestamp::now();
        let linked = self.links()?;
        // A specified destination must never fall through to a different server.
        if let Some(id) = expected {
            return linked
                .into_iter()
                .find(|p| &p.id == id && p.expires > now)
                .map(|p| Some((p, None)))
                .ok_or_else(|| MISSING.into());
        }
        // Balancing only ranks servers this turn already linked. Linking one
        // stays the user's separate choice below.
        if linked.iter().any(|p| p.expires > now)
            && let Some(settings) = self.balancing()
        {
            return self.balanced(linked, &settings, source, project, draft_support);
        }
        let mut linked: Vec<_> = linked.into_iter().filter(|p| p.expires > now).collect();
        let peer = match linked.len() {
            0 => {
                let servers = self.current(|peers| Ok(peers.destinations()))?;
                let Some(name) = self.choose(servers)? else {
                    return Ok(None);
                };
                self.link(&name, None)?
            }
            1 => linked.pop(),
            _ => self.choose(
                linked
                    .into_iter()
                    .map(|p| {
                        let label = p.review();
                        (p, label)
                    })
                    .collect(),
            )?,
        };
        Ok(peer.map(|p| (p, None)))
    }

    /// A file Globe can't read leaves the choice to the user.
    fn balancing(&self) -> Option<Settings> {
        let archive = self.parent.engine.archive()?;
        Settings::read(archive.root())
            .ok()
            .filter(|settings| settings.enabled)
    }

    fn balanced(
        &self,
        linked: Vec<Arc<Peer>>,
        settings: &Settings,
        source: &str,
        project: Option<&str>,
        draft_support: Option<(bool, bool)>,
    ) -> Result<Option<Destination>, String> {
        let now = Timestamp::now();
        let mut candidates = Vec::new();
        for peer in &linked {
            let host = environment(&peer.id);
            let preference = settings.environment(&host);
            let mut candidate = Candidate {
                label: peer.name().to_owned(),
                host,
                bound: false,
                granted: false,
                supported: true,
                health: Health::Expired,
                load: Load::Unknown,
                preference,
            };
            // The user ruled this server out, so nothing contacts it.
            if peer.expires > now && preference != Preference::Never {
                candidate.health = Health::Unreachable;
                if let Ok(target) = peer.read(ReadTool::Environment, json!({}), || self.live(peer))
                {
                    let scope = &target["handoff"];
                    let granted = scope["projectId"].as_str().filter(|text| project_id(text));
                    candidate.health = Health::Ready;
                    candidate.granted = granted.is_some()
                        && scope["sourceEnvironmentId"] == source
                        && target["environmentId"] != source;
                    candidate.bound =
                        granted.is_some_and(|id| project.is_none_or(|wanted| wanted == id));
                    if let Some((patch, multiple)) = draft_support
                        && candidate.granted
                        && candidate.bound
                    {
                        candidate.supported =
                            Peer::check_draft_support(&target, patch, multiple).is_ok();
                    }
                    if let Some(id) = granted
                        .filter(|_| candidate.granted && candidate.bound && candidate.supported)
                    {
                        candidate.load = self.load(peer, id);
                    }
                }
            }
            candidates.push(candidate);
        }
        for peer in &linked {
            self.live(peer)?;
        }
        let plan = Plan::new(candidates);
        let summary = plan
            .rows()
            .iter()
            .map(|row| format!("{}  {}", row.label, row.status()))
            .collect::<Vec<_>>()
            .join("\n");
        let find = |host: &String| {
            linked
                .iter()
                .find(|p| environment(&p.id) == *host)
                .cloned()
                .ok_or(CHANGED)
        };
        let eligible: Vec<_> = plan.eligible().collect();
        let Some(first) = eligible.first() else {
            return Err(format!(
                "Load balancing found no linked server that can take this thread. No conversation was sent.\n{summary}"
            ));
        };
        let recommended = find(&first.host)?;
        let peer = if eligible.len() == 1 {
            recommended.clone()
        } else {
            let choices = eligible
                .iter()
                .enumerate()
                .map(|(index, row)| {
                    let mark = if index == 0 { "Recommended · " } else { "" };
                    let peer = find(&row.host)?;
                    let label =
                        format!("{mark}{} · {}\n{}", row.label, row.status(), peer.review());
                    Ok((peer, label))
                })
                .collect::<Result<Vec<_>, &str>>()?;
            let Some(peer) = self.choose(choices)? else {
                return Ok(None);
            };
            peer
        };
        let how = if Arc::ptr_eq(&peer, &recommended) {
            format!(
                "Chosen by load balancing. {}",
                plan.reason().unwrap_or_default()
            )
        } else {
            "Chosen instead of the load balancing recommendation.".to_owned()
        };
        Ok(Some((peer, Some(format!("{how}\n{summary}")))))
    }

    fn load(&self, peer: &Arc<Peer>, project: &str) -> Load {
        let args = json!({"projectId":project,"statuses":BUSY,"limit":1});
        peer.read(ReadTool::ThreadList, args, || self.live(peer))
            .ok()
            .and_then(|reply| reply["total"].as_u64())
            .and_then(|total| u32::try_from(total).ok())
            .map_or(Load::Unknown, Load::Running)
    }

    fn check_child(
        &self,
        handle: &ThreadHandle,
        parent: &Thread,
        guard: &crate::engine::Inner,
    ) -> Result<(), String> {
        let child = &guard.thread;
        let record = child.record();
        let owned = match record.delegated_by() {
            Some(id) => id == self.parent.id() && child.supervised(),
            None => independent::owned(self.parent, child, false).is_some(),
        };
        if guard.closed
            || guard.deleted
            || !owned
            || record.project != parent.record().project
            || record.side_chat().is_some()
            || record.side_context().is_some()
            || self
                .parent
                .engine
                .thread(handle.id())
                .is_none_or(|current| !Arc::ptr_eq(&current.slot, &handle.slot))
        {
            return Err("Choose an idle supervised child of this conversation.".into());
        }
        Ok(())
    }

    fn transcript(&self, child: Option<&ThreadHandle>) -> Result<Transcript, String> {
        let archive = self.parent.engine.archive().ok_or(STALE)?;
        let id =
            crate::identity::project(archive.writable_root().ok_or(STALE)?, &self.owner.project)
                .map_err(|_| "Could not identify this project for handoff.")?;
        let capture = || -> Result<Option<Transcript>, String> {
            self.parent
                .read_open(|thread| {
                    if update::caller(self.parent, thread, self.key, self.socket).as_ref()
                        != Ok(&self.owner)
                    {
                        return Err(STALE.into());
                    }
                    let guard = if let Some(handle) = child {
                        let Ok(guard) = handle.slot.inner.try_lock() else {
                            return Ok(None);
                        };
                        self.check_child(handle, thread, &guard)?;
                        Some(guard)
                    } else {
                        None
                    };
                    let child = guard.as_ref().map(|guard| &guard.thread);
                    let source = child.unwrap_or(thread);
                    let copy = thread.peer_copy(child)?;
                    let title = source.record().title.trim();
                    // A fork's default title comes from an inherited prompt.
                    let inherited =
                        child.is_some_and(|t| t.record().parent().is_some_and(|p| p.turn > 0));
                    let title = if !inherited
                        && title.encode_utf16().count() <= 120
                        && !title.chars().any(char::is_control)
                        && shareable_text(title)
                        && (child.is_none() || Thread::valid_continuation(title))
                    {
                        title
                    } else {
                        "Copied conversation"
                    };
                    Ok(Some(Transcript {
                        source: format!("orbit-{id}"),
                        thread: source.id().into(),
                        title: title.into(),
                        copy,
                    }))
                })
                .ok_or(STALE)?
        };
        if let Some(copy) = capture()? {
            return Ok(copy);
        }
        // A background save may briefly own the child. Wait without the parent
        // lock, then revalidate both conversations in the same snapshot.
        drop(child.ok_or(STALE)?.lock());
        capture()?.ok_or_else(|| "The child is busy. Try again.".into())
    }
}

impl Handoff {
    pub(in crate::engine::cli::tools) fn run(
        self,
        parent: &ThreadHandle,
        key: &str,
        socket: Option<&UnixStream>,
    ) -> Result<Reply, String> {
        let request = Request::start(parent, key, socket)?;
        if self
            .continuation_prompt
            .as_deref()
            .is_some_and(|text| !Thread::valid_continuation(text))
        {
            return Err("Use a nonblank continuationPrompt of up to 120,000 characters without credentials, hidden text, commands or private paste references.".into());
        }
        let child = self
            .thread_id
            .as_deref()
            .filter(|id| *id != parent.id())
            .map(|id| tasks::child(parent, id).or_else(|_| independent::find(parent, id, false)))
            .transpose()?;
        let extra = self.repository_patches.as_deref().unwrap_or_default();
        let has_patch = self.patch_paths.is_some()
            || self.new_file_paths.is_some()
            || self.repository_patches.is_some();
        if has_patch {
            let count = selection_size(self.patch_paths.as_deref(), self.new_file_paths.as_deref())
                .and_then(|n| {
                    extra.iter().try_fold(n, |n, selection| {
                        if !selection.repository.is_absolute() {
                            return None;
                        }
                        Some(
                            n + selection_size(
                                selection.patch_paths.as_deref(),
                                selection.new_file_paths.as_deref(),
                            )?,
                        )
                    })
                });
            if child.is_some()
                || self.repository_patches.is_some() && !(1..=3).contains(&extra.len())
                || !matches!(count, Some(1..=12))
            {
                return Err("Select 1 to 12 files in this chat's primary checkout and up to three approved repositories. Use patchPaths for tracked edits and newFilePaths for staged additions. Omit empty lists.".into());
            }
        }
        if let Some(handle) = &child {
            let _ = handle.opened().recv_blocking();
        }
        let transcript = request.transcript(child.as_ref())?;
        let draft_support = (self.continuation_prompt.is_some() || has_patch)
            .then_some((has_patch, !extra.is_empty()));
        let Some((peer, balanced)) = request.destination(
            self.environment_id.as_ref(),
            &transcript.source,
            self.project_id.as_deref(),
            draft_support,
        )?
        else {
            return Ok(Reply::Tool(
                json!({"status":"declined","message":"No conversation was sent."}),
            ));
        };
        let target = peer.read(ReadTool::Environment, json!({}), || request.live(&peer))?;
        let scope = &target["handoff"];
        if scope["sourceEnvironmentId"] != transcript.source
            || target["environmentId"] == transcript.source
        {
            return Err(format!(
                "The destination needs a receiving grant for {}. No conversation was sent.",
                transcript.source
            ));
        }
        let project = scope["projectId"]
            .as_str()
            .filter(|text| project_id(text))
            .ok_or(CHANGED)?;
        if self.project_id.as_deref().is_some_and(|id| id != project) {
            return Err("The linked grant does not cover this project.".into());
        }
        if self.continuation_prompt.is_some() || has_patch {
            Peer::check_draft_support(&target, has_patch, !extra.is_empty())?;
        }
        let capture = || -> Result<Option<Changes>, String> {
            if !has_patch {
                return Ok(None);
            }
            let (workspace, root) = parent
                .read_open(|thread| (thread.workspace(), thread.record().project.clone()))
                .ok_or(STALE)?;
            let workspace = workspace.ok_or(STALE)?;
            let modified = self.patch_paths.as_deref().unwrap_or_default();
            let primary = match &self.new_file_paths {
                None => handoff::capture(&workspace, modified)?,
                Some(added) => handoff::capture_with_additions(&workspace, modified, added)?,
            };
            let mut others = Vec::new();
            if !extra.is_empty() {
                policy::current().require(Capability::Desktop)?;
                let archive = parent.engine.archive().ok_or(STALE)?;
                let store = archive.writable_root().ok_or(STALE)?;
                for selection in extra {
                    let label = selection
                        .repository
                        .file_name()
                        .and_then(|name| name.to_str())
                        .ok_or(STALE)?;
                    let patch = handoff::capture_repository(
                        store,
                        &root,
                        &selection.repository,
                        selection.patch_paths.as_deref().unwrap_or_default(),
                        selection.new_file_paths.as_deref().unwrap_or_default(),
                    )?;
                    others.push((label.to_owned(), patch));
                }
            }
            Ok(Some(Changes { primary, others }))
        };
        let reviewed = capture()?;
        let patch = reviewed.as_ref().map(Changes::portable);
        let draft = match &patch {
            Some(patch) => Some(patch.draft(self.continuation_prompt.as_deref())
                .filter(|text| Thread::valid_continuation(text))
                .ok_or("This patch cannot be sent safely as a draft. Review the files or select fewer changes.")?),
            None => self.continuation_prompt.clone()
        };
        let unchanged = || {
            request.live(&peer)?;
            if request.transcript(child.as_ref())? != transcript {
                return Err("The conversation changed. Review a fresh copy.".into());
            }
            Ok(())
        };
        unchanged()?;
        let mut destination = format!("{}\nProject  {project}", peer.review());
        for selection in extra {
            destination.push_str(&format!(
                "\nSource repository  {}",
                selection.repository.display()
            ));
        }
        if let Some(note) = &balanced {
            destination.push_str("\n\n");
            destination.push_str(note);
        }
        let answer = desktop::private(
            parent,
            key,
            Some(request.socket),
            DesktopAction::PeerHandoff {
                project: request.owner.project.clone(),
                source_thread: transcript.thread.clone(),
                destination,
                title: transcript.title.clone(),
                copy: transcript.copy.clone(),
                has_patch: patch.is_some(),
                continuation_prompt: draft.clone(),
            },
            Duration::from_secs(300),
        )?;
        let proposed = |message: String| {
            Ok(Reply::Tool(json!({
                "state":"proposed","label":peer.name(),"environmentId":peer.id,"message":message
            })))
        };
        if !matches!(answer, Reply::Tool(Value::Bool(true))) {
            return proposed("The user declined. Nothing was copied.".into());
        }
        if let Some(edits) = &reviewed {
            unchanged()?;
            if capture()?.as_ref() != Some(edits) {
                return Err("The selected edits changed during review. Nothing was sent. Review a new patch.".into());
            }
        }
        // An interrupted turn changes the omitted count, but sends no new text.
        let handoff_id = {
            let mut sent = transcript.copy.clone();
            sent.omitted = 0;
            let scope = match &draft {
                Some(draft) => json!([peer.id, project, transcript.title, draft]),
                None => json!([peer.id, project, transcript.title]),
            };
            sent.copy_id(&scope.to_string()).ok_or(CHANGED)?
        };
        let timestamp = Timestamp::now().to_string();
        let messages: Vec<_> = transcript
            .copy
            .turns
            .iter()
            .flat_map(|turn| {
                [
                    json!({"role":"user","text":turn.user,"createdAt":timestamp}),
                    json!({"role":"assistant","text":turn.assistant,"createdAt":timestamp}),
                ]
            })
            .collect();
        let mut args = json!({
            "source":{"threadId":transcript.thread,"environmentId":transcript.source,"handoffId":handoff_id},
            "projectId":project,"title":transcript.title,"messages":messages
        });
        if let Some(draft) = &self.continuation_prompt {
            args["continuationPrompt"] = json!(draft);
        }
        if let Some(patch) = patch {
            args["gitPatch"] = json!(patch);
        }
        let receipt = peer.handoff(args, unchanged)?;
        let thread = receipt["threadId"].as_str().ok_or(CHANGED)?;
        if receipt["created"] == false {
            return proposed(format!(
                "The linked project already has this copy in thread {thread}. This retry left it unchanged and started no agent."
            ));
        }
        let draft = if reviewed.is_some() {
            " The selected edits are in an unsent draft. No changes were applied."
        } else if self.continuation_prompt.is_some() {
            " The continuation is an unsent draft in the destination desktop composer."
        } else {
            ""
        };
        proposed(format!(
            "The reviewed messages were copied to idle thread {thread}.{draft} The original stays here. No agent started."
        ))
    }
}
