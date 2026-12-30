//! Public activity and checkpoint metadata. Only a diff query opens a store.
use super::{Exchange, Rows, Run, checkpoint_repository_path, worktree_path};
use globe_core::{
    git::Target,
    session::{ItemContent, Session, ToolCall, ToolCallId},
};
use globe_engine::history::checkpoint::{self, scope_key};
use serde_json::{Value, json};
use std::collections::HashMap;

pub(super) const MAX_TOOLS: usize = 256;

pub(super) fn live_calls(session: &Session) -> HashMap<ToolCallId, &'static str> {
    let background = session
        .background()
        .iter()
        .rev()
        .take(MAX_TOOLS)
        .filter_map(|task| task.call.clone().map(|id| (id, "running")));
    let asking = session
        .asking()
        .take(MAX_TOOLS)
        .map(|id| (id.clone(), "waiting"));
    background.chain(asking).collect()
}

pub(super) struct Work<'a> {
    first_tool: (usize, usize),
    live: HashMap<ToolCallId, &'static str>,
    target: Option<&'a Target>,
    scope: String,
    refs: String,
}

impl<'a> Work<'a> {
    pub(super) fn new(
        thread: &str,
        exchanges: &[Exchange],
        target: Option<&'a Target>,
        live: HashMap<ToolCallId, &'static str>,
    ) -> Self {
        // Keep recent activity in transcript order, even for one very long turn.
        let first_tool = exchanges
            .iter()
            .enumerate()
            .rev()
            .flat_map(|(index, exchange)| {
                exchange
                    .turn
                    .items
                    .iter()
                    .enumerate()
                    .rev()
                    .filter_map(move |(part, item)| {
                        matches!(item.content, ItemContent::ToolCall(_)).then_some((index, part))
                    })
            })
            .take(MAX_TOOLS)
            .last()
            .unwrap_or_default();
        let scope = checkpoint::scope(thread);
        let refs = format!(
            "refs/t3/orchestration-v2/checkpoints/{}/ordinal",
            scope_key(&scope)
        );
        Self {
            first_tool,
            live,
            target,
            scope,
            refs,
        }
    }

    pub(super) fn visible(&self, turn: usize, part: usize) -> bool {
        (turn, part) >= self.first_tool
    }

    pub(super) fn tool(
        &self,
        rows: &mut Rows,
        run: &Run,
        part: usize,
        tool: &ToolCall,
        stopped: bool,
    ) {
        if !self.visible(run.index, part) {
            return;
        }
        let status = match (&tool.result, self.live.get(&tool.call).copied()) {
            _ if tool.refused() => "cancelled",
            (Some(result), _) if result.is_error => "failed",
            (_, Some(status)) => status,
            (Some(_), None) => "completed",
            (None, None) if stopped => "interrupted",
            (None, None) => "running",
        };
        // Custom providers and MCP servers can put private identifiers in a name.
        let name = match tool.name.as_str() {
            "Shell" | "Bash" => "Shell",
            "Read" => "Read",
            "Write" => "Write",
            "Edit files" | "Edit" | "MultiEdit" => "Edit files",
            "Glob" | "Grep" => "Search files",
            "Web search" | "WebSearch" => "Web search",
            "WebFetch" => "Fetch page",
            "Agent" | "Task" => "Agent",
            _ => "Tool",
        };
        let mut item = run.item(&format!("{}:tool:{part}", run.id), status);
        item["type"] = json!("dynamic_tool");
        item["toolName"] = json!(name);
        item["input"] = Value::Null;
        rows.item(item);
    }

    pub(super) fn checkpoint(
        &self,
        rows: &mut Rows,
        run: &Run,
        status: &str,
        row: &mut Value,
        repositories: &[String],
    ) {
        let Some(target) = self.target else { return };
        let node = format!("{}:root", run.id);
        if rows.scopes.is_empty() {
            rows.scopes.push(json!({
                "id":self.scope, "threadId":run.thread, "runId":run.id, "nodeId":node,
                "parentScopeId":null, "providerThreadId":null, "kind":"root_run",
                "ordinalWithinParent":0, "advancesAppRunCount":true,
                "cwd":worktree_path(target).to_string_lossy(), "createdAt":run.started
            }));
        }
        rows.nodes.push(json!({
            "id":node, "threadId":run.thread, "runId":run.id,
            "parentNodeId":null, "rootNodeId":node, "kind":"root_turn",
            "status":status, "countsForRun":true, "providerThreadId":null,
            "providerTurnId":null, "nativeItemRef":null, "runtimeRequestId":null,
            "checkpointScopeId":self.scope, "startedAt":run.started, "completedAt":run.updated
        }));
        row["rootNodeId"] = json!(node);

        let root = checkpoints(rows, run, &node, &self.scope, &self.refs);
        row["checkpointId"] = json!(root);
        for (index, name) in repositories.iter().enumerate() {
            let scope = format!("{}:{}", self.scope, scope_key(name));
            if !rows.scopes.iter().any(|known| known["id"] == scope) {
                rows.scopes.push(json!({
                    "id":scope, "threadId":run.thread, "runId":run.id, "nodeId":node,
                    "parentScopeId":self.scope, "providerThreadId":null, "kind":"manual",
                    "ordinalWithinParent":index + 1, "advancesAppRunCount":false,
                    "cwd":worktree_path(target).join(name), "label":name,
                    "repositoryPath":checkpoint_repository_path(target, name),
                    "createdAt":run.started
                }));
            }
            let refs = format!(
                "refs/t3/orchestration-v2/checkpoints/{}/ordinal",
                scope_key(&scope)
            );
            checkpoints(rows, run, &node, &scope, &refs);
        }
    }
}

fn checkpoints(rows: &mut Rows, run: &Run, node: &str, scope: &str, refs: &str) -> String {
    // T3's zero checkpoint has no run. Don't invent one when a later
    // turn is the first pair Globe kept for this thread.
    let ordinal = run.index + 1;
    let start = if run.index == 0 { 0 } else { ordinal };
    for number in start..=ordinal {
        let baseline = number == 0;
        let id = checkpoint::id(scope, number, run.revision);
        let parent = rows
            .last_checkpoint
            .insert(scope.to_owned(), (number, id.clone()))
            .filter(|(last, _)| Some(*last) == number.checked_sub(1))
            .map(|(_, key)| key);
        let checkpoint = json!({
            "id":id, "threadId":run.thread, "scopeId":scope, "nodeId":node,
            "runId":(!baseline).then_some(&run.id), "parentCheckpointId":parent,
            "ordinalWithinScope":number, "appRunOrdinal":(!baseline).then_some(number),
            "ref":format!("{refs}/{number}"), "status":"ready", "files":[],
            "capturedAt":if baseline { &run.started } else { &run.updated }
        });
        rows.checkpoints.push(checkpoint);
    }
    checkpoint::id(scope, ordinal, run.revision)
}
