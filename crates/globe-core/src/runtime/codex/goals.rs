use super::{Server, SessionId, Waiting};
use crate::goals::{Command, Goal, Status, valid_objective};
use serde_json::{Value, json};
use std::io::{self, Error};

pub(super) enum Prepared {
    Control(Option<String>),
    Start(Option<String>),
}

pub(super) fn read(value: &Value) -> io::Result<Goal> {
    let mut goal: Goal = serde_json::from_value(value.clone())
        .map_err(|_| Error::other("Codex returned an invalid goal."))?;
    goal.objective = goal.objective.trim().to_owned();
    if !valid_objective(&goal.objective) {
        return Err(Error::other("Codex returned an invalid goal objective."));
    }
    Ok(goal)
}

impl Server<'_> {
    async fn goal_request(
        &mut self,
        serial: &mut u64,
        method: &str,
        params: Value,
        waiting: Waiting,
    ) -> io::Result<Value> {
        let id = *serial;
        *serial += 1;
        self.write(json!({"id":id,"method":method,"params":params}))
            .await?;
        let mut reply = self.wait_for(id, waiting).await?;
        if let Some(error) = reply.get("error") {
            return Err(Error::other(
                if error["code"] == -32601 || error["message"] == "goals feature is disabled" {
                    "Goals are unavailable in this Codex installation. Check the CLI version and goal settings."
                } else {
                    "Codex could not apply this goal command. Check the goal with /goal."
                },
            ));
        }
        Ok(reply["result"].take())
    }

    pub(super) async fn set_status(
        &mut self,
        serial: &mut u64,
        id: &SessionId,
        status: Status,
    ) -> io::Result<Goal> {
        let result = self
            .goal_request(
                serial,
                "thread/goal/set",
                json!({"threadId":id, "status":status}),
                Waiting::Turn,
            )
            .await?;
        let goal = read(&result["goal"])?;
        if status == Status::Paused && goal.active() {
            return Err(Error::other(
                "Codex did not pause the goal. Check it with /goal.",
            ));
        }
        Ok(goal)
    }

    pub(super) async fn prepare_goal(
        &mut self,
        serial: &mut u64,
        id: &SessionId,
        command: Command<'_>,
        current: &mut Option<Goal>,
    ) -> io::Result<Prepared> {
        let result = self
            .goal_request(
                serial,
                "thread/goal/get",
                json!({"threadId":id}),
                Waiting::Control,
            )
            .await?;
        *current = match result.get("goal") {
            Some(Value::Null) => None,
            Some(value) => Some(read(value)?),
            None => return Err(Error::other("Codex did not report its goal.")),
        };
        let missing = || Prepared::Control(Some("No goal is set.".into()));
        if command == Command::Show {
            return Ok(current.as_ref().map_or_else(missing, |goal| {
                Prepared::Control(Some(format!(
                    "Goal {}: {}",
                    goal.status.label(),
                    goal.objective
                )))
            }));
        }
        if command == Command::Clear || (current.is_some() && matches!(command, Command::Set(_))) {
            let result = self
                .goal_request(
                    serial,
                    "thread/goal/clear",
                    json!({"threadId":id}),
                    Waiting::Control,
                )
                .await?;
            let cleared = result["cleared"]
                .as_bool()
                .ok_or_else(|| Error::other("Codex did not confirm clearing the goal."))?;
            *current = None;
            if command == Command::Clear {
                return Ok(if cleared {
                    Prepared::Control(None)
                } else {
                    missing()
                });
            }
        }
        if let Command::Set(objective) = command {
            // A goal activated before turn/start would inherit the previous run's permissions.
            let result = self
                .goal_request(
                    serial,
                    "thread/goal/set",
                    json!({
                        "threadId":id, "objective":objective, "status":"paused"
                    }),
                    Waiting::Control,
                )
                .await?;
            let goal = read(&result["goal"])?;
            if goal.status != Status::Paused || goal.objective != objective {
                return Err(Error::other(
                    "Codex did not confirm the requested paused goal.",
                ));
            }
            *current = Some(goal);
            return Ok(Prepared::Start(Some(format!(
                "This thread's goal is already set. Do not call create_goal. Start working on it now: {objective}"
            ))));
        }
        if current.is_none() {
            return Ok(missing());
        }
        if command == Command::Pause {
            *current = Some(self.set_status(serial, id, Status::Paused).await?);
            return Ok(Prepared::Control(None));
        }
        Ok(Prepared::Start(None))
    }
}
