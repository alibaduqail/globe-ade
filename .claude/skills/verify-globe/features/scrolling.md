# Scrolling and the conversation map

Open a thread that is longer than the window and flick through it. The rows trail the scroll on springs, most at the top and bottom of the window and least near the pointer, and settle within a second. Colored threads tie the rows to their place in the map at the right edge. At rest, every row is exactly where the list has it.

The map draws each part of the conversation as lines. Prompts are the long purple ones. The map is also the scroll bar. The lines of the part on screen are bright and a little longer, and they light up one after the other as you scroll. In a message taller than the window, only the lines you can see are lit. There is no separate bar. **↓ Latest** shows only when the end is out of view. Point at the map to see the prompt a part belongs to. Click to jump there, or drag to skim. Drag to the end to follow the reply again. A conversation that fits in the window has no map.

Scroll up in a long thread and press Enter on a prompt. The transcript shows the prompt and follows the reply. **Deny and send** and **Resume** do the same. Queueing a follow-up during a reply leaves the view where it is, also when the queue sends it later, because the queued text shows above the composer. **Allow once** and **Deny** with an empty draft don't move it either.

Nothing sways while a reply streams, because nobody is scrolling. With macOS Reduce Motion the rows stay in place, and the map still works.

## Checks

- `cargo test -p globe --lib flow::` covers the springs, the spacing between rows, rows that enter or leave, and which lines of the map are lit.
- `cargo test -p globe --lib live::` covers a flick, settling, streaming, Reduce Motion, clicking a row while it moves, selecting text across rows, and the map. `live::chunks::` covers how a reply is cut into rows.
- `scripts/perf.sh flick` prints the cost of one frame of a flick.
- Judge the feel with a trackpad in the real window. Scroll events posted to a window in the background don't reach it.

`cargo test --locked -p globe --lib -- chat::tests::follow a_reply_to_a_request_brings` covers sending while scrolled up.

The selectors are `live-transcript`, `map`, `map-hint` and `latest`.
