use super::{Sender, SessionInfo, Update, Value, io, json, tell, usage};
use crate::runtime::suggestions::{self, Access};
use crate::usage::Spent;

const INSTRUCTION: &str = "Predict the human user's next message in their own words, under 20 words. Never mimic automatic notifications. If there's no clear follow-up, reply with nothing. Output only the message. Do not use tools.";

/// Codex can reply even after the user has sent again. Account for usage in either case.
pub(super) struct Sample {
    id: u64,
    turn: String,
    access: Option<Access>,
}

impl Sample {
    pub(super) fn new(id: u64, turn: &str, access: Access) -> Self {
        Self {
            id,
            turn: turn.into(),
            access: Some(access),
        }
    }

    pub(super) fn request(&self, thread: &SessionInfo) -> Value {
        json!({"id":self.id,"method":"thread/sample","params":{
            "threadId":thread.id,"expectedTurnId":self.turn,"turnTrigger":"automation",
            "effort":"low","prompt":INSTRUCTION
        }})
    }

    pub(super) fn supersede(&mut self) {
        self.access = None;
    }

    pub(super) fn matches(&self, message: &Value) -> bool {
        message["id"] == self.id
    }

    pub(super) async fn receive(
        self,
        result: &Value,
        thread: &SessionInfo,
        output: &Sender<Update>,
    ) -> io::Result<()> {
        if let Some(tokens) = usage::tokens(result).or_else(|| usage::tokens(&result["usage"])) {
            tell(
                output,
                Update::Spent(Spent {
                    model: thread.model.clone(),
                    tokens,
                }),
            )
            .await?;
        }
        if self.access.is_some_and(|access| access.generate())
            && result.get("sourceTurnId").is_none_or(|id| id == &self.turn)
            && let Some(text) = result["text"]
                .as_str()
                .and_then(|s| suggestions::offer(s, "", false))
        {
            tell(output, Update::Suggestion(Some(text.into()))).await?;
        }
        Ok(())
    }
}
