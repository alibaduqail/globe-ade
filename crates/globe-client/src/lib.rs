//! The app's side of the [remote protocol](../../../docs/remote-protocol.md),
//! for a Globe that opens another computer. It does what the phone app's
//! `connection.ts`, `client.ts` and `outbox.ts` do.
//!
//! [`Client`] opens no socket and reads no clock. Its owner tells it what
//! arrived and what time it is, and then carries out what [`Client::take`]
//! returns. It holds no chat either: it passes on what the computer sent, once
//! it has checked that it follows what came before.
//!
//! The other computer is not trusted. Nothing it sends can panic this crate.

#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod changes;
mod client;
pub mod limits;
mod watches;
mod words;

pub use changes::Outcome;
pub use client::{Auth, Client, Out, Reach, Told, Why};
pub use words::tricky;

use globe_protocol::MessageId;
use uuid::Uuid;

/// A new name for a message. For a change, it is also what keeps it from
/// happening twice.
pub fn new_id() -> MessageId {
    #[allow(clippy::expect_used, reason = "a message id is a UUID")]
    MessageId::try_from(Uuid::new_v4().to_string()).expect("a UUID")
}
