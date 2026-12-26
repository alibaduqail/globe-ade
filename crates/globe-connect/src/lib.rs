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

pub mod alert;
pub mod assistant;
mod bytes;
mod channel;
pub mod join;
mod keys;
pub mod list;
mod members;
mod net;
pub mod relay;
pub mod retry;

pub use channel::Broken;
pub use keys::Keys;
pub use members::{Admitted, Members, Stopped, Unsigned};
pub use net::{Control, Refused, Sealed, accept, connect, open, sign_in};

#[cfg(any(test, feature = "test-support"))]
pub mod testing;
