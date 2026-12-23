//! The limits of the protocol, in one place. The pairing code, the device
//! lifetime and the ping times are T3 Code's (MIT), where they are already in
//! use. The size limits are Globe's own. Change any of them only after a
//! measurement.

use std::time::Duration;

/// No `0`, `1`, `I` or `O`, which people read as each other.
pub const PAIRING_CODE_ALPHABET: &str = "23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
pub const PAIRING_CODE_LENGTH: usize = 12;
/// Binds the host. A code also works only once.
pub const PAIRING_CODE_LIFETIME: Duration = Duration::from_secs(5 * 60);
/// Binds the host. Counted from the device's last sign-in or message.
pub const DEVICE_IDLE_LIFETIME: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// Binds what a client sends. The host's own messages may be larger.
pub const CLIENT_MESSAGE_BYTES: usize = 1024 * 1024;
/// Binds what a client sends: a prompt, or the text that goes with a denial.
pub const PROMPT_BYTES: usize = 200 * 1024;
pub const DEVICE_NAME_CHARS: usize = 64;
pub const ID_BYTES: usize = 200;
pub const MODEL_WORD_BYTES: usize = 180;
/// The largest whole number every JSON reader keeps exactly.
pub const MAX_SEQ: u64 = (1 << 53) - 1;

/// Binds the client, which sends `ping` this often.
pub const PING_INTERVAL: Duration = Duration::from_secs(5);
/// Binds both sides: each drops a connection that says nothing for this long.
pub const SILENCE_LIMIT: Duration = Duration::from_secs(15);
