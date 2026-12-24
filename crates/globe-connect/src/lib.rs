//! Globe Connect on a computer: the keys and the signed list of a person's
//! devices, joining, the sealed channel, and the way to the relay.
//! `docs/globe-connect.md` says how the parts work together.
//!
//! It knows nothing of threads or the engine. Everything that arrives here is
//! untrusted: the relay finds devices and opens none.

// Everything here reads what a stranger sent.
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

mod bytes;
pub mod channel;
mod keys;
pub mod list;

pub use keys::Keys;

#[cfg(test)]
mod testing;
