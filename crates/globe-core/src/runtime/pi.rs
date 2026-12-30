//! Pi RPC uses JSON lines. The installed Pi process loads a private extension
//! for tool approval. A successful prompt response only acknowledges preflight.
mod dialogs;
mod setup;
mod steer;
mod turn;
pub(super) use setup::{configure, probe};

use super::{Incoming, LINE_LIMIT, Order, Reader, Update, acp, emit, tell, write_line};
use crate::{
    claude::Image,
    session::{Command, Event, Outcome},
    usage::Spent,
};
use async_channel::{Receiver, Sender};
use async_io::{Async, Timer};
use futures_lite::future::FutureExt;
use serde_json::{Value, json};
use std::{
    cell::Cell,
    io::{self, Error},
    process::{ChildStdin, ChildStdout},
    sync::Mutex,
    time::{Duration, Instant},
};
use turn::Turn;

pub const PI_RPC_ARGS: &[&str] = &["--mode", "rpc", "--no-approve"];

pub(super) fn selected(args: &[String]) -> bool {
    args == PI_RPC_ARGS
}

struct Connection<'a> {
    stdin: Async<ChildStdin>,
    reader: Reader,
    exited: &'a Cell<bool>,
    next: u64,
    supervised: bool,
}

impl<'a> Connection<'a> {
    fn new(stdin: Async<ChildStdin>, stdout: Async<ChildStdout>, exited: &'a Cell<bool>) -> Self {
        Self {
            stdin,
            reader: Reader::new(stdout),
            exited,
            next: 0,
            supervised: false,
        }
    }

    async fn write(&mut self, frame: Value) -> io::Result<()> {
        let line = serde_json::to_string(&frame)?;
        if line.len() as u64 + 1 >= LINE_LIMIT {
            return Err(Error::new(
                io::ErrorKind::InvalidInput,
                "The Pi request exceeded the 16 MiB message limit.",
            ));
        }
        write_line(&mut self.stdin, line).await
    }

    async fn send(&mut self, mut frame: Value) -> io::Result<String> {
        let id = format!("pi-{}", self.next);
        self.next += 1;
        frame["id"] = json!(id);
        self.write(frame).await?;
        Ok(id)
    }

    async fn call(&mut self, frame: Value) -> io::Result<Value> {
        let command = frame["type"].clone();
        let id = self.send(frame).await?;
        let wait = async {
            while let Some(Incoming::Line(line)) = self.reader.next(None, self.exited).await? {
                let mut frame: Value = serde_json::from_str(&line)?;
                match frame["type"].as_str() {
                    Some("response") if frame["id"] == id => {
                        if frame["command"] != command || frame["success"] != true {
                            return Err(Error::other(
                                "Pi rejected setup. Check the model and sign in with /login in Pi.",
                            ));
                        }
                        return Ok(frame["data"].take());
                    }
                    Some("extension_ui_request")
                        if frame["method"] == "setStatus"
                            && frame["statusKey"] == "globe-approval"
                            && frame["statusText"] == "ready" =>
                    {
                        self.supervised = true;
                    }
                    Some("extension_ui_request") => self.cancel(&frame).await?,
                    _ => {}
                }
            }
            Err(Error::new(
                io::ErrorKind::UnexpectedEof,
                "Pi closed the connection during setup. Check the installed version and sign-in.",
            ))
        };
        wait.or(async {
            Timer::after(Duration::from_secs(30)).await;
            Err(Error::new(
                io::ErrorKind::TimedOut,
                "Pi did not finish setup.",
            ))
        })
        .await
    }

    async fn cancel(&mut self, frame: &Value) -> io::Result<()> {
        if !self.exited.get()
            && matches!(
                frame["method"].as_str(),
                Some("select" | "input" | "editor" | "confirm")
            )
        {
            self.write(json!({"type":"extension_ui_response","id":frame["id"],"cancelled":true}))
                .await?;
        }
        Ok(())
    }

    async fn abort(&mut self, output: &Sender<Update>) -> io::Result<()> {
        self.send(json!({"type":"abort"})).await?;
        emit(output, Event::Sent(Command::Interrupt)).await
    }

    async fn withdraw(&mut self, turn: &mut Turn, output: &Sender<Update>) -> io::Result<()> {
        for (reply, event) in turn.dialogs.withdraw(None) {
            if !self.exited.get()
                && let Err(error) = self.write(reply).await
                && error.kind() != io::ErrorKind::BrokenPipe
            {
                return Err(error);
            }
            emit(output, event).await?;
        }
        Ok(())
    }
    async fn command(
        &mut self,
        order: Box<Order>,
        ready: &setup::Ready,
        active: &mut Option<Turn>,
        output: &Sender<Update>,
        stop: &Mutex<Option<Instant>>,
    ) -> io::Result<()> {
        let info = &ready.info;
        let stopping = stop.lock().expect("stop deadline").is_some();
        match &order.command {
            Command::Prompt(_) => {
                if active.is_some() || stopping {
                    return Err(Error::other("Pi cannot start another prompt yet."));
                }
                if order.has_images() && !ready.images {
                    return Err(Error::other(
                        "The selected Pi model does not accept pictures.",
                    ));
                }
                let id = self.send(prompt(&order)?).await?;
                order.sent(output).await?;
                emit(
                    output,
                    Event::TurnStarted {
                        session: info.id.clone(),
                        model: info.model.clone(),
                        cwd: info.cwd.clone(),
                    },
                )
                .await?;
                *active = Some(Turn::new(id));
            }
            Command::Steer { .. } => {
                self.steer(
                    active.as_mut().filter(|_| !stopping),
                    order,
                    ready.images,
                    output,
                )
                .await?;
            }
            Command::Interrupt => {
                if let Some(turn) = active.as_mut() {
                    if turn.stop() {
                        turn.steering.clear(self).await?;
                        self.abort(output).await?;
                    }
                    self.withdraw(turn, output).await?;
                } else {
                    *stop.lock().expect("stop deadline") = None;
                    emit(output, Event::Stopped).await?;
                }
            }
            Command::Answer { request, decision } => {
                if !stopping
                    && let Some(turn) = active.as_mut()
                    && let Some((reply, event)) = turn.dialogs.answer(request, decision)
                {
                    self.write(reply).await?;
                    emit(output, event).await?;
                }
            }
        }
        Ok(())
    }
}

fn prompt(order: &Order) -> io::Result<Value> {
    let expanded = order.for_provider()?;
    let (kind, text) = match expanded.as_ref() {
        Command::Prompt(text) => ("prompt", text),
        // A prompt with streamingBehavior can start a fresh run when the active one just ended.
        Command::Steer { text, .. } => ("steer", text),
        _ => return Err(Error::other("Pi expected a prompt or steering message.")),
    };
    let mut prompt = json!({"type":kind, "message":text});
    if order.has_images() {
        let mut images = Vec::new();
        for path in order.image_paths()? {
            let Image::Base64 { media_type, data } = Image::read(&path)?;
            images.push(json!({"type":"image","mimeType":media_type,"data":data}));
        }
        prompt["images"] = Value::Array(images);
    }
    Ok(prompt)
}

pub(super) async fn exchange(
    stdin: Async<ChildStdin>,
    stdout: Async<ChildStdout>,
    launch: acp::Launch,
    input: &Receiver<Box<Order>>,
    output: &Sender<Update>,
    stop: &Mutex<Option<Instant>>,
    exited: &Cell<bool>,
) -> io::Result<()> {
    emit(output, Event::ProcessStarted).await?;
    let mut pi = Connection::new(stdin, stdout, exited);
    let ready = pi.open(&launch, output).await?;
    let info = &ready.info;
    let mut block = launch.next_block;
    let mut serial = launch.next_request;
    let mut active: Option<Turn> = None;
    while let Some(incoming) = pi.reader.next(Some(input), exited).await? {
        let frame: Value = match incoming {
            Incoming::Command(order) => {
                pi.command(order, &ready, &mut active, output, stop).await?;
                continue;
            }
            Incoming::Line(line) => serde_json::from_str(&line)?,
        };
        if frame["type"] == "extension_ui_request" {
            let stopping = stop.lock().expect("stop deadline").is_some();
            if !stopping
                && !exited.get()
                && let Some(turn) = active.as_mut().filter(|turn| turn.running())
                && let Some(event) = turn.dialogs.open(&frame, &turn.tools, &mut serial)?
            {
                emit(output, event).await?;
            } else {
                pi.cancel(&frame).await?;
            }
            continue;
        }
        let Some(turn) = active.as_mut() else {
            continue;
        };
        if frame["type"] == "agent_start" && !turn.running() {
            if turn.started() {
                pi.abort(output).await?;
            } else {
                tell(output, Update::SteerReady(turn.steering.token.clone())).await?;
            }
        }
        // Pi puts no turn ID on notifications. Consume only correlated responses until agent_start.
        if !turn.running() && frame["type"] != "response" {
            continue;
        }
        turn.steering
            .receive(&frame, turn.stopping(), output)
            .await?;
        let mut events = Vec::new();
        let outcome = turn.receive(&frame, &mut block, &mut events)?;
        if frame["type"] == "message_end"
            && frame["message"]["role"] == "assistant"
            && let Some(used) = frame["message"]["usage"]["totalTokens"]
                .as_u64()
                .filter(|n| *n > 0)
        {
            events.push(Event::ContextUsed {
                model: info.model.clone(),
                used,
                window: ready.window,
            });
        }
        for event in events {
            emit(output, event).await?;
        }
        if let Some(outcome) = outcome {
            let mut turn = active.take().expect("active Pi turn");
            if turn.stopping() {
                *stop.lock().expect("stop deadline") = None;
            }
            pi.withdraw(&mut turn, output).await?;
            let reusable = turn.steering.settled(output).await?;
            for event in turn.finish(outcome != Outcome::Completed) {
                emit(output, event).await?;
            }
            if !turn.tokens.is_zero() {
                tell(
                    output,
                    Update::Spent(Spent {
                        model: info.model.clone(),
                        tokens: turn.tokens,
                    }),
                )
                .await?;
            }
            emit(output, Event::TurnFinished { outcome }).await?;
            if !reusable {
                return Ok(());
            }
        }
    }
    if let Some(turn) = active {
        turn.steering.settled(output).await?;
        return Err(Error::other("Pi disconnected during its reply."));
    }
    Ok(())
}
