# Window frame

The window has a tinted, translucent sidebar beside a rounded dark content card. It opens on an example transcript. Closing the example shows the app name and version.

## Sub-features

- The sidebar keeps a fixed width of 264 points.
- The card takes all remaining width and keeps an 8 point inset from the top, right and bottom edges.
- The title bar is transparent, with the traffic lights over the sidebar.

## How to get to it (user POV)

Start the app. It is the first thing shown.

## Driving it with headless tests and screenshots

- Selectors: `sidebar`, `card`.
- Layout: `cargo test the_card_takes_the_width_the_sidebar_leaves` checks both at 720 and 1,320 points wide.
- Appearance: `scripts/screenshot.sh "$PWD/.verify/globe/window-frame.png"`, then look for the gradient sidebar, the rounded card and the example conversation.

## Gotchas

- The sidebar's translucency shows whatever is behind the window, so two screenshots will not match pixel for pixel.
- The window cannot be made narrower than 720 points.
