# Composer

- Type @ followed by part of a file path. Pick a result or use the arrow keys and Enter. Escape closes suggestions. This inserts a relative path. Before checkout creation, suggestions reflect the project folder. Uncommitted files may be absent in a new checkout.
- The row under the draft holds two things. On the left, one button names the model and the effort level the next prompt will use, and opens the [panel](profiles.md) that sets both. A narrow pane drops the level's name and keeps its small globe. On the right is one round button.
- The round button is Send, dimmed while the draft is empty. While the agent works it is Stop, with a dot circling it. The dot rests while the agent waits for you and with Reduce Motion on. Typing during a turn turns it into Queue and puts a smaller Stop beside it. After Stop is pressed the square dims until the turn ends.
- The level shown is the level that runs, and it is passed on every launch. A level you pick is saved with the chat and stays while the model supports it. Otherwise the model runs at the level its own CLI reports. A level no CLI has reported is neither shown nor passed.
- During a turn, the round button or Enter queues a follow-up. Successful completion sends the next message in order. Stop, failure or mismatched model or effort pauses sends. Edit puts the next message into the current draft. Remove discards it. Resume requires the same model and effort. Unsent drafts and follow-ups live in memory.

Run `cargo test --locked -p globe --lib composer` and `cargo test --locked -p globe-core --test runtime --test codex`. Selectors include `mentions`, `mention-0`, `choose-model`, `effort-level`, `send`, `stop`, `queue`, `queue-bar`, `queue-edit`, `queue-remove` and `queue-resume`.
