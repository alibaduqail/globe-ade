//! What a client keeps of another computer, however much that one sends. The
//! limits of the protocol itself are in `globe_protocol::limits`.

use std::time::Duration;

/// The longest message it reads. A sealed channel stops at the same size.
pub const MESSAGE_BYTES: usize = 16 << 20;
/// What one open thread may be sent before it starts over from a snapshot.
pub const THREAD_BYTES: usize = 64 << 20;
/// The turns and items, or the changes to them, in one message. The window waits
/// while they are taken in, which is short for this many.
pub const ENTRIES: usize = 50_000;
/// How many of them one open thread may be sent before it starts over.
pub const THREAD_ENTRIES: usize = 100_000;
/// What all copies may be sent. Past it, those that nobody looks at go.
pub const COPIES_BYTES: usize = 256 << 20;
pub const SPACES: usize = 1_000;
pub const THREADS: usize = 20_000;
/// The prompts of one queue, and the requests of one thread, that are shown.
pub const WAITING: usize = 1_000;
/// The groups of models, the models of a group and the efforts of a model.
pub const CHOICES: usize = 1_000;
/// A name, a title or a branch, in characters.
pub const NAME_CHARS: usize = 200;
/// The path of a changed file, in characters.
pub const PATH_CHARS: usize = 4_096;
/// What an error says, in characters.
pub const ERROR_CHARS: usize = 2_000;
/// The watches that may start over on one connection because a push did not
/// follow the copy. A computer that needs more of them makes no sense.
pub const MISFITS: u32 = 20;
/// How often a computer that still reads its threads is asked about a change.
pub const BUSY_ANSWERS: u32 = 24;

// The retry rules are T3 Code's (MIT), as in the phone app.
pub const OPEN: Duration = Duration::from_secs(15);
pub const QUICK_RETRY: Duration = Duration::from_millis(250);
pub const FIRST_RETRY: Duration = Duration::from_secs(1);
pub const LONGEST_RETRY: Duration = Duration::from_secs(300);
pub const STABLE: Duration = Duration::from_secs(30);
/// How long a connection has to answer after a sleep or a change of network.
pub const PROBE: Duration = Duration::from_millis(1_500);
