//! An operating client sees the current app run and the actions its provider
//! can take. The provider's own session and turn tokens stay on the host.
use super::{Shared, Space, State, Thread, Value, json, operations};

pub(super) struct Active {
    pub thread: String,
    session: String,
    run: String,
    ordinal: usize,
    live: bool,
    restart: bool,
    queue: bool,
}

impl Active {
    pub fn read(thread: &Thread, shared: &Shared) -> Option<Self> {
        if !shared.access.operate
            || thread.state() != State::Running
            || thread.active_choice() != thread.choice()
            || !thread.can_queue()
            || (!thread.queue().is_empty() && thread.queue().paused())
        {
            return None;
        }
        let agent = thread.agent()?;
        let turn = operations::running(thread)?;
        let live = shared.engine.live_steering(thread);
        let restart = thread.supervised() || shared.engine.can_restart_shared_acp(thread);
        let queue = restart || shared.engine.can_queue_shared_acp(thread);
        if !live && !queue {
            return None;
        }
        let run = thread.record().run_id(turn);
        Some(Self {
            thread: format!("{run}:provider"),
            session: format!("{run}:session:{agent}"),
            run,
            ordinal: turn + 1,
            live,
            restart,
            queue,
        })
    }

    pub fn project(&self, projection: &mut Value, sessions: bool, threads: bool, space: &Space) {
        if let Some(row) = projection["runs"]
            .as_array_mut()
            .and_then(|runs| runs.iter_mut().find(|row| row["id"] == self.run))
        {
            row["providerThreadId"] = json!(self.thread);
        }
        let app = &projection["thread"];
        let instance = &app["providerInstanceId"];
        let driver = match instance.as_str() {
            Some("codex") => "codex",
            Some("claudeAgent") => "claudeAgent",
            _ => "acpRegistry",
        };
        let mut row = json!({
            "driver":driver,"providerInstanceId":instance,
            "createdAt":app["createdAt"],"updatedAt":app["updatedAt"],
        });
        if sessions {
            let mut session = row.clone();
            session["id"] = json!(self.session);
            session["status"] = json!("running");
            session["cwd"] = app["worktreePath"]
                .as_str()
                .map_or_else(|| json!(space.root.to_string_lossy()), |path| json!(path));
            session["model"] = app["modelSelection"]["model"].clone();
            session["lastError"] = Value::Null;
            session["capabilities"] = capabilities(self.live, self.restart, self.queue);
            projection["providerSessions"] = Value::Array(vec![session]);
        }
        if threads {
            row["id"] = json!(self.thread);
            row["appThreadId"] = projection["thread"]["id"].clone();
            row["providerSessionId"] = json!(self.session);
            row["status"] = json!("active");
            row["firstRunOrdinal"] = json!(self.ordinal);
            row["lastRunOrdinal"] = json!(self.ordinal);
            row["handoffIds"] = json!([]);
            for name in [
                "ownerNodeId",
                "nativeThreadRef",
                "nativeConversationHeadRef",
                "forkedFrom",
            ] {
                row[name] = Value::Null;
            }
            projection["providerThreads"] = Value::Array(vec![row]);
        }
    }
}

fn capabilities(live: bool, restart: bool, queue: bool) -> Value {
    json!({
        "turns":{
            "exposesNativeTurnId":false,"emitsTurnStarted":true,"emitsTurnCompleted":true,
            "supportsInterrupt":true,"supportsActiveSteering":live,
            "activeSteeringAcceptsAttachments":live && restart,
            "supportsSteeringByInterruptRestart":restart,"supportsQueuedMessages":queue,
            "terminalStatusQuality":"strong"
        },
        "sessions":{
            "supportsMultipleProviderThreadsPerSession":false,"supportsModelSwitchInSession":false,
            "supportsProviderSwitchingViaHandoff":false,"supportsRuntimeModeSwitchInSession":false,
            "pendingRequestsSurviveRestart":false
        },
        "threads":{
            "canCreateEmptyThread":false,"canReadThreadSnapshot":false,"canRollbackThread":false,
            "canForkThread":false,"canForkFromTurn":false,"canForkFromSubagentThread":false,
            "exposesNativeThreadId":false
        },
        "streaming":{
            "streamsAssistantText":true,"streamsReasoning":false,"streamsToolOutput":false,
            "streamsPlanText":false,"emitsMessageCompleted":true
        },
        "tools":{
            "exposesToolItemIds":false,"emitsToolStarted":false,"emitsToolCompleted":false,
            "emitsToolOutput":false,"supportsMcpTools":false,"supportsDynamicToolCallbacks":false
        },
        "approvals":{
            "supportsCommandApproval":true,"supportsFileReadApproval":false,
            "supportsFileChangeApproval":false,"supportsApplyPatchApproval":false,
            "approvalsHaveNativeRequestIds":false,"approvalCallbacksAreLiveOnly":true,
            "approvalsCanOriginateFromSubagents":false
        },
        "planning":{
            "emitsPlanUpdated":false,"emitsTodoList":false,"emitsProposedPlan":false,
            "supportsStructuredQuestions":true,"planDeltasHaveItemIds":false
        },
        "subagents":{
            "supportsSubagents":false,"exposesSubagentThreadIds":false,"emitsSubagentLifecycle":false,
            "canWaitForSubagents":false,"canCloseSubagents":false,"canForkSubagentThread":false
        },
        "context":{
            "acceptsSystemContext":false,"acceptsDeveloperContext":false,"acceptsSyntheticUserContext":false,
            "canGenerateSummaries":false,"canConsumeHandoffSummaries":false,"supportsDeltaHandoff":false,
            "supportsFullThreadHandoff":false,"maxRecommendedHandoffChars":null
        },
        "checkpointing":{
            "appCanCheckpointFilesystem":false,"supportsNestedCheckpointScopes":false,
            "providerCanRollbackConversation":false,"providerRollbackReturnsSnapshot":false,
            "providerCanReadConversationSnapshot":false
        },
        "identity":{"nativeThreadIds":"none","nativeTurnIds":"none","nativeItemIds":"none","nativeRequestIds":"none"},
        "runtimePolicy":{"enforcement":"client-boundary"}
    })
}
