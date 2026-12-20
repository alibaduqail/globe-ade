# Transcript and Flow

Choose **Event name migration** in the sidebar and scroll the read-only example session. A fast flick moves the blocks on springs and draws threads in the right gutter. The text stays sharp. Hover over the map to see a prompt title, then drag to skim. With macOS Reduce Motion enabled, the map still works and jumps are immediate.

The sidebar lists the six prompts when the window is taller than 680 points. The header arrows step between them at every size. Scrolling interrupts a jump. Use the × button to hide the conversation and **Event name migration** to reopen it.

## Checks

- `cargo test flow::` covers spring response, spacing, resets and settling.
- `cargo test transcript::` covers scrolling, drag, hover, resizing, selection, copy, keyboard navigation and interrupting a jump.
- `cargo test shell::` covers prompt navigation and returning to the thread.
- Open the example in the native window to check motion. The screenshot script launches a fresh window on the thread page.

The viewport selectors are `transcript`, `map` and `map-hint`. The shell exposes `example`, `close-example`, `prompt-0` through `prompt-5`, `previous` and `next`.
