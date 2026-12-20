# Window frame

The window has a tinted, translucent sidebar beside a rounded dark content card. It opens on the latest unarchived thread or a new conversation. Closing the example returns to the selected thread.

## Sub-features

- The sidebar keeps a fixed width of 264 points.
- The card takes all remaining width and keeps an 8 point inset from the top, right and bottom edges.
- The title bar is transparent, with the traffic lights over the sidebar.
- Double-click the title bar to zoom the window. Double-click again to restore its size.

## How to get to it (user POV)

Start the app. It is the first thing shown.

## Driving it with headless tests and screenshots

- Selectors: `sidebar`, `card`.
- Layout: `cargo test the_card_takes_the_width_the_sidebar_leaves` checks both at 720 and 1,320 points wide.
- Run `scripts/screenshot.sh "$PWD/.verify/globe/window-frame.png"` and check the gradient sidebar, rounded card and composer.
- Run `cargo test single_clicks_and_navigation_do_not_zoom_the_window` to check navigation. Test zoom and restore in the native window. GPUI's headless window cannot zoom.

## Gotchas

- The sidebar's translucency shows whatever is behind the window, so two screenshots will not match pixel for pixel.
- The window cannot be made narrower than 720 points.
