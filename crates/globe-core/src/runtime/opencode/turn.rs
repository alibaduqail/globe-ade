use super::{
    BlockContent, BlockId, Command, Error, Event, Goal, Instant, Mutex, Order, Outcome, Receiver,
    Session, Value, bounded, emit, goal, identifier, invalid, io, json,
};
use crate::{
    runtime::{Update, tell},
    session::{Ask, BlockKind, Decision, RequestId, ToolCallId},
    usage::{Spent, Tokens},
};
use async_io::Timer;
use futures_lite::{
    StreamExt,
    future::{FutureExt, pending, yield_now},
};
use std::{collections::HashMap, time::Duration};

struct Pending {
    ticket: RequestId,
    native: String,
    kind: Kind,
}

enum Kind {
    Permission { call: ToolCallId, input: Value },
    Form(crate::runtime::acp_form::Form),
}

#[derive(Default)]
struct Turn {
    pending: Vec<Pending>,
    streamed: HashMap<(String, u64), BlockId>,
}

enum Next {
    Order(Box<Order>),
    Event(Value),
    Reply,
    Timeout,
}

impl Session<'_> {
    pub(super) async fn execute(
        &mut self,
        route: &str,
        body: Value,
        input: &Receiver<Box<Order>>,
        stop: &Mutex<Option<Instant>>,
    ) -> io::Result<Outcome> {
        let mut events = std::pin::pin!(self.client.events().await?);
        let read = |frame: Option<io::Result<Value>>| {
            frame.ok_or_else(|| Error::other("OpenCode disconnected."))?
        };
        let connected = bounded(async { read(events.next().await) }).await?;
        if connected["type"] != "server.connected" {
            return Err(invalid());
        }
        if stop.lock().expect("stop deadline").is_some() {
            *stop.lock().expect("stop deadline") = None;
            return Ok(Outcome::Interrupted);
        }
        let path = self.path(route);
        let client = self.client.clone();
        let mut response = std::pin::pin!(client.dispatch("POST", &path, Some(body), false));
        let mut answered = false;
        let mut turn = Turn::default();
        let mut until = Some(Instant::now() + Duration::from_secs(15));
        let mut started = false;
        let mut holding = false;
        loop {
            yield_now().await;
            let order = async {
                input
                    .recv()
                    .await
                    .map(Next::Order)
                    .map_err(|_| Error::other("OpenCode was closed."))
            };
            let event = async { read(events.next().await).map(Next::Event) };
            let reply = async {
                if answered {
                    pending().await
                } else {
                    response.as_mut().await.map(|_| Next::Reply)
                }
            };
            let timeout = async {
                match until {
                    Some(t) => {
                        Timer::at(t).await;
                        Ok(Next::Timeout)
                    }
                    None => pending().await,
                }
            };
            // A command may wait on the very permission this stream reports.
            match order.or(timeout).or(reply).or(event).await? {
                Next::Order(order) => match order.command {
                    Command::Steer { .. } => {
                        order
                            .reject_steer(
                                self.output,
                                "OpenCode requires a new turn for this message.",
                            )
                            .await?
                    }
                    Command::Prompt(_) => return Err(Error::other("Wait for OpenCode to finish.")),
                    Command::Interrupt => {
                        order.sent(self.output).await?;
                        self.interrupt(route == "command").await?;
                        *stop.lock().expect("stop deadline") = None;
                        return Ok(Outcome::Interrupted);
                    }
                    Command::Answer { request, decision } => {
                        if stop.lock().expect("stop deadline").is_none() {
                            turn.answer(self, request, decision).await?;
                        }
                    }
                },
                Next::Reply => {
                    answered = true;
                    if !started && route == "command" {
                        until = Some(Instant::now() + Duration::from_secs(3));
                    }
                }
                Next::Timeout if holding => {
                    self.refresh().await?;
                    if self.goal.as_ref().is_some_and(Goal::active) {
                        self.control("pause").await?;
                    }
                    return Ok(Outcome::Completed);
                }
                Next::Timeout => {
                    if answered && !started && route == "command" {
                        self.refresh().await?;
                        if !self.goal.as_ref().is_some_and(Goal::active) {
                            return Ok(Outcome::Completed);
                        }
                    }
                    self.interrupt(route == "command").await?;
                    return Err(Error::other(
                        "OpenCode did not report the start of the turn.",
                    ));
                }
                Next::Event(event) => {
                    let data = &event["data"];
                    let kind = event["type"].as_str().unwrap_or_default();
                    if kind == "form.created" && data["form"]["sessionID"] == self.id.as_str() {
                        turn.form(self, &data["form"]).await?;
                        continue;
                    }
                    if data["sessionID"] != self.id.as_str() {
                        continue;
                    }
                    match kind {
                        "session.execution.started" => {
                            started = true;
                            holding = false;
                            until = None;
                        }
                        "session.execution.failed" => {
                            return Ok(Outcome::Failed {
                                errors: vec!["OpenCode reported an execution failure.".into()],
                            });
                        }
                        "session.execution.interrupted" => {
                            if self.goal.as_ref().is_some_and(Goal::active) {
                                self.control("pause").await?;
                            }
                            *stop.lock().expect("stop deadline") = None;
                            return Ok(Outcome::Interrupted);
                        }
                        "session.execution.succeeded" if started => {
                            if !self.goal.as_ref().is_some_and(Goal::active) {
                                return Ok(Outcome::Completed);
                            }
                            holding = true;
                            until = Some(Instant::now() + Duration::from_secs(8));
                        }
                        "rpc.opencode.goal.changed" => {
                            self.changed(goal(data.get("goal").ok_or_else(invalid)?)?)
                                .await?;
                            if holding && !self.goal.as_ref().is_some_and(Goal::active) {
                                return Ok(Outcome::Completed);
                            }
                        }
                        "permission.asked" => turn.open(self, data).await?,
                        "permission.replied" | "form.replied" | "form.cancelled" => {
                            let key = if kind == "permission.replied" {
                                "requestID"
                            } else {
                                "id"
                            };
                            if let Some(index) =
                                turn.pending.iter().position(|p| data[key] == p.native)
                            {
                                let pending = turn.pending.remove(index);
                                emit(
                                    self.output,
                                    Event::RequestWithdrawn {
                                        request: pending.ticket,
                                    },
                                )
                                .await?;
                            }
                        }
                        "session.text.delta"
                        | "session.text.ended"
                        | "session.reasoning.delta"
                        | "session.reasoning.ended" => turn.text(self, kind, data).await?,
                        "session.step.ended" => self.usage(&data["tokens"]).await?,
                        _ => {}
                    }
                }
            }
        }
    }

    async fn interrupt(&mut self, command: bool) -> io::Result<()> {
        self.client
            .call("POST", &self.path("interrupt?resume=false"), None)
            .await?;
        if command || self.goal.as_ref().is_some_and(Goal::active) {
            self.refresh().await?;
            if self.goal.as_ref().is_some_and(Goal::active) {
                self.control("pause").await?;
            }
        }
        Ok(())
    }

    async fn usage(&self, count: &Value) -> io::Result<()> {
        let value = |n: &Value| n.as_u64().unwrap_or_default();
        let tokens = Tokens {
            input: value(&count["input"]),
            output: value(&count["output"]).saturating_add(value(&count["reasoning"])),
            cache_read: value(&count["cache"]["read"]),
            cache_write: value(&count["cache"]["write"]),
        };
        if !tokens.is_zero() {
            tell(
                self.output,
                Update::Spent(Spent {
                    model: self.model.clone(),
                    tokens,
                }),
            )
            .await?;
        }
        Ok(())
    }
}

impl Turn {
    async fn text(&mut self, s: &mut Session<'_>, kind: &str, data: &Value) -> io::Result<()> {
        let key = (
            identifier(&data["assistantMessageID"], "msg_")?.to_owned(),
            data["ordinal"].as_u64().ok_or_else(invalid)?,
        );
        let thinking = kind.starts_with("session.reasoning");
        if kind.ends_with("delta") {
            let block = if let Some(block) = self.streamed.get(&key) {
                *block
            } else {
                if self.streamed.len() >= 256 {
                    return Err(invalid());
                }
                let block = s.block();
                self.streamed.insert(key, block);
                let kind = if thinking {
                    BlockKind::Thinking
                } else {
                    BlockKind::Text
                };
                emit(s.output, Event::BlockStarted { block, kind }).await?;
                block
            };
            let text = data["delta"].as_str().ok_or_else(invalid)?.to_owned();
            emit(s.output, Event::BlockDelta { block, text }).await
        } else {
            let block = self.streamed.remove(&key).unwrap_or_else(|| s.block());
            let text = data["text"].as_str().ok_or_else(invalid)?.to_owned();
            let content = if thinking {
                BlockContent::Thinking(text)
            } else {
                BlockContent::Text(text)
            };
            emit(
                s.output,
                Event::BlockCompleted {
                    block,
                    content,
                    aborted: false,
                },
            )
            .await
        }
    }

    async fn open(&mut self, s: &mut Session<'_>, data: &Value) -> io::Result<()> {
        let native = identifier(&data["id"], "per")?.to_owned();
        if self.pending.len() >= 64 || self.pending.iter().any(|p| p.native == native) {
            return Err(invalid());
        }
        let action = data["action"]
            .as_str()
            .filter(|a| !a.is_empty() && a.len() <= 256)
            .ok_or_else(invalid)?;
        let resources = data["resources"]
            .as_array()
            .filter(|list| list.iter().all(Value::is_string))
            .ok_or_else(invalid)?;
        let input = json!({"action":action,"resources":resources,"metadata":data["metadata"]});
        if input.to_string().len() > 64 * 1024 {
            return Err(invalid());
        }
        let name = format!("OpenCode {action}");
        let call = ToolCallId::new(format!("opencode-{native}"));
        let ticket = RequestId::new(format!("opencode-{}", s.next_request));
        s.next_request += 1;
        let content = BlockContent::ToolCall {
            call: call.clone(),
            name: name.clone(),
            input: input.clone(),
        };
        emit(
            s.output,
            Event::BlockCompleted {
                block: s.block(),
                content,
                aborted: false,
            },
        )
        .await?;
        let ask = Ask::Permission {
            tool: name,
            input: input.clone(),
            description: data["message"].as_str().map(str::to_owned),
            grants: Vec::new(),
            why: Default::default(),
        };
        emit(
            s.output,
            Event::RequestOpened {
                request: ticket.clone(),
                call: call.clone(),
                ask,
            },
        )
        .await?;
        self.pending.push(Pending {
            ticket,
            native,
            kind: Kind::Permission { call, input },
        });
        Ok(())
    }

    async fn form(&mut self, s: &mut Session<'_>, data: &Value) -> io::Result<()> {
        let native = identifier(&data["id"], "frm_")?.to_owned();
        if self.pending.len() >= 64 || self.pending.iter().any(|p| p.native == native) {
            return Err(invalid());
        }
        let Some(form) = super::forms::read(data) else {
            s.client
                .call("DELETE", &s.path(&format!("form/{native}")), None)
                .await?;
            return Ok(());
        };
        let ticket = RequestId::new(format!("opencode-{}", s.next_request));
        s.next_request += 1;
        emit(
            s.output,
            Event::RequestOpened {
                request: ticket.clone(),
                call: ToolCallId::new(""),
                ask: form.ask(),
            },
        )
        .await?;
        self.pending.push(Pending {
            ticket,
            native,
            kind: Kind::Form(form),
        });
        Ok(())
    }

    async fn answer(
        &mut self,
        s: &Session<'_>,
        request: RequestId,
        decision: Decision,
    ) -> io::Result<()> {
        let Some(index) = self.pending.iter().position(|p| p.ticket == request) else {
            return Ok(());
        };
        let pending = self.pending.remove(index);
        let (call, original) = match pending.kind {
            Kind::Permission { call, input } => (call, input),
            Kind::Form(form) => {
                let response = form.response(&decision).ok_or_else(invalid)?;
                let path = s.path(&format!("form/{}", pending.native));
                if response["action"] == "accept" {
                    s.client
                        .call(
                            "POST",
                            &format!("{path}/reply"),
                            Some(json!({"answer":response["content"]})),
                        )
                        .await?;
                } else {
                    s.client.call("DELETE", &path, None).await?;
                }
                return emit(s.output, Event::Sent(Command::Answer { request, decision })).await;
            }
        };
        let (allowed, payload) = match &decision {
            Decision::Allow { input } if *input == original => (true, json!({"decision":"once"})),
            Decision::Deny { message } => (
                false,
                json!({"decision":"reject","message":if message.trim().is_empty() {"The user declined this request."} else {message}}),
            ),
            _ => {
                return Err(Error::other(
                    "The original OpenCode request must be approved individually.",
                ));
            }
        };
        let path = s.path(&format!("permission/{}/reply", pending.native));
        s.client.call("POST", &path, Some(payload)).await?;
        emit(s.output, Event::Sent(Command::Answer { request, decision })).await?;
        emit(
            s.output,
            Event::ToolFinished {
                call,
                output: if allowed {
                    "Allowed once."
                } else {
                    "Declined."
                }
                .into(),
                is_error: !allowed,
            },
        )
        .await
    }
}
