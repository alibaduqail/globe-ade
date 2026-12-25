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
/// Binds what a client sends: the new title of a thread.
pub const TITLE_CHARS: usize = 120;
pub const ID_BYTES: usize = 200;
pub const MODEL_WORD_BYTES: usize = 180;
/// The largest whole number every JSON reader keeps exactly.
pub const MAX_SEQ: u64 = (1 << 53) - 1;

/// Binds the host: the text of one tool call's input, and of its output, that a
/// phone gets.
pub const TOOL_TEXT_BYTES: usize = 4 * 1024;
/// Binds the host: the turns in a snapshot, and in one `load_earlier`.
pub const SNAPSHOT_TURNS: usize = 20;
/// Binds the host: a snapshot or a `load_earlier` also ends once its turns reach
/// this much JSON. It always has at least the newest turn, however large. An app
/// drops a connection that brings no whole message for [`SILENCE_LIMIT`], so a
/// page has to fit through a weak link in less.
pub const SNAPSHOT_BYTES: usize = 64 * 1024;
/// Binds the host: what an older tool call keeps of its input, and of its output,
/// in a turn that is larger than a page.
pub const OLDER_TOOL_TEXT_BYTES: usize = 256;

/// Binds what a client sends: one post on a board.
pub const POST_BYTES: usize = 16 * 1024;
/// Binds what a client sends: the name that agents call the user by.
pub const USERNAME_CHARS: usize = 32;
/// Binds the host: the posts in one page, which also ends at [`SNAPSHOT_BYTES`].
pub const BOARD_POSTS: usize = 50;
/// Binds the host: the questions in a [`Board`](crate::Board), and the mentions.
pub const BOARD_WAITING: usize = 50;
/// Binds the host: what a board shows of one of them. The post has it in full.
pub const BOARD_WAITING_BYTES: usize = 2 * 1024;
/// Binds the host: the closed tasks that a [`Board`](crate::Board) still has.
pub const CLOSED_TASKS: usize = 30;

/// Binds the host: the files in one list of changes.
pub const CHANGED_FILES: usize = 500;
/// Binds the host: the text of one diff, which ends with a whole line.
pub const DIFF_BYTES: usize = 256 * 1024;
/// Binds the host: what it says when it could not read them, in characters.
pub const ERROR_CHARS: usize = 1_000;
/// Binds the host: how long Git may take for one list or one diff.
pub const GIT_LIMIT: Duration = Duration::from_secs(20);
/// Binds the host: the lists and diffs it makes at once, for all connections.
pub const GIT_JOBS: usize = 3;
/// Binds the host: the lists and diffs one connection may wait for. They are
/// made one after the other.
pub const PENDING_READS: usize = 4;

/// Binds the host: the wrong tries, over all connections, that end a code.
pub const PAIRING_ATTEMPTS: u32 = 5;
/// Binds the host: the connections it serves at once.
pub const CONNECTIONS: usize = 8;
/// Binds the host: the watches one connection holds at once.
pub const WATCHES: usize = 16;
/// Binds the host: the changes of one connection that still wait for a result.
pub const PENDING_CHANGES: usize = 32;
/// Binds the host: how long a connection has to finish the handshake and sign in.
pub const SIGN_IN_LIMIT: Duration = Duration::from_secs(10);
/// Binds the host: how long it may take to hand one message to a connection,
/// before the message's size is counted.
pub const WRITE_LIMIT: Duration = Duration::from_secs(10);
/// Binds the host: the slowest link it waits for. A message gets `WRITE_LIMIT`
/// and the time it takes at this rate.
pub const WRITE_BYTES_PER_SECOND: usize = 32 * 1024;

/// Binds the client, which sends `ping` this often.
pub const PING_INTERVAL: Duration = Duration::from_secs(5);
/// Binds both sides: each drops a connection that says nothing for this long.
pub const SILENCE_LIMIT: Duration = Duration::from_secs(15);
