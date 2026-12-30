//! globe, an app for running and supervising coding agents.

// Fixtures write plain files. See `clippy.toml`.
#![cfg_attr(test, allow(clippy::disallowed_methods))]

mod accounts;
mod chat;
mod cli;
mod collaboration;
pub(crate) mod diagnostics;
mod diff_find;
mod discovery;
mod document;
mod effort;
mod environment;
mod explorer;
mod files;
mod flow;
mod fonts;
mod github;
mod glyph;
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
mod open;
mod palette;
mod pictures;
mod placement;
mod plan;
mod press;
mod readable;
mod review;
mod runner;
mod search;
mod shell;
mod spaces;
mod split;
mod split_diff;
mod terminal;
mod text_size;
mod theme;
mod ui;
mod usage;
mod work;

use globe_engine::{archive, history, saved_file};
use gpui::{prelude::*, *};
use shell::{Shell, Startup};
use signal_hook::{
    consts::{SIGINT, SIGTERM},
    iterator::Signals,
    low_level,
};

/// A Linux desktop finds the launcher and icon of a window by this name. It is
/// also the bundle identifier on macOS.
const APP_ID: &str = "app.globe-ade.globe";

fn initialize(cx: &mut App) {
    // A linked engine wakes the window from a thread the test scheduler does
    // not know.
    #[cfg(test)]
    if std::env::var_os("GLOBE_TEST_LINKED").is_some() {
        cx.background_executor().allow_parking();
    }
    if cfg!(target_os = "linux") {
        fonts::add_missing(cx);
    }
    // Notifications on Linux carry this name.
    cx.set_app_identity(APP_ID, "Globe ADE");
    gpui_component::init(cx);
    gpui_component::Theme::change(gpui_component::ThemeMode::Dark, None, cx);
    ui::look_again();
    // The library's black menus stand out against the rest of Globe.
    gpui_component::Theme::update(cx, |theme| {
        theme.colors.popover = ui::FLOATING.into();
        // Behind code. Its own grey is warmer than the card.
        theme.colors.muted = ui::RAISED.into();
        // Its own grey for the headings of a table can hardly be read.
        theme.colors.table_head_foreground = ui::MUTED.into();
        // Its own is as white as the text around a link.
        theme.colors.link = ui::LINK.into();
        theme.colors.link_hover = ui::STRONG.into();
    });
    live::colour_code(cx);
    models::initialize(cx);
    usage::locate(cx);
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
        // As when it is on a disk that can't be read.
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
    let startup = match host {
        // Also without the claim, if the threads have a host. A second engine over
        // them would start a second agent in the same thread.
        Some(host) if claim.is_some() || globe_host::taken(&host.data) => {
            Startup::linked(preferences, host, claim)
        }
        _ => Startup::begin(preferences),
    };
    (startup, false)
}

/// Closes the window in good order when another program asks Globe to end, such as
/// `kill`, Control-C in `cargo run` or a Linux desktop that logs out. Left alone,
/// these signals end the process at once, as a crash does. Agents at work go on,
/// unless the host gets the signal too.
fn quit_on_signals(cx: &App) {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let Ok(mut signals) = Signals::new([SIGINT, SIGTERM]) else {
        return;
    };
    let (ask, asked) = async_channel::bounded(1);
    let pending = Arc::new(AtomicBool::new(false));
    let again = pending.clone();
    std::thread::spawn(move || {
        for signal in signals.forever() {
            if again.swap(true, Ordering::Relaxed) {
                // Quitting got stuck, and whoever asks means it.
                let _ = low_level::emulate_default_handler(signal);
            }
            let _ = ask.try_send(());
        }
    });
    cx.spawn(async move |cx| {
        while asked.recv().await.is_ok() {
            cx.update(shell::close_all);
            // A responsive window can decline to quit while an edit is unsaved.
            pending.store(false, Ordering::Relaxed);
        }
    })
    .detach();
}

/// Whether the window goes through X11 on a Wayland desktop. GNOME draws its own
/// title bar for an X11 window and none for a Wayland one. Other desktops draw
/// one for both, and on a scaled screen X11 can look blurred.
#[cfg(any(target_os = "linux", test))]
fn wants_x11(variable: impl Fn(&str) -> Option<String>) -> bool {
    let gnome = |desktop: String| {
        let mut names = desktop.split(':');
        names.any(|name| name.eq_ignore_ascii_case("gnome"))
    };
    variable("XDG_CURRENT_DESKTOP").is_some_and(gnome)
        && variable("DISPLAY").is_some_and(|display| !display.is_empty())
        && variable("GPUI_HEADLESS").is_none()
}

/// Run the requested native command or start the desktop app.
pub fn run() -> std::process::ExitCode {
    cli::run()
}

fn desktop(thread: Option<String>, mut launch: cli::Launch) {
    let started = std::time::Instant::now();
    let (mut startup, already_open) = begin();
    let initial_prompt = launch.prompt_link.take();
    #[cfg(target_os = "linux")]
    let initial_pages = std::mem::take(&mut launch.pages);
    startup.set_launch(launch);
    let resumes = startup.resumes();
    #[cfg(target_os = "linux")]
    let app = if wants_x11(|name| std::env::var(name).ok()) {
        gpui_platform::linux(WindowingModes::X11)
    } else {
        gpui_platform::application()
    };
    #[cfg(not(target_os = "linux"))]
    let app = gpui_platform::application();
    enum Open {
        Prompt(String),
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        Pages(Vec<String>),
    }
    let (offer, links) = async_channel::bounded(8);
    if let Some(link) = initial_prompt {
        let _ = offer.try_send(Open::Prompt(link));
    }
    #[cfg(target_os = "linux")]
    if !initial_pages.is_empty() {
        let _ = offer.try_send(Open::Pages(initial_pages));
    }
    app.on_open_urls(move |urls| {
        if let Some(link) = urls.iter().find(|url| shell::prompt_links::recognizes(url)) {
            let _ = offer.try_send(Open::Prompt(link.to_owned()));
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            let pages: Vec<_> = urls
                .into_iter()
                .filter(|url| {
                    !shell::prompt_links::recognizes(url) && Shell::accepts_browser_url(url)
                })
                .take(8)
                .collect();
            if !pages.is_empty() {
                let _ = offer.try_send(Open::Pages(pages));
            }
        }
    });
    app.run(move |cx: &mut App| {
        initialize(cx);
        shell::expect_click(thread, resumes, cx);
        quit_on_signals(cx);
        let (bounds, display_id) = placement::choose(startup.placement(), cx);
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(bounds),
                display_id,
                window_min_size: Some(placement::LEAST),
                titlebar: Some(TitlebarOptions {
                    title: Some("Globe ADE".into()),
                    appears_transparent: cfg!(target_os = "macos"),
                    traffic_light_position: Some(point(px(10.), px(15.))),
                }),
                window_decorations: Some(WindowDecorations::Server),
                window_background: WindowBackgroundAppearance::Blurred,
                app_id: Some(APP_ID.into()),
                ..Default::default()
            },
            move |window, cx| {
                let main = window.window_handle().window_id();
                cx.on_window_closed(move |cx, closed| {
                    if closed == main {
                        cx.quit();
                    }
                })
                .detach();
                report_launch(started, window);
                let shell = cx.new(|cx| Shell::new(startup, window, cx));
                if !already_open {
                    let recipient = shell.downgrade();
                    window
                        .spawn(cx, async move |cx| {
                            while let Ok(link) = links.recv().await {
                                if recipient
                                    .update_in(cx, |shell, window, cx| {
                                        cx.activate(true);
                                        window.activate_window();
                                        match link {
                                            Open::Prompt(text) => {
                                                shell.open_prompt_link(&text, window, cx)
                                            }
                                            #[cfg(any(target_os = "macos", target_os = "linux"))]
                                            Open::Pages(urls) => {
                                                shell.open_browser_urls(urls, window, cx)
                                            }
                                        }
                                    })
                                    .is_err()
                                {
                                    break;
                                }
                            }
                        })
                        .detach();
                }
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
        );
        cx.spawn(async move |_| {
            if let Err(error) = opened.await {
                eprintln!("Globe couldn’t open a window: {error:#}");
                if cfg!(target_os = "linux") {
                    eprintln!(
                        "Check that you are signed in to a desktop, and that a graphics driver \
                         with Vulkan is installed, such as mesa-vulkan-drivers."
                    );
                }
                // Nothing is open that could be lost.
                std::process::exit(1);
            }
        })
        .detach();
        cx.activate(true);
    });
}

#[cfg(test)]
mod tests {
    use super::{APP_ID, wants_x11};

    #[test]
    fn only_gnome_on_wayland_gets_an_x11_window() {
        let on = |desktop: &str, display: &str| {
            let set = [("XDG_CURRENT_DESKTOP", desktop), ("DISPLAY", display)];
            wants_x11(|name| {
                let found = set
                    .iter()
                    .find(|(key, value)| *key == name && *value != "unset");
                found.map(|(_, value)| (*value).to_owned())
            })
        };
        assert!(on("GNOME", ":0") && on("ubuntu:GNOME", ":1"));
        for (desktop, display) in [
            ("KDE", ":0"),
            ("sway", ":0"),
            ("unset", ":0"),
            ("GNOME", ""),
            ("GNOME", "unset"),
        ] {
            assert!(!on(desktop, display), "{desktop} {display}");
        }
    }

    #[test]
    fn the_launcher_the_bundle_and_the_window_share_one_name() {
        let launcher = include_str!("../../../assets/linux/app.globe-ade.globe.desktop");
        for key in ["Icon", "StartupWMClass"] {
            assert!(launcher.contains(&format!("\n{key}={APP_ID}\n")), "{key}");
        }
        for script in [
            include_str!("../../../assets/linux/install.sh"),
            include_str!("../../../scripts/bundle.sh"),
            include_str!("../../../scripts/package.sh"),
        ] {
            assert!(script.contains(APP_ID));
        }
    }
}
