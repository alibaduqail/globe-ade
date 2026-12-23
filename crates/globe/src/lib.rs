//! globe, an app for running and supervising coding agents.

mod accounts;
mod archive;
mod chat;
mod discovery;
mod effort;
mod environment;
mod example;
mod explorer;
mod files;
mod flow;
mod github;
mod graph;
mod groups;
mod history;
mod icon;
mod index;
mod live;
mod logo;
mod migration;
mod model_picker;
mod models;
mod palette;
mod review;
mod runner;
mod shell;
mod spaces;
mod split;
mod terminal;
mod theme;
mod transcript;

use gpui::{prelude::*, *};
use shell::Shell;

fn initialize(cx: &mut App) {
    gpui_component::init(cx);
    gpui_component::Theme::change(gpui_component::ThemeMode::Dark, None, cx);
    cx.set_global(theme::Accent::default());
    models::initialize(cx);
}

fn root(window: &mut Window, cx: &mut Context<gpui_component::Root>) -> gpui_component::Root {
    let shell = cx.new(|cx| Shell::new(window, cx));
    gpui_component::Root::new(shell, window, cx)
}

/// Starts the app and blocks until it quits.
pub fn run() {
    gpui_platform::application().run(|cx: &mut App| {
        initialize(cx);
        shell::register_menu(cx);
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        let bounds = Bounds::centered(None, size(px(1320.), px(840.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(720.), px(500.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("globe".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(10.), px(15.))),
                }),
                window_background: WindowBackgroundAppearance::Blurred,
                ..Default::default()
            },
            |window, cx| cx.new(|cx| root(window, cx)),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
