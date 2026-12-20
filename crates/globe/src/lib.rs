//! globe, an app for running and supervising coding agents.

mod shell;

use gpui::{prelude::*, *};
use shell::Shell;

/// Starts the app and blocks until it quits.
pub fn run() {
    gpui_platform::application().run(|cx: &mut App| {
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        let bounds = Bounds::centered(None, size(px(1320.), px(840.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(720.), px(500.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("globe".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(15.), px(15.))),
                }),
                window_background: WindowBackgroundAppearance::Blurred,
                ..Default::default()
            },
            |_, cx| cx.new(|_| Shell),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
