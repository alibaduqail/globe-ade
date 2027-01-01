//! Effect RpcSerialization.layerJson. Request IDs and domain command IDs
//! are separate: one identifies an RPC, the other identifies a side effect.
use super::widgets;
use crate::{
    Fault,
    files::Method as Files,
    inspect::Read,
    terminal::{Method as Terminal, wire::Call},
    vcs,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(super) const UPLOAD: &str = "assets.persistChatAttachments";

// Effect uses numbers, the native client uses strings. They are distinct
// keys in the client's pending-call map, including 0 and "0".
#[derive(Clone, Debug, Deserialize, Serialize, Eq, Hash, PartialEq)]
#[serde(untagged)]
pub(super) enum RequestId {
    Number(i64),
    Text(String),
}

impl RequestId {
    pub(super) fn valid(&self) -> bool {
        match self {
            Self::Number(n) => n.unsigned_abs() < (1 << 53),
            Self::Text(s) => !s.is_empty() && s.len() <= 128,
        }
    }
}

// Inspect the envelope without building a JSON tree for a large image, or
// allowing the higher image limit to apply to other calls in a batch.
#[derive(Deserialize)]
struct Envelope<'a> {
    #[serde(rename = "_tag")]
    kind: &'a str,
    id: RequestId,
    tag: &'a str,
    #[serde(borrow)]
    payload: &'a serde_json::value::RawValue,
}

pub(super) fn large_upload(data: &[u8]) -> Result<(RequestId, &[u8]), ()> {
    let frame: Envelope<'_> = match data.iter().find(|b| !b.is_ascii_whitespace()) {
        Some(b'[') => {
            let [only]: [Envelope<'_>; 1] = serde_json::from_slice(data).map_err(|_| ())?;
            only
        }
        _ => serde_json::from_slice(data).map_err(|_| ())?,
    };
    if frame.kind != "Request" || frame.tag != UPLOAD {
        return Err(());
    }
    Ok((frame.id, frame.payload.get().as_bytes()))
}

#[derive(Deserialize)]
#[serde(tag = "_tag", rename_all_fields = "camelCase")]
pub(super) enum Frame {
    Ping,
    Ack {
        request_id: RequestId,
    },
    Interrupt {
        request_id: RequestId,
    },
    Request {
        id: RequestId,
        tag: String,
        payload: Value,
    },
}

#[derive(Clone)]
pub(super) enum Method {
    Probe,
    Config,
    Settings,
    RefreshProviders(String),
    RuntimeLimits,
    ConfigStream,
    Lifecycle,
    ProjectClones,
    HomeWidgets,
    WorkflowCapabilities,
    Workflow,
    App(crate::apps::Method, String),
    ChangeWidget(widgets::Change),
    Shell,
    ThreadTitles,
    ThreadLinks,
    SearchThreads,
    Find { thread: String, stream: bool },
    ThreadFamily(String),
    Thread(String),
    Projection(String),
    TurnItem(String),
    Read(Read),
    Vcs(vcs::Method, String),
    IssueChange,
    Git(vcs::Write, String),
    SaveFile,
    TerminalMetadata,
    Terminal(Call),
    Upload,
    CopyThread,
    ReviewCopy,
    Launch(String),
    Dispatch { command: String, kind: String },
    Guest(crate::guest::Call),
    Unknown,
}

fn identity(payload: &Value, field: &str) -> String {
    payload[field]
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 1024 && !s.chars().any(char::is_control))
        .unwrap_or("invalid")
        .into()
}

impl Method {
    pub(super) fn of(tag: &str, payload: &Value) -> Self {
        let terminal = |method| Self::Terminal(Call::new(method, payload));
        let checkout = |method| Self::Vcs(method, identity(payload, "cwd"));
        let git = |method| Self::Git(method, identity(payload, "cwd"));
        let app = |method| Self::App(method, identity(payload, "threadId"));
        match tag {
            UPLOAD => Self::Upload,
            "server.probe" => Self::Probe,
            "server.getConfig" => Self::Config,
            "server.getSettings" => Self::Settings,
            "server.refreshProviders" => Self::RefreshProviders(identity(payload, "instanceId")),
            "server.getProviderRuntimeModeLimits" => Self::RuntimeLimits,
            "subscribeServerConfig" => Self::ConfigStream,
            "subscribeServerLifecycle" => Self::Lifecycle,
            "subscribeProjectClones" => Self::ProjectClones,
            "homeWidgets.subscribe" => Self::HomeWidgets,
            "orbit.workflows.capabilities" => Self::WorkflowCapabilities,
            "orbit.workflows.run" => Self::Workflow,
            "orbit.mcpApps.servers" => app(crate::apps::Method::Servers),
            "orbit.mcpApps.tools" => app(crate::apps::Method::Tools),
            "mcpApps.callTool" => app(crate::apps::Method::Call),
            "mcpApps.readResource" => app(crate::apps::Method::Read),
            "mcpApps.toolInfo" => app(crate::apps::Method::Info),
            "homeWidgets.applyEdits" => Self::ChangeWidget(widgets::Change::Edit),
            "homeWidgets.delete" => Self::ChangeWidget(widgets::Change::Delete),
            "scheduledTasks.runNow" => Self::ChangeWidget(widgets::Change::RunTask),
            "orchestration.subscribeShell" => Self::Shell,
            "orchestration.getThreadTitles" => Self::ThreadTitles,
            "orchestration.getThreadLinkMetadata" => Self::ThreadLinks,
            "orchestration.searchThreads" => Self::SearchThreads,
            "orchestration.searchThread" | "orchestration.searchThreadStream" => Self::Find {
                thread: identity(payload, "threadId"),
                stream: tag.ends_with("Stream"),
            },
            "orchestration.getThreadFamily" => Self::ThreadFamily(identity(payload, "threadId")),
            "orchestration.subscribeThread" => Self::Thread(identity(payload, "threadId")),
            "orchestration.getThreadProjection" => Self::Projection(identity(payload, "threadId")),
            "orchestration.getTurnItem" => Self::TurnItem(identity(payload, "threadId")),
            "orchestration.getTurnDiff" => Self::Read(Read::Turn),
            "orchestration.getFullThreadDiff" => Self::Read(Read::Whole),
            "projects.searchEntries" => Self::Read(Read::Files(Files::Search)),
            "projects.searchContents" => Self::Read(Read::Files(Files::Contents)),
            "projects.listEntries" => Self::Read(Read::Files(Files::List)),
            "filesystem.getMetadata" => Self::Read(Read::Files(Files::Metadata)),
            "projects.readFile" => Self::Read(Read::Files(Files::Read)),
            "projects.writeFile" => Self::SaveFile,
            "vcs.listRefs" => checkout(vcs::Method::ListRefs),
            "vcs.refreshStatus" => checkout(vcs::Method::Status),
            "vcs.refreshBranch" => checkout(vcs::Method::Branch),
            "subscribeVcsStatus" => checkout(vcs::Method::SubscribeStatus),
            "subscribeVcsBranch" => checkout(vcs::Method::SubscribeBranch),
            "git.runStackedAction" => git(vcs::Write::Commit),
            "orbit.git.preview" => git(vcs::Write::Preview),
            "orbit.git.stage" => git(vcs::Write::Stage),
            "orbit.git.unstage" => git(vcs::Write::Unstage),
            "orbit.git.commitStaged" => git(vcs::Write::CommitStaged),
            "subscribeTerminalMetadata" => Self::TerminalMetadata,
            "terminal.open" => terminal(Terminal::Open),
            "terminal.attach" => terminal(Terminal::Attach),
            "terminal.observe" => terminal(Terminal::Observe),
            "terminal.write" => terminal(Terminal::Write),
            "terminal.resize" => terminal(Terminal::Resize),
            "terminal.clear" => terminal(Terminal::Clear),
            "terminal.close" => terminal(Terminal::Close),
            "orbit.issues.change" => Self::IssueChange,
            "orbit.issues.browse" => Self::Read(Read::Issues),
            "orbit.thread.copy" => Self::CopyThread,
            "orbit.thread.reviewCopy" => Self::ReviewCopy,
            "orbit.guest.proposals" => Self::Guest(crate::guest::Call::Watch),
            "orbit.guest.propose" => Self::Guest(crate::guest::Call::Propose),
            "orbit.guest.withdraw" => Self::Guest(crate::guest::Call::Withdraw),
            "orchestration.launchThread" => Self::Launch(identity(payload, "commandId")),
            "orchestration.dispatchCommand" => Self::Dispatch {
                command: identity(payload, "commandId"),
                kind: identity(payload, "type"),
            },
            _ => Self::Unknown,
        }
    }

    pub(super) fn failure(&self, id: &RequestId, project: &str, fault: Fault) -> Value {
        use Fault::*;
        let message = match fault {
            Invalid => "Check the command parameters.",
            Denied => "This Globe session does not allow that operation.",
            Missing => "The thread or project is unavailable.",
            Busy => "The engine or requested thread is busy.",
            Stale => "The selection has changed. Refresh the thread.",
            Unsupported => "This operation is not supported by the native host.",
            Unavailable => "The requested operation is unavailable.",
            Unknown => "Delivery is uncertain. Check the thread before retrying.",
        };
        let body = match self {
            Self::SearchThreads => {
                json!({"_tag":"OrchestrationSearchThreadsError", "message":message})
            }
            Self::Find { .. } => json!({"_tag":"OrchestrationV2SearchThreadError","cause":message}),
            Self::RefreshProviders(instance) => {
                json!({"_tag":"ProviderSetupError","instanceId":instance,"operation":"refresh","detail":message})
            }
            Self::Read(read) => read.failure(fault, message),
            Self::IssueChange if fault == Denied => {
                json!({"_tag":"EnvironmentAuthorizationError","requiredScope":"issues:write","message":message})
            }
            Self::IssueChange => {
                let detail = match fault {
                    Stale => "The review expired or the issue changed. Refresh and review again.",
                    Unknown => {
                        "The tracker may have applied this change. Check the issue before retrying."
                    }
                    Unavailable => {
                        "The issue tracker is unavailable. Check the host's tracker login and project."
                    }
                    _ => message,
                };
                json!({"_tag":"OrbitIssuesError","message":detail})
            }
            Self::Git(..) if fault == Denied => {
                json!({"_tag":"EnvironmentAuthorizationError","requiredScope":"source-control:write","message":message})
            }
            Self::Git(..) => {
                let detail = match fault {
                    Stale => "The checkout or selection changed. Review the current changes again.",
                    Busy => "Git is busy or the checkout has an unfinished operation.",
                    Unsupported => {
                        "Use a named branch, supported files and an explicit commit message. Publishing is unavailable here."
                    }
                    Unknown => {
                        "Git may have completed. Check the branch and index before retrying."
                    }
                    Unavailable => {
                        "Git could not apply the change. Check the local checkout and Git author settings."
                    }
                    _ => message,
                };
                let failure = match fault {
                    Stale => "stale",
                    Busy => "busy",
                    Unknown => "unknown",
                    Unsupported => "unsupported",
                    _ => "rejected",
                };
                json!({"_tag":"GitCommandError","operation":"source control","command":"git","cwd":"","detail":detail,"orbitFailure":failure})
            }
            Self::Vcs(..) if fault == Denied => {
                json!({"_tag":"EnvironmentAuthorizationError","requiredScope":"filesystem:read","message":message})
            }
            Self::Vcs(..) => {
                json!({"_tag":"GitCommandError","operation":"inspect","command":"git","cwd":"","detail":message})
            }
            Self::SaveFile if fault == Denied => {
                json!({"_tag":"EnvironmentAuthorizationError","requiredScope":"filesystem:write","message":message})
            }
            Self::SaveFile if matches!(fault, Stale | Missing) => {
                json!({"_tag":"ProjectWriteFileError","failure":"changed_on_disk","message":"Read the latest version before saving."})
            }
            Self::SaveFile => {
                json!({"_tag":"ProjectWriteFileError","failure":"operation_failed","message":message})
            }
            Self::TerminalMetadata => {
                json!({"_tag":"EnvironmentAuthorizationError","requiredScope":"terminal:read","message":message})
            }
            Self::Terminal(call) => call.failure(fault, message),
            Self::App(_, thread) => {
                let reason = match fault {
                    Denied => "tool-not-callable",
                    Stale | Missing => "session-stopped",
                    Invalid => "unsupported-content",
                    _ => "request-failed",
                };
                json!({"_tag":"McpAppRequestError","threadId":thread,"reason":reason,"cause":message})
            }
            Self::Workflow | Self::WorkflowCapabilities => {
                json!({"_tag":"OrbitWorkflowError","message":message})
            }
            Self::Guest(_) => crate::guest::failure(fault, message),
            Self::HomeWidgets if fault == Denied => {
                json!({"_tag":"EnvironmentAuthorizationError","requiredScope":"orchestration:read","message":message})
            }
            _ if fault == Denied => {
                json!({"_tag":"EnvironmentAuthorizationError","requiredScope":"orchestration:operate","message":message})
            }
            Self::ChangeWidget(widgets::Change::RunTask) => {
                json!({"_tag":"ScheduledTaskError","message":message})
            }
            Self::HomeWidgets | Self::ChangeWidget(_) => {
                json!({"_tag":"HomeWidgetError","message":message})
            }
            Self::Upload => json!({"_tag":"PersistChatAttachmentsError","message":message}),
            Self::CopyThread | Self::ReviewCopy => {
                json!({"_tag":"ThreadHandoffError","message":message})
            }
            Self::Launch(command) => {
                json!({"_tag":"OrchestrationV2ThreadLaunchError","commandId":command,"projectId":project,"message":message})
            }
            Self::Dispatch { command, kind } => {
                json!({"_tag":"OrchestrationV2DispatchCommandError","commandId":command,"commandType":kind,"message":message})
            }
            Self::Thread(thread) | Self::Projection(thread) | Self::TurnItem(thread) => {
                json!({"_tag":"OrchestrationV2GetThreadProjectionError","threadId":thread,"message":message})
            }
            _ => json!({"_tag":"OrchestrationV2GetShellSnapshotError","message":message}),
        };
        exit(
            id,
            json!({"_tag":"Failure","cause":[{"_tag":"Fail","error":body}]}),
        )
    }
}

fn exit(id: &RequestId, body: Value) -> Value {
    let mut frame = json!({"_tag":"Exit","requestId":id});
    frame["exit"] = body;
    frame
}

pub(super) fn success(id: &RequestId, value: Value) -> Value {
    let mut body = json!({"_tag":"Success"});
    body["value"] = value;
    exit(id, body)
}

pub(super) fn interrupted(id: &RequestId) -> Value {
    exit(id, json!({"_tag":"Failure","cause":[{"_tag":"Interrupt"}]}))
}

pub(super) fn chunk(id: &RequestId, values: Vec<Value>) -> Value {
    let mut frame = json!({"_tag":"Chunk","requestId":id});
    frame["values"] = Value::Array(values);
    frame
}

#[cfg(test)]
mod tests {
    use super::{Fault, Method};
    use crate::terminal::Action;
    use serde_json::{Value, json};

    fn action(tag: &str, mut payload: Value) -> Result<Action, Fault> {
        payload["threadId"] = json!("thread-1");
        payload["terminalId"] = json!("term-1");
        let Method::Terminal(call) = Method::of(tag, &payload) else {
            return Err(Fault::Unsupported);
        };
        call.request(payload).map(|request| request.action)
    }

    #[test]
    fn opening_and_resuming_are_distinct_and_cannot_customize_the_shell() {
        let tag = "terminal.attach";
        assert!(matches!(
            action(tag, json!({"cwd":"/work ", "worktreePath":"/work "})),
            Ok(Action::Attach { cwd: Some(path), worktree: Some(tree), resume: false,
                cols: 80, rows: 24, history: 524_288 }) if path == "/work " && path == tree
        ));
        assert!(matches!(
            action(
                tag,
                json!({"resume":true, "cols":1000, "rows":500, "maxHistoryBytes":999999})
            ),
            Ok(Action::Attach {
                resume: true,
                cwd: None,
                worktree: None,
                cols: 1000,
                rows: 500,
                history: 524_288
            })
        ));
        assert!(matches!(
            action(tag, json!({"resume":true, "maxHistoryBytes":0})),
            Ok(Action::Attach { history: 0, .. })
        ));
        for payload in [
            json!({}),
            json!({"resume":true, "cwd":null}),
            json!({"resume":true, "worktreePath":null}),
            json!({"cwd":"relative"}),
            json!({"cwd":"/work", "env":{}}),
            json!({"cwd":"/work", "providerInstanceId":"codex"}),
            json!({"cwd":"/work", "restartIfNotRunning":true}),
            json!({"cwd":"/work", "stopOnSettle":false}),
            json!({"cwd":"/work", "command":"echo"}),
            json!({"cwd":"/work", "cols":0}),
            json!({"resume":true, "maxHistoryBytes":-1}),
        ] {
            assert!(matches!(action(tag, payload), Err(Fault::Invalid)));
        }
        assert!(matches!(
            action("terminal.restart", json!({"cwd":"/work"})),
            Err(Fault::Unsupported)
        ));
        assert!(matches!(
            action("terminal.open", json!({"cwd":"/work","resume":true})),
            Err(Fault::Invalid)
        ));
        assert!(matches!(
            action("terminal.open", json!({"cwd":"/work","env":{"HOME":"x"}})),
            Err(Fault::Invalid)
        ));
        for payload in [
            json!({"cwd":"/work"}),
            json!({"rows":24}),
            json!({"resume":true}),
            json!({"afterSequence":-1}),
            json!({"afterSequence":true}),
            json!({"sessionGeneration":" "}),
            json!({"sessionGeneration":"a".repeat(129)}),
            json!({"supportsSnapshotSequenceState":"yes"}),
        ] {
            assert!(matches!(
                action("terminal.observe", payload),
                Err(Fault::Invalid)
            ));
        }
    }

    #[test]
    fn writes_require_a_process_and_fit_the_utf16_wire_limit() {
        let tag = "terminal.write";
        let text = "🦀".repeat(32_768);
        assert!(matches!(
            action(tag, json!({"expectedPid":31, "data":text})),
            Ok(Action::Write { expected_pid: 31, data }) if data == text
        ));
        for payload in [
            json!({"expectedPid":31, "data":format!("{text}a")}),
            json!({"expectedPid":31, "data":""}),
            json!({"data":"x"}),
            json!({"expectedPid":0, "data":"x"}),
            json!({"expectedPid":31, "data":"x", "binary":true}),
            json!({"expectedPid":31, "data":"x", "plainWrite":"start"}),
            json!({"expectedPid":31, "data":"x", "bracketedPaste":"end"}),
        ] {
            assert!(matches!(action(tag, payload), Err(Fault::Invalid)));
        }
        assert!(matches!(
            action("terminal.resize", json!({"cols":1,"rows":1})),
            Ok(Action::Resize { cols: 1, rows: 1 })
        ));
        for payload in [
            json!({"cols":1001, "rows":1}),
            json!({"cols":1, "rows":501}),
            json!({"cols":1}),
        ] {
            assert!(matches!(
                action("terminal.resize", payload),
                Err(Fault::Invalid)
            ));
        }
    }

    #[test]
    fn close_names_one_session_and_errors_never_echo_paths() {
        assert!(matches!(
            action("terminal.close", json!({})),
            Ok(Action::Close)
        ));
        for payload in [
            json!({"threadId":"t"}),
            json!({"threadId":"t", "terminalId":"../private"}),
            json!({"threadId":"t", "terminalId":"a".repeat(129)}),
            json!({"threadId":"t\n", "terminalId":"term-1"}),
            json!({"threadId":"t", "terminalId":"term-1", "deleteHistory":false}),
        ] {
            let Method::Terminal(call) = Method::of("terminal.close", &payload) else {
                panic!("missing close method");
            };
            assert!(matches!(call.request(payload), Err(Fault::Invalid)));
        }
        let input = json!({"threadId":"t","terminalId":"term-1","cwd":"/private"});
        let failure = |tag, fault| {
            let frame =
                Method::of(tag, &input).failure(&super::RequestId::Number(9), "project", fault);
            frame["exit"]["cause"][0]["error"].clone()
        };
        let denied = failure("terminal.attach", Fault::Denied);
        assert_eq!(denied["_tag"], "EnvironmentAuthorizationError");
        assert_eq!(denied["requiredScope"], "terminal:operate");
        assert_eq!(
            failure("terminal.attach", Fault::Missing),
            json!({"_tag":"TerminalSessionLookupError","threadId":"t","terminalId":"term-1"})
        );
        assert_eq!(
            failure("terminal.write", Fault::Stale),
            json!({"_tag":"TerminalProcessChangedError"})
        );
    }
}

#[test]
fn only_a_single_upload_may_use_the_larger_websocket_budget() {
    let frame = json!({"_tag":"Request","tag":UPLOAD,"payload":{"attachments":[]},"id":"abc"});
    for value in [frame.clone(), json!([frame])] {
        let bytes = serde_json::to_vec(&value).unwrap();
        let (id, payload) = large_upload(&bytes).unwrap();
        assert_eq!(json!(id), "abc");
        assert_eq!(
            serde_json::from_slice::<Value>(payload).unwrap(),
            frame["payload"]
        );
    }
    let numeric = json!({"_tag":"Request","tag":UPLOAD,"payload":{},"id":0});
    assert_eq!(
        large_upload(&serde_json::to_vec(&numeric).unwrap())
            .unwrap()
            .0,
        RequestId::Number(0)
    );
    let mut other = frame.clone();
    other["tag"] = json!("terminal.write");
    for value in [other, json!([frame, frame]), json!({"_tag":"Ping"})] {
        assert!(large_upload(&serde_json::to_vec(&value).unwrap()).is_err());
    }
}
