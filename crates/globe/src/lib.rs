//! globe, an app for running and supervising coding agents.

// Fixtures write plain files. See `clippy.toml`.
#![cfg_attr(test, allow(clippy::disallowed_methods))]

mod accounts;
mod chat;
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
    // A linked engine wakes the window from a thread the test scheduler does
    // not know.
    #[cfg(test)]
    if std::env::var_os("GLOBE_TEST_LINKED").is_some() {
        cx.background_executor().allow_parking();
    }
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

/// Claims the data folder for this window and says where its agents run.
/// Returns true instead when a window of the folder is open already.
fn begin() -> (Startup, bool) {
    let preferences = spaces::Settings::path();
    let data = preferences.as_deref().and_then(std::path::Path::parent);
    if let Some(data) = data {
        globe_host::crash::log_to(data);
    }
    let claim = match data.map(shell::Claim::take) {
        // A second window reads and saves nothing.
        Some(Ok(None)) => return (Startup::begin(None), true),
        Some(Ok(claim)) => claim,
        // A folder that can't be locked can't be saved to either.
        Some(Err(_)) | None => None,
    };
    let data = data.map(std::path::Path::to_owned);
    let program = std::env::current_exe().ok();
    let build = globe_host::build_id();
    let host = data.zip(program).map(|(data, program)| shell::At {
        data,
        build,
        program: Some(program),
    });
    let startup = match host.zip(claim) {
        Some((host, claim)) => Startup::linked(preferences, host, Some(claim)),
        None => Startup::begin(preferences),
    };
    (startup, false)
}

/// Closes the window in good order when another program asks Globe to end, such as
/// `kill`, Control-C in `cargo run` or a Linux desktop that logs out. Left alone,
/// these signals end the process at once, as a crash does. Agents at work go on,
/// unless the host gets the signal too.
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
    let (startup, already_open) = begin();
    gpui_platform::application().run(move |cx: &mut App| {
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
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(10.), px(15.))),
                }),
                window_background: WindowBackgroundAppearance::Blurred,
                ..Default::default()
            },
            move |window, cx| {
                report_launch(started, window);
                let shell = cx.new(|cx| Shell::new(startup, window, cx));
                if already_open {
                    let told = window.prompt(
                        PromptLevel::Info,
                        "Globe is already open",
                        Some("Use the window that is open. This one closes."),
                        &["OK"],
                        cx,
                    );
                    cx.spawn(async move |cx| {
                        let _ = told.await;
                        cx.update(|cx| cx.quit());
                    })
                    .detach();
                }
                cx.new(|cx| gpui_component::Root::new(shell, window, cx))
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
