# Project spaces

Use **+ Project** to add a folder. Horizontal trackpad scrolling and the bottom controls switch spaces. Open **Settings → Appearance** to change the two colors and dither. The sidebar graph expands when clicked. In the expanded graph, two-finger scrolling rotates the globe, and a flick starts a coast. Click to brake. Swipe in the sidebar to switch spaces.

## Verification

- `cargo test shell::` exercises the picker, theme controls, graph navigation and swipe routing. `cargo test spaces::` checks gesture momentum and the local settings file.
- `cargo test graph::` checks rotation, momentum, braking, hover and file arrivals. `cargo test index::` checks the supported file links. On a Mac, compare a fast diagonal flick to a slow pan, then hold still before lifting. Check that a new gesture catches the spinning globe and that Reduce Motion disables the coast.
- `scripts/screenshot.sh "$PWD/.verify/globe/spaces.png"` captures the window. A capture while the background scan is starting may still show “Reading files…”.
- For a live check, use a temporary folder with two local modules. Add an import and a third file, verify that the counts change, then remove the temporary file. Headless shell tests use simulated folder selection and do not touch the owner's saved settings.

Selectors include `open-folder`, `settings`, `prev-space`, `next-space`, `space-0` and friends, `graph-preview`, `graph` and `back`.
