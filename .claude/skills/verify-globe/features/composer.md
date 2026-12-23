# Composer

- Type @ followed by part of a file path. Pick a result or use the arrow keys and Enter. Escape closes suggestions. This inserts a relative path. Before checkout creation, suggestions reflect the project folder. Uncommitted files may be absent in a new checkout.
- Attach text inserts up to 64 KiB of selected UTF-8 text into the editable draft in one batch. Review it before sending. The text becomes part of the saved conversation and goes to the selected provider.
- Effort applies to the next prompt in this chat. Claude accepts CLI effort levels, with support depending on the model. Codex choices come from model discovery. Inherit omits the override, so a resumed session may keep its previous effort.
- During a turn, Queue or Enter adds a follow-up. Successful completion sends the next message in order. Stop, failure or mismatched model or effort pauses sends. Edit puts the next message into the current draft. Remove discards it. Resume requires the same model and effort. Unsent drafts and follow-ups live in memory.
- While a permission request or question is open, text started in an empty draft answers it. Enter or Deny and send declines the request and gives Claude the text. Codex accepts no reason with a decline, so its button reads Deny and queue and the text becomes a follow-up. Text begun before the request appeared, typed for an earlier request or returned by Edit stays a follow-up. If a request to Claude is withdrawn first, the text stays in the draft.

Run `cargo test --locked -p globe --lib -- composer replies` and `cargo test --locked -p globe-core --test runtime --test codex`. Selectors include `mentions`, `mention-0`, `attach`, `effort`, `effort-high`, `queue`, `queue-bar`, `queue-edit`, `queue-remove` and `queue-resume`.
