use super::{Connection, Order, Turn, Update, prompt};
use crate::session::Command;
use async_channel::Sender;
use serde_json::{Value, json};
use std::io;

pub(super) struct Steering {
    pub token: String,
    pending: Option<(String, Box<Order>)>,
    queued: bool,
    clearing: Option<String>,
}

impl Steering {
    pub fn new() -> Self {
        Self {
            token: uuid::Uuid::new_v4().to_string(),
            pending: None,
            queued: false,
            clearing: None,
        }
    }

    pub async fn receive(
        &mut self,
        frame: &Value,
        stopping: bool,
        output: &Sender<Update>,
    ) -> io::Result<()> {
        if frame["type"] == "queue_update"
            && let Some(queue) = frame["steering"].as_array()
        {
            self.queued = !queue.is_empty();
        }
        if frame["type"] != "response" {
            return Ok(());
        }
        if self.clearing.as_ref().is_some_and(|id| frame["id"] == *id)
            && frame["command"] == "clear_queue"
            && frame["success"] == true
        {
            self.clearing = None;
            self.queued = false;
        }
        if self
            .pending
            .as_ref()
            .is_none_or(|(id, _)| frame["id"] != *id)
        {
            return Ok(());
        }
        let (_, order) = self.pending.take().expect("pending Pi steer");
        let disposition = frame["data"]["disposition"].as_str();
        if frame["command"] == "steer" && frame["success"] == false {
            return order
                .reject_steer(output, "Pi did not accept that steering message.")
                .await;
        }
        if frame["command"] != "steer"
            || frame["success"] != true
            || !matches!(disposition, Some("queued" | "handled"))
        {
            // An unrecognized receipt cannot prove what Pi retained in its queue.
            self.queued = true;
            return order
                .unconfirmed_steer(output, "Pi did not confirm that steering message.")
                .await;
        }
        self.queued |= disposition == Some("queued");
        if stopping {
            order
                .unconfirmed_steer(
                    output,
                    "Pi was stopping before the instruction was confirmed.",
                )
                .await
        } else {
            order.sent(output).await
        }
    }

    pub async fn clear(&mut self, pi: &mut Connection<'_>) -> io::Result<()> {
        // Pi's abort leaves queued messages available to the next prompt.
        if self.queued || self.pending.is_some() {
            self.clearing = Some(pi.send(json!({"type":"clear_queue"})).await?);
        }
        Ok(())
    }

    pub async fn settled(&self, output: &Sender<Update>) -> io::Result<bool> {
        if let Some((_, order)) = &self.pending {
            order
                .unconfirmed_steer(
                    output,
                    "The Pi turn ended before the steering message was confirmed.",
                )
                .await?;
        }
        // An uncertain in-memory queue is discarded by closing stdin, never inherited by a later run.
        Ok(self.pending.is_none() && !self.queued && self.clearing.is_none())
    }
}

impl Connection<'_> {
    pub(super) async fn steer(
        &mut self,
        active: Option<&mut Turn>,
        order: Box<Order>,
        images: bool,
        output: &Sender<Update>,
    ) -> io::Result<()> {
        let Command::Steer { turn, .. } = &order.command else {
            unreachable!()
        };
        let Some(active) = active.filter(|run| {
            run.running()
                && !run.stopping()
                && run.steering.token == *turn
                && run.steering.pending.is_none()
                && run.dialogs.is_empty()
        }) else {
            return order
                .reject_steer(output, "The Pi turn is no longer ready for steering.")
                .await;
        };
        if order.has_images() && !images {
            return order
                .reject_steer(output, "The selected Pi model does not accept pictures.")
                .await;
        }
        let Ok(payload) = prompt(&order) else {
            return order
                .reject_steer(
                    output,
                    "Pi could not read the attachments. Check them and try again.",
                )
                .await;
        };
        let id = match self.send(payload).await {
            Ok(id) => id,
            Err(error) if error.kind() == io::ErrorKind::InvalidInput => {
                return order
                    .reject_steer(output, "The Pi steering message is too large.")
                    .await;
            }
            Err(error) => {
                order
                    .unconfirmed_steer(
                        output,
                        "Pi disconnected while the steering message was being sent.",
                    )
                    .await?;
                return Err(error);
            }
        };
        active.steering.pending = Some((id, order));
        Ok(())
    }
}
