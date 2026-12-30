//! A steer belongs to one turn. Only the matching response is a receipt.
use super::{Command, Error, Order, Sender, Server, SessionInfo, Turn, Update, Value, io, json};

pub(super) fn images(order: &Order) -> io::Result<Vec<Value>> {
    order
        .image_paths()?
        .into_iter()
        .map(|file| {
            let path = file
                .to_str()
                .ok_or_else(|| Error::other("Codex requires a UTF-8 path to a picture."))?;
            Ok(json!({"type":"localImage","path":path}))
        })
        .collect()
}

fn input(order: &Order) -> io::Result<Vec<Value>> {
    let mut shown = images(order)?;
    let command = order.for_provider()?;
    let Command::Steer { text, .. } = command.as_ref() else {
        return Err(Error::other("Expected a follow-up."));
    };
    if !text.trim().is_empty() {
        shown.push(json!({"type":"text","text":text}));
    }
    if shown.is_empty() {
        return Err(Error::other("Write a message before steering."));
    }
    Ok(shown)
}

impl Turn {
    pub(super) async fn steer(
        &mut self,
        order: Box<Order>,
        thread: &SessionInfo,
        server: &mut Server<'_>,
        serial: &mut u64,
        output: &Sender<Update>,
    ) -> io::Result<()> {
        if !matches!(&order.command, Command::Steer { turn, .. } if turn == &self.id)
            || self.interrupt.is_some()
            || self.hold.is_some()
            || self.steering.is_some()
            || !self.requests.is_empty()
        {
            return order
                .reject_steer(
                    output,
                    "The Codex turn changed or is waiting for an answer.",
                )
                .await;
        }
        let input = match input(&order) {
            Ok(input) => input,
            Err(error) => return order.reject_steer(output, error.to_string()).await,
        };
        let id = *serial;
        *serial += 1;
        server
            .write(json!({"id":id, "method":"turn/steer", "params":{
                "threadId":thread.id, "expectedTurnId":self.id,
                "clientUserMessageId":uuid::Uuid::new_v4().to_string(), "input":input,
            }}))
            .await?;
        self.steering = Some((id, order));
        Ok(())
    }

    pub(super) async fn steer_receipt(
        &mut self,
        message: &Value,
        output: &Sender<Update>,
    ) -> io::Result<bool> {
        let Some((_, order)) = self.steering.take_if(|(id, _)| message["id"] == *id) else {
            return Ok(false);
        };
        if message.get("error").is_some() {
            order
                .reject_steer(output, "Codex declined this follow-up.")
                .await?;
        } else if message["result"]["turnId"] != self.id {
            order
                .unconfirmed_steer(
                    output,
                    "Codex did not confirm this follow-up for the expected turn.",
                )
                .await?;
        } else {
            order.sent(output).await?;
        }
        Ok(true)
    }

    pub(super) async fn end_steer(&mut self, output: &Sender<Update>) -> io::Result<()> {
        if let Some((_, order)) = self.steering.take() {
            order
                .unconfirmed_steer(
                    output,
                    "The Codex turn ended without confirming this follow-up.",
                )
                .await?;
        }
        Ok(())
    }
}
