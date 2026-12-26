# Window frame

The window has a tinted, translucent sidebar beside a rounded dark content card. It opens on the latest thread that isn’t settled or a new conversation.

## Sub-features

- Drag the sidebar's right edge to resize it. It starts at 264 points and fits between 220 and 480 points. The card keeps at least 448 points of width.
- Click the sidebar button beside the gear or press **⌘S** to hide or show the sidebar. Globe remembers both visibility and width across launches.
- With the sidebar hidden, move the pointer to the left edge below the title bar. The sidebar slides over the card and leaves shortly after the pointer does. An open list, menu or drag keeps it out. With Reduce Motion it appears at once. Try it in a full-screen window too.
- With the sidebar hidden, the card fills the window below the 44-point title bar. **Settings** still opens with its navigation visible.
- The striped icon and **globe** stay centered as a group. Their size and spacing stay fixed while you resize the sidebar. Below 264 points only the icon fits beside the three buttons. Both follow the active space's theme. The Dock icon keeps its own palette.
- With the sidebar hidden, a small button counts the threads that need you and goes to the next one.
- Double-click the title bar to zoom the window. Double-click again to restore its size.

## How to get to it (user POV)

Start the app. It is the first thing shown.

## Driving it with headless tests and screenshots

- Use the selectors `sidebar`, `sidebar-handle`, `toggle-sidebar`, `graph-toggle`, `peek-edge`, `peek`, `globe-brand`, `globe-symbol`, `globe-wordmark`, `settings` and `card`.
- Run `cargo test --locked -p globe --lib sidebar` to check resizing, collapse, focus and Settings access.
- Switch between spaces with different colors while the sidebar is hidden. Check the title bar tint, then press **⌘S** to restore the previous width.
- Run `scripts/screenshot.sh "$PWD/.verify/globe/window-frame.png"` and check the gradient sidebar, rounded card and composer.
- Run `cargo test single_clicks_and_navigation_do_not_zoom_the_window` to check navigation. Test zoom and restore in the native window. GPUI's headless window cannot zoom.

## Gotchas

- The sidebar's translucency shows whatever is behind the window, so two screenshots will not match pixel for pixel.
- The window cannot be made smaller than 640 by 480 points.
- Globe saves the size, the place, the screen, and whether the window was maximized or in full screen, and opens it inside a screen that is there. `cargo test -p globe --lib placement` covers the choice.
