# The globe that waits and words that sharpen

Send a prompt. A small copy of the project's graph appears where the reply will be and spins. When the agent opens a file of the project, the globe turns to it, lights it and shows its name. Files that open faster than the globe can turn light up together, and it turns to the newest.

When text arrives, the files fly off the globe and land on the words. A word starts as coarse blocks in the first color of the space, then finer ones in the second, then the text appears through a dither pattern. If the reply names the file that opened last, that file lands on its name. The files run out after a few lines, and the words go on sharpening without them.

Later in the same turn the globe comes back once there has been no text for 0.3 seconds. It leaves when the agent asks for something, stops or finishes.

**Settings → Appearance → Dither** sets the pattern. At 0 the globe is smooth and words fade in.

These show at once, without any motion:

- a saved chat, and text that streamed while its chat was not on screen
- a final reply that differs from the text that streamed
- tables and HTML, once the text above them has started
- everything, with macOS Reduce Motion. The globe then holds still, and files still light up.
- words before the last 120 that wait to sharpen

**Working · 12 s** beside the globe says how long the agent has worked, also with Reduce Motion. While another app is in front, the globe draws once a second.

## Checks

- `cargo test --locked -p globe --lib live::reveal` covers the pace of the words, the life of the waiting row, that nothing jumps when text replaces the globe, which files light up, what must not move, and that no frames are drawn once everything rests.
- `cargo test --locked -p globe-core --test recordings --test codex` covers the files that a tool call names.
- `scripts/film.sh .verify/globe/film` draws a scripted turn with this repository's graph and saves pictures. Look at them after any change here, because tests cannot see glyphs. Good times to ask for are `200,1200,2800,2900,3200,3400,4000,4500`.
- `scripts/perf.sh globe_wait` prints the cost of one frame of the spin and of the words.
- Judge the motion itself in the real window with a real agent.

The selectors are `waiting` for the row and `working` for its words.
