//! globe, an app for running and supervising coding agents.

// Fixtures write plain files. See `clippy.toml`.
#![cfg_attr(test, allow(clippy::disallowed_methods))]

mod accounts;
mod chat;
mod crash;
mod discovery;
mod effort;
mod environment;
mod explorer;
mod files;
mod flow;
mod github;
mod graph;
mod groups;
mod icon;
mod index;
mod live;
mod logo;
mod migration;
mod model_picker;
mod models;
mod motion;
mod palette;
mod press;
mod readable;
mod review;
mod runner;
mod shell;
mod spaces;
mod split;
mod terminal;
mod theme;
mod work;

use globe_engine::{archive, history, saved_file};
use gpui::{prelude::*, *};
use shell::{Shell, Startup};
use signal_hook::{
    consts::{SIGINT, SIGTERM},
    iterator::Signals,
    low_level,
};

fn initialize(cx: &mut App) {
    gpui_component::init(cx);
    gpui_component::Theme::change(gpui_component::ThemeMode::Dark, None, cx);
    // The library's black menus stand out against the rest of Globe.
    gpui_component::Theme::update(cx, |theme| {
        theme.colors.popover = rgb(0x18171d).into();
    });
    cx.set_global(theme::Accent::default());
    models::initialize(cx);
    // Last, because the later binding wins and gpui-component binds shortcuts too.
    shell::register_menu(cx);
}

#[cfg(test)]
fn root(window: &mut Window, cx: &mut Context<gpui_component::Root>) -> gpui_component::Root {
    let shell = cx.new(|cx| Shell::open(None, window, cx));
    gpui_component::Root::new(shell, window, cx)
}

/// With `GLOBE_PERF_LAUNCH` set, prints the time to the first frame, then quits.
fn report_launch(started: std::time::Instant, window: &Window) {
    if std::env::var_os("GLOBE_PERF_LAUNCH").is_none() {
        return;
    }
    println!("PERF launch_window_ms={}", started.elapsed().as_millis());
    // The second callback runs once the first frame has been presented.
    window.on_next_frame(move |window, _| {
        window.on_next_frame(move |_, cx| {
            println!("PERF launch_frame_ms={}", started.elapsed().as_millis());
            cx.quit();
        });
        window.refresh();
    });
}

/// Quits as the menu does when another program asks Globe to end, such as
/// `kill`, Control-C in `cargo run` or a Linux desktop that logs out. Left alone,
/// these signals end the process at once, and its agents run on.
fn quit_on_signals(cx: &App) {
    let Ok(mut signals) = Signals::new([SIGINT, SIGTERM]) else {
        return;
    };
    let (ask, asked) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let mut again = false;
        for signal in signals.forever() {
            if again {
                // Quitting got stuck, and whoever asks means it.
                let _ = low_level::emulate_default_handler(signal);
            }
            again = true;
            let _ = ask.try_send(());
        }
    });
    cx.spawn(async move |cx| {
        if asked.recv().await.is_ok() {
            cx.update(|cx| cx.quit());
        }
    })
    .detach();
}

/// Starts the app and blocks until it quits.
pub fn run() {
    let started = std::time::Instant::now();
    let preferences = spaces::Settings::path();
    if let Some(folder) = preferences.as_deref().and_then(std::path::Path::parent) {
        crash::log_to(folder);
    }
    let startup = Startup::begin(preferences);
    // GNOME supplies its standard title bar to XWayland windows. Native Wayland
    // can require client decorations even when we request server decorations.
    #[cfg(target_os = "linux")]
    let app = if std::env::var_os("DISPLAY").is_some_and(|display| !display.is_empty())
        && std::env::var_os("GPUI_HEADLESS").is_none()
    {
        gpui_platform::linux(WindowingModes::X11)
    } else {
        gpui_platform::application()
    };
    #[cfg(not(target_os = "linux"))]
    let app = gpui_platform::application();
    app.run(move |cx: &mut App| {
        initialize(cx);
        quit_on_signals(cx);
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        let bounds = Bounds::centered(None, size(px(1320.), px(840.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(720.), px(500.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("globe".into()),
                    appears_transparent: cfg!(target_os = "macos"),
                    traffic_light_position: Some(point(px(10.), px(15.))),
                }),
                window_decorations: Some(WindowDecorations::Server),
                window_background: WindowBackgroundAppearance::Blurred,
                ..Default::default()
            },
            move |window, cx| {
                report_launch(started, window);
                let shell = cx.new(|cx| Shell::new(startup, window, cx));
                cx.new(|cx| gpui_component::Root::new(shell, window, cx))
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
