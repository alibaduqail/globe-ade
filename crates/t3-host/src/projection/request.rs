//! Copy only what the remote user is allowed to see about the current request.
use super::{Rows, Run};
use crate::{ids, operations};
use globe_core::session::{
    Ask, AttachedAnswer, Question, Request, RequestId, attachments::AnswerAttachment,
};
use globe_engine::thread::questions::describe;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) struct Pending {
    id: RequestId,
    opened_at: u64,
    form: Form,
}

enum Form {
    Permission {
        tool: String,
        description: Option<String>,
        allow_once: bool,
        feedback: bool,
    },
    Questions(Vec<Question>),
}

impl Rows {
    pub(super) fn answer(&mut self, run: &Run, index: usize, answer: &AttachedAnswer) {
        if !AnswerAttachment::valid_set(&answer.files)
            || answer
                .files
                .iter()
                .any(|file| file.question >= answer.answers.len())
        {
            return;
        }
        let id = ids::question(&run.id, &answer.request, answer.opened_at);
        let mut groups = BTreeMap::<usize, Vec<Value>>::new();
        for file in &answer.files {
            groups.entry(file.question).or_default().push(json!({
                "type":file.media.kind(), "mimeType":file.media.mime(), "name":file.name,
                "sizeBytes":file.size_bytes,"id":file.id,
            }));
        }
        if self.wants("messages") {
            // A connected transcript renders message rows. Keep these out of
            // the original prompt, whose attachments can be sent again.
            for (question, files) in &groups {
                self.messages.push(json!({
                    "id":format!("{id}:answer:{question}"),"threadId":run.thread,
                    "runId":run.prompted.then_some(&run.id), "nodeId":null,
                    "role":"user","text":format!("Files for question {}", question + 1),
                    "attachments":files, "streaming":false,"createdBy":"user","creationSource":"server",
                    "createdAt":run.updated,"updatedAt":run.updated
                }));
            }
        }
        if self.wants("turnItems") || self.wants("visibleTurnItems") {
            let answers = answer
                .answers
                .iter()
                .enumerate()
                .collect::<BTreeMap<_, _>>();
            let mut item = run.item(&format!("{}:answer:{index}", run.id), "completed");
            item["type"] = json!("user_input_request");
            item["requestId"] = json!(id);
            item["questions"] = json!([]);
            item["questionAnswer"] = json!({
                "requestId":id, "answers":answers,"attachmentsByQuestionId":groups,
            });
            self.item(item);
        }
    }
}

impl Pending {
    pub(super) fn read(request: &Request, decline_carries_reply: bool) -> Self {
        let form = match &request.ask {
            Ask::Permission {
                tool, description, ..
            } => Form::Permission {
                tool: tool.clone(),
                description: description.clone(),
                allow_once: operations::can_accept(&request.ask),
                feedback: decline_carries_reply,
            },
            Ask::Question { questions, .. } => Form::Questions(questions.clone()),
        };
        Self {
            id: request.id.clone(),
            opened_at: request.opened_at,
            form,
        }
    }

    pub(super) fn project(&self, run: &Run, rows: &mut Rows) {
        let id = match &self.form {
            Form::Permission { .. } => ids::permission(&run.id, &self.id, self.opened_at),
            Form::Questions(_) => ids::question(&run.id, &self.id, self.opened_at),
        };
        let node = format!("{id}:node");
        let mut item = run.item(&format!("{id}:item"), "waiting");
        item["requestId"] = json!(id);
        item["nodeId"] = json!(node);
        let kind = match &self.form {
            Form::Permission {
                tool,
                description,
                allow_once,
                ..
            } => {
                let kind = match tool.as_str() {
                    "Shell" | "Bash" => "command",
                    "Edit files" | "Edit" | "Write" | "MultiEdit" => "file-change",
                    "Read" => "file-read",
                    _ => "permission",
                };
                let mut options = Vec::new();
                if *allow_once {
                    options.push(json!({"decision":"accept","label":"Allow once"}));
                }
                options.push(json!({"decision":"decline","label":"Decline"}));
                item["type"] = json!("approval_request");
                item["requestKind"] = json!(kind);
                let description = description.as_deref().unwrap_or("").trim();
                item["prompt"] = json!(format!("{tool}\n{description}").trim_end());
                item["reason"] = json!(if *allow_once {
                    "Arguments are hidden. Review them in Globe before allowing."
                } else {
                    "Arguments are hidden. Review and approve this request in Globe."
                });
                item["options"] = Value::Array(options);
                kind
            }
            Form::Questions(questions) => {
                item["type"] = json!("user_input_request");
                item["questions"] =
                    Value::Array(questions.iter().enumerate().map(describe).collect());
                "user_input"
            }
        };
        rows.requests.push(json!({
            "id":id, "nodeId":node, "providerTurnId":null, "nativeRequestRef":null,
            "kind":kind, "status":"pending", "createdAt":run.updated, "resolvedAt":null,
            "responseCapability":{"type":"live", "providerSessionId":format!("{}:live",run.id),
                                  "supportsFeedback":matches!(self.form, Form::Permission { feedback: true, .. })}
        }));
        rows.nodes.push(json!({
            "id":node, "threadId":run.thread, "runId":run.prompted.then_some(&run.id),
            "parentNodeId":null, "rootNodeId":node, "kind":item["type"], "status":"waiting",
            "countsForRun":true, "providerThreadId":null, "providerTurnId":null,
            "nativeItemRef":null, "runtimeRequestId":id, "checkpointScopeId":null,
            "startedAt":run.updated, "completedAt":null
        }));
        rows.item(item);
    }
}
