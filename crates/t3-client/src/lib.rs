//! Direct client for a T3 Code environment's protocol 2 WebSocket.
//!
//! One worker owns the socket and projections. Keep the connection alive while
//! awaiting events. Dropping it ends the subscriptions and leaves server runs alone.
mod activity;
pub use activity::{
    Activity, ActivityKind, Checkpoint, DiffRequest, MessageItem, MessagePhase, RepositoryDiff,
    TurnDiff,
};
mod direct;
pub use direct::{SshForward, direct_origin};
mod files;
mod git;
mod history;
pub use files::{Checkout, FileRequest, FileSave, Files, Preview, Read, TrackedFolder};
pub use git::{
    CommitOutcome, GitFile, GitIndex, GitRef, GitStatus, IndexAction, RefPage, RefQuery,
};
pub use history::History;
mod projection;
mod questions;
pub use questions::{Answer, Choice, DraftAnswer, Question, Questions};
mod queue;
mod rpc;
pub use queue::{QueueChange, Queued};
mod steering;
pub use steering::{Sessions, Steering, SteeringTarget};
mod threads;
pub use threads::{Placement, ThreadChange, ThreadFeatures};
pub mod terminal;
mod uploads;
pub use uploads::{Attachment, IMAGE_LIMIT, TOTAL_IMAGE_BYTES, UploadImage};

use async_channel::{Receiver, Sender};
use direct::{Credential, Endpoint};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::Arc;

pub struct Connection {
    commands: Sender<Command>,
    events: Receiver<Event>,
    recovery: Receiver<Recovery>,
    standby: Receiver<Recovery>,
}

/// One transport retry, bound to the original route and environment. It contains
/// only the in-memory session, never a pairing code or a queue of commands.
pub struct Recovery {
    endpoint: Endpoint,
    bearer: tungstenite::http::HeaderValue,
    environment_id: String,
}

impl Recovery {
    pub fn reconnect(self) -> Result<Connection, Error> {
        Connection::start(
            self.endpoint,
            Credential::Bearer(self.bearer),
            Some(self.environment_id),
        )
    }
}

impl Connection {
    #[cfg(feature = "test-support")]
    pub fn fixture() -> (Self, Receiver<Command>) {
        let (commands, receive) = async_channel::bounded(32);
        let (_, events) = async_channel::bounded(16);
        let (_, recovery) = async_channel::bounded(1);
        let (_, standby) = async_channel::bounded(1);
        (
            Self {
                commands,
                events,
                recovery,
                standby,
            },
            receive,
        )
    }

    /// Start one connection attempt with an environment-issued bearer token.
    /// The endpoint is the explicit origin, optionally ending in /ws.
    pub fn connect(endpoint: &str, bearer: &str) -> Result<Self, Error> {
        Self::start(
            Endpoint::parse(endpoint)?,
            Credential::bearer(bearer)?,
            None,
        )
    }

    /// Exchange a one-time code or a /pair#token= link for this origin. The resulting
    /// bearer stays in memory for this session and checked transport retries.
    pub fn pair(endpoint: &str, code: &str) -> Result<Self, Error> {
        let endpoint = Endpoint::parse(endpoint)?;
        let credential = Credential::pairing(&endpoint, code)?;
        Self::start(endpoint, credential, None)
    }

    /// Exchange the raw one-time code received over the trusted SSH channel.
    pub fn pair_ssh(forward: SshForward, code: &str) -> Result<Self, Error> {
        let endpoint = Endpoint::ssh(forward)?;
        let credential = Credential::pairing(&endpoint, code)?;
        Self::start(endpoint, credential, None)
    }

    /// Check the previous environment's identity before sending any credential.
    /// Set pairing for a one-time code or a direct pairing link.
    pub fn reconnect(
        endpoint: &str,
        credential: &str,
        pairing: bool,
        environment_id: &str,
    ) -> Result<Self, Error> {
        let endpoint = Endpoint::parse(endpoint)?;
        let credential = if pairing {
            Credential::pairing(&endpoint, credential)?
        } else {
            Credential::bearer(credential)?
        };
        Self::start(endpoint, credential, Some(environment_id.to_owned()))
    }

    fn start(
        endpoint: Endpoint,
        mut credential: Credential,
        mut expected: Option<String>,
    ) -> Result<Self, Error> {
        if endpoint.revoked() {
            return Err(Error::Closed);
        }
        let (commands, receive) = async_channel::bounded(32);
        let (publish, events) = async_channel::bounded(16);
        let (retry, recovery) = async_channel::bounded(1);
        let (park, standby) = async_channel::bounded(1);
        std::thread::Builder::new()
            .name("t3-environment".into())
            .spawn(move || {
                let result = endpoint
                    .open(&mut credential, &mut expected, &receive)
                    .and_then(|session| {
                        if endpoint.direct()
                            && let Credential::Bearer(bearer) = &credential
                        {
                            let _ = park.try_send(Recovery {
                                endpoint: endpoint.clone(),
                                bearer: bearer.clone(),
                                environment_id: session.environment_id.clone(),
                            });
                        }
                        rpc::run(session, &receive, &publish)
                    });
                if let Err(error) = result {
                    receive.close();
                    if !endpoint.revoked()
                        && matches!(error, Error::Closed | Error::Unavailable | Error::Timeout)
                        && let (Some(environment_id), Credential::Bearer(bearer)) =
                            (expected, credential)
                    {
                        let _ = retry.try_send(Recovery {
                            endpoint,
                            bearer,
                            environment_id,
                        });
                    }
                    let _ = publish.send_blocking(Event::Disconnected(error));
                }
            })
            .map_err(|_| Error::Unavailable)?;
        Ok(Self {
            commands,
            events,
            recovery,
            standby,
        })
    }

    /// Retire a live direct connection after switching routes. Its sign-in can
    /// only reconnect to this exact origin. SSH leases never leave their owner.
    pub fn park(self) -> Option<Recovery> {
        if self.commands.is_closed() {
            return self.take_recovery().filter(|s| s.endpoint.direct());
        }
        self.standby.try_recv().ok()
    }

    /// Available once after a transient disconnect. A new connection rechecks
    /// the public descriptor before authorization and loads current grants.
    pub fn take_recovery(&self) -> Option<Recovery> {
        self.recovery
            .try_recv()
            .ok()
            .filter(|retry| !retry.endpoint.revoked())
    }

    /// Cloned receivers share one stream. Use one consumer per environment.
    pub fn events(&self) -> &Receiver<Event> {
        &self.events
    }

    /// Queue a command without waiting for network I/O. Check the matching
    /// Accepted, Launched, FileSaved, Committed or Error event for its outcome.
    pub fn send(&self, command: Command) -> Result<(), Error> {
        self.commands.try_send(command).map_err(|error| {
            if error.is_closed() {
                Error::Closed
            } else {
                Error::Busy
            }
        })
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.commands.close();
        self.events.close();
    }
}

/// The base of a new worktree is HEAD in the server's project checkout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Workspace {
    #[default]
    Root,
    Worktree,
}

#[derive(Clone)]
pub enum Command {
    /// Follow the server's model catalog until this connection closes.
    WatchModels,
    /// Read the server's current provider catalog without replacing a thread subscription.
    RefreshModels,
    /// The live shell intentionally omits archived threads.
    ReadArchive,
    GitStatus(Checkout),
    /// A successful preview or staging change yields a new GitStatus.
    /// A staged commit yields Committed.
    Index {
        status: Arc<GitStatus>,
        action: IndexAction,
    },
    ListRefs(RefQuery),
    Commit {
        status: Arc<GitStatus>,
        paths: Vec<String>,
        message: String,
    },
    /// Replaces the previous detail subscription.
    Open(String),
    /// Load the next page for this thread using only the server-issued cursor.
    LoadEarlier(String),
    Close,
    /// Apply one explicit change to the row the user saw.
    Manage {
        thread: Arc<ThreadSummary>,
        change: ThreadChange,
    },
    Queue {
        thread: Arc<ThreadSummary>,
        observed: Vec<Arc<Queued>>,
        change: QueueChange,
    },
    /// Read an immutable range, including any tracked repositories.
    Diff(DiffRequest),
    /// Search a thread's server checkout or request a text preview.
    Files(FileRequest),
    Issues {
        request_id: uuid::Uuid,
        query: globe_core::git::issues::browse::Query,
    },
    /// A disconnect before the publish receipt leaves delivery uncertain.
    IssueChange {
        request_id: uuid::Uuid,
        request: globe_core::git::issues::remote::Request,
    },
    /// Save an edited preview once. A new write needs a confirmed preview.
    SaveFile(FileSave),
    Terminal(terminal::Command),
    /// Freeze the observed run, permissions and model at Submit. If the server
    /// has changed them in the meantime, the caller must review the new state.
    Send {
        thread: Arc<ThreadSummary>,
        model_selection: Option<ModelSelection>,
        text: String,
        images: Vec<UploadImage>,
        /// Require this exact run, provider session and delivery mode.
        steer: Option<SteeringTarget>,
    },
    Interrupt {
        thread_id: String,
        run_id: String,
    },
    Answer {
        thread_id: String,
        request: Arc<Questions>,
        drafts: std::collections::BTreeMap<String, DraftAnswer>,
    },
    AnswerWithFiles {
        thread_id: String,
        request: Arc<Questions>,
        drafts: std::collections::BTreeMap<String, DraftAnswer>,
        files: Vec<globe_core::session::attachments::AnswerFile>,
    },
    Respond {
        thread_id: String,
        request_id: String,
        decision: Decision,
    },
    /// Read the owner's selected conversation for an explicit transfer.
    ReviewCopy {
        environment_id: String,
        project_id: String,
        thread_id: String,
    },
    /// Copy only the reviewed exchange text into the specified paired project.
    CopyThread {
        environment_id: String,
        project_id: String,
        copy: globe_core::portable::ThreadCopy,
    },
    /// Starts in the selected workspace with approval-required permissions.
    /// Empty text creates a thread without dispatching a turn.
    Launch {
        project_id: String,
        title: String,
        model_selection: ModelSelection,
        workspace: Workspace,
        plan: bool,
        images: Vec<UploadImage>,
        text: String,
    },
}

#[derive(Clone)]
pub enum Event {
    Config(Config),
    Models(Result<Vec<Provider>, Error>),
    Archive(Result<Shell, Error>),
    Copied(Result<String, Error>),
    CopyReview(Result<globe_core::portable::ThreadCopy, Error>),
    GitStatus {
        checkout: Checkout,
        result: Result<Arc<GitStatus>, Error>,
    },
    Refs {
        request: RefQuery,
        result: Result<Arc<RefPage>, Error>,
    },
    Committed {
        checkout: Checkout,
        result: Result<CommitOutcome, Error>,
    },
    /// Full, active shell after a batch of updates.
    Shell(Shell),
    /// Full detail for the selected thread. Always match its id to the current selection.
    Thread(Thread),
    /// An ended subscription says nothing about outstanding writes.
    ThreadEnded {
        thread_id: String,
        error: Error,
    },
    /// A read never acknowledges or fails a pending mutation.
    Diff {
        request: DiffRequest,
        result: Result<Arc<TurnDiff>, Error>,
    },
    Files {
        request: FileRequest,
        result: Result<Arc<Files>, Error>,
    },
    Issues {
        request_id: uuid::Uuid,
        result: Result<Arc<globe_core::git::issues::browse::Page>, Error>,
    },
    IssueChange {
        request_id: uuid::Uuid,
        result: Result<Arc<globe_core::git::issues::remote::Reply>, Error>,
    },
    FileSaved {
        request: FileSave,
        result: Result<Arc<Files>, Error>,
    },
    Terminal(terminal::Update),
    Launched(String),
    /// The server accepted this command. Its effects may still be running.
    Accepted {
        thread_id: String,
    },
    Error(Error),
    Disconnected(Error),
}

#[derive(Clone)]
pub struct Config {
    pub environment_id: String,
    pub label: String,
    pub server_version: String,
    pub can_operate: bool,
    pub can_read_files: bool,
    pub can_read_issues: bool,
    pub can_edit_issues: bool,
    pub can_write_files: bool,
    pub can_read_git: bool,
    pub can_write_git: bool,
    pub can_upload_images: bool,
    pub can_upload_files: bool,
    pub can_upload_answers: bool,
    pub can_use_terminal: bool,
    pub threads: ThreadFeatures,
    pub providers: Vec<Provider>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Provider {
    pub instance_id: String,
    pub driver: String,
    pub display_name: Option<String>,
    pub enabled: bool,
    pub installed: bool,
    pub status: String,
    pub auth: Option<ProviderAuth>,
    pub availability: Option<String>,
    pub message: Option<String>,
    #[serde(default)]
    show_interaction_mode_toggle: bool,
    #[serde(default)]
    supports_message_attachments: bool,
    pub models: Vec<Model>,
}

#[derive(Clone, Deserialize)]
pub struct ProviderAuth {
    pub status: String,
}

impl Provider {
    pub fn available(&self) -> bool {
        self.enabled
            && self.installed
            && !matches!(self.status.as_str(), "error" | "disabled")
            && self.availability.as_deref() != Some("unavailable")
            && !self
                .auth
                .as_ref()
                .is_some_and(|a| a.status == "unauthenticated")
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Model {
    pub slug: String,
    pub name: String,
    #[serde(default)]
    pub is_default: bool,
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelSelection {
    pub instance_id: String,
    pub model: String,
    // Preserve provider-specific settings when reusing a server selection.
    #[serde(skip_serializing_if = "Option::is_none")]
    options: Option<serde_json::Value>,
}

impl ModelSelection {
    pub fn host_agent(&self) -> bool {
        self.instance_id.starts_with("orbitAcp-")
    }

    fn available_host_agent<'a>(&self, providers: &'a [Provider]) -> Option<&'a Provider> {
        providers.iter().find(|provider| {
            provider.instance_id == self.instance_id
                && provider.driver == "acpRegistry"
                && provider.available()
                && provider.models.iter().any(|entry| entry.slug == self.model)
        })
    }

    pub fn can_plan(&self, providers: &[Provider]) -> bool {
        if !self.host_agent() {
            return self.instance_id != "orbitExternal";
        }
        self.available_host_agent(providers)
            .is_some_and(|agent| agent.show_interaction_mode_toggle)
    }

    pub fn accepts_attachments(&self, providers: &[Provider]) -> bool {
        if !self.host_agent() {
            return self.instance_id != "orbitExternal";
        }
        self.available_host_agent(providers)
            .is_some_and(|agent| agent.supports_message_attachments)
    }

    pub fn new(instance_id: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            instance_id: instance_id.into(),
            model: model.into(),
            options: None,
        }
    }
}

#[derive(Clone, Default)]
pub struct Shell {
    pub projects: Vec<Arc<Project>>,
    pub threads: Vec<Arc<ThreadSummary>>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: String,
    pub title: String,
    pub workspace_root: String,
    #[serde(default)]
    pub tracked_folders: Vec<TrackedFolder>,
    pub default_model_selection: Option<ModelSelection>,
    pub default_thread_env_mode: Option<String>,
    pub archived_at: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSummary {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub status: String,
    pub branch: Option<String>,
    /// A path on the owning server. Never resolve it against the local filesystem.
    pub worktree_path: Option<String>,
    pub active_run_id: Option<String>,
    pub active_provider_thread_id: Option<String>,
    #[serde(default)]
    pub latest_run_stop_requested: bool,
    pub updated_at: String,
    pub model_selection: ModelSelection,
    pub runtime_mode: String,
    #[serde(default)]
    pub interaction_mode: String,
    pub last_error: Option<String>,
    #[serde(flatten)]
    pub placement: Placement,
}

#[derive(Clone)]
pub struct Thread {
    pub id: String,
    pub history: History,
    pub sessions: Sessions,
    pub queue: Vec<Arc<Queued>>,
    pub messages: Vec<Arc<Message>>,
    pub activity: Vec<Arc<Activity>>,
    pub checkpoints: Vec<Arc<Checkpoint>>,
    pub approvals: Vec<Approval>,
    pub questions: Vec<Arc<Questions>>,
}

#[derive(Clone, Deserialize, Eq, PartialEq, Hash)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub id: String,
    pub thread_id: String,
    pub run_id: Option<String>,
    #[serde(skip)]
    pub item: MessageItem,
    pub role: String,
    pub text: String,
    pub streaming: bool,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
}

#[derive(Clone)]
pub struct Approval {
    pub id: String,
    pub prompt: String,
    pub kind: String,
    pub options: Vec<ApprovalOption>,
}

#[derive(Clone, Deserialize)]
pub struct ApprovalOption {
    pub label: String,
    pub decision: Decision,
    pub warning: Option<String>,
    scope: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Decision {
    Accept,
    AcceptForSession,
    AcceptAlways,
    Decline,
    Cancel,
}

/// Only local descriptions cross the UI boundary. Server errors can contain
/// credentials, request bodies, or details from other users' sessions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidEndpoint,
    InsecureEndpoint,
    Authentication,
    PermissionDenied,
    Incompatible,
    Unsupported,
    Uncertain,
    EnvironmentChanged,
    Unavailable,
    Timeout,
    Protocol,
    Closed,
    Busy,
    StaleSelection,
    InvalidCommand,
    InvalidFile,
    FileChanged,
    Image,
    Rejected,
    SubscriptionEnded,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidEndpoint => {
                "Enter a T3 server origin without credentials, a query or a fragment."
            }
            Self::InsecureEndpoint => "Use HTTPS or WSS outside loopback.",
            Self::Authentication => {
                "T3 did not accept this credential. Check the session or pair again."
            }
            Self::PermissionDenied => "This T3 session lacks the required permission.",
            Self::Incompatible => "This client requires T3 orchestration protocol 2.",
            Self::Unsupported => "This server does not support that operation.",
            Self::Uncertain => "The server could not confirm the result. Check before retrying.",
            Self::EnvironmentChanged => "The endpoint answered as a different T3 environment.",
            Self::Unavailable => {
                "Could not reach the T3 server. Check the address and TLS certificate."
            }
            Self::Timeout => "The T3 server stopped responding. Check the thread before retrying.",
            Self::Protocol => "The T3 server sent an invalid response.",
            Self::Closed => "The T3 connection closed. Check the thread before retrying.",
            Self::Busy => "The T3 connection has too many pending commands. Try again shortly.",
            Self::StaleSelection => "That T3 thread, run or approval is no longer current.",
            Self::InvalidCommand => "Check the project, thread, model and message.",
            Self::InvalidFile => {
                "Use complete UTF-8 text up to 512 KiB with LF line endings and lines up to 10,000 bytes."
            }
            Self::FileChanged => {
                "The server file changed or was deleted. Review the latest version before saving."
            }
            Self::Image => {
                "Select up to 100 files, including 10 PNG or JPEG images, totaling at most 30 MiB."
            }
            Self::Rejected => "The T3 server rejected this command. Check the thread and provider.",
            Self::SubscriptionEnded => "The T3 subscription ended. Open it again to refresh.",
        })
    }
}

impl std::error::Error for Error {}
