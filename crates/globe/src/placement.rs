//! Where the window opens: where it was, if that place still exists.
use gpui::{App, Bounds, DisplayId, Pixels, Size, Window, WindowBounds, point, px, size};
use serde::{Deserialize, Serialize};

const USUAL: Size<Pixels> = size(px(1320.), px(840.));
/// Half of a small laptop's screen, beside a dock, is about this wide.
pub(crate) const LEAST: Size<Pixels> = size(px(640.), px(480.));
/// What a panel takes from a screen that doesn't report one.
const PANEL: Pixels = px(72.);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Placement {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    maximized: bool,
    fullscreen: bool,
    /// The screen it was on, which keeps this id across restarts.
    screen: Option<String>,
}

/// A screen, and the part of it that a window can use.
struct Screen {
    id: DisplayId,
    name: Option<String>,
    room: Bounds<Pixels>,
    main: bool,
}

impl Placement {
    /// Where the window is now.
    pub fn of(window: &Window, cx: &App) -> Self {
        let bounds = window.window_bounds();
        let (maximized, fullscreen) = match bounds {
            WindowBounds::Windowed(_) => (false, false),
            WindowBounds::Maximized(_) => (true, false),
            WindowBounds::Fullscreen(_) => (false, true),
        };
        let bounds = bounds.get_bounds();
        let screen = window.display(cx).and_then(|screen| screen.uuid().ok());
        Self {
            x: bounds.origin.x.into(),
            y: bounds.origin.y.into(),
            width: bounds.size.width.into(),
            height: bounds.size.height.into(),
            maximized,
            fullscreen,
            screen: screen.map(|id| id.to_string()),
        }
    }
}

/// The place and the screen for the first window.
pub(crate) fn choose(saved: Option<&Placement>, cx: &App) -> (WindowBounds, Option<DisplayId>) {
    let main = cx.primary_display().map(|screen| screen.id());
    let screens: Vec<_> = cx
        .displays()
        .into_iter()
        .map(|screen| {
            let (all, mut room) = (screen.bounds(), screen.visible_bounds());
            if cfg!(target_os = "linux") && all == room {
                room.size.height -= PANEL;
            }
            Screen {
                id: screen.id(),
                name: screen.uuid().ok().map(|id| id.to_string()),
                room,
                main: Some(screen.id()) == main,
            }
        })
        .collect();
    fit(saved, &screens)
}

fn fit(saved: Option<&Placement>, screens: &[Screen]) -> (WindowBounds, Option<DisplayId>) {
    let before = saved.filter(|saved| {
        [saved.x, saved.y, saved.width, saved.height]
            .iter()
            .all(|number| number.is_finite())
    });
    let same = before.and_then(|saved| {
        let on = |screen: &&Screen| screen.name.is_some() && screen.name == saved.screen;
        screens.iter().find(on)
    });
    // Wayland doesn't say which screen is the main one, or which one it will use.
    let screen = same
        .or_else(|| screens.iter().find(|screen| screen.main))
        .or_else(|| {
            let height = |screen: &&Screen| f32::from(screen.room.size.height);
            screens
                .iter()
                .min_by(|a, b| height(a).total_cmp(&height(b)))
        });
    let wanted = before.map_or(USUAL, |saved| size(px(saved.width), px(saved.height)));
    let Some(screen) = screen else {
        return (
            WindowBounds::Windowed(Bounds::new(point(px(0.), px(0.)), wanted.max(&LEAST))),
            None,
        );
    };
    let room = screen.room;
    let fitted = wanted.max(&LEAST).min(&room.size);
    let bounds = match before.filter(|_| same.is_some()) {
        Some(saved) => {
            let end = room.bottom_right() - point(fitted.width, fitted.height);
            let origin = point(px(saved.x), px(saved.y));
            Bounds::new(origin.min(&end).max(&room.origin), fitted)
        }
        None => Bounds::centered_at(room.center(), fitted),
    };
    let bounds = match before {
        Some(saved) if saved.fullscreen => WindowBounds::Fullscreen(bounds),
        Some(saved) if saved.maximized => WindowBounds::Maximized(bounds),
        _ => WindowBounds::Windowed(bounds),
    };
    (bounds, Some(screen.id))
}

#[cfg(test)]
mod tests {
    use super::{LEAST, Placement, Screen, USUAL, fit};
    use gpui::{Bounds, DisplayId, WindowBounds, point, px, size};

    fn screen(id: u64, width: f32, height: f32, main: bool) -> Screen {
        Screen {
            id: DisplayId::new(id),
            name: Some(format!("screen {id}")),
            room: Bounds::new(point(px(0.), px(30.)), size(px(width), px(height))),
            main,
        }
    }

    fn saved(x: f32, y: f32, width: f32, height: f32) -> Placement {
        Placement {
            x,
            y,
            width,
            height,
            screen: Some("screen 2".into()),
            ..Default::default()
        }
    }

    #[test]
    fn the_window_returns_to_its_place_and_screen() {
        let screens = [screen(1, 1440., 870., true), screen(2, 2560., 1400., false)];
        let before = saved(900., 200., 1500., 1000.);
        let (bounds, on) = fit(Some(&before), &screens);
        let place = Bounds::new(point(px(900.), px(200.)), size(px(1500.), px(1000.)));
        assert_eq!(bounds, WindowBounds::Windowed(place));
        assert_eq!(on, Some(DisplayId::new(2)));
        let full = Placement {
            fullscreen: true,
            ..before
        };
        assert_eq!(
            fit(Some(&full), &screens).0,
            WindowBounds::Fullscreen(place)
        );
    }

    #[test]
    fn a_place_that_is_gone_moves_onto_a_screen() {
        // The second screen was unplugged.
        let only = [screen(1, 1440., 870., true)];
        let (bounds, on) = fit(Some(&saved(900., 200., 1500., 1000.)), &only);
        assert_eq!(bounds.get_bounds(), only[0].room);
        assert_eq!(on, Some(DisplayId::new(1)));
        // It got smaller.
        let small = [screen(2, 1366., 700., true)];
        let (bounds, _) = fit(Some(&saved(1200., 600., 800., 500.)), &small);
        let bounds = bounds.get_bounds();
        assert_eq!(bounds.size, size(px(800.), px(500.)));
        assert_eq!(bounds.bottom_right(), small[0].room.bottom_right());
        // The title bar never ends up above the screen.
        let (bounds, _) = fit(Some(&saved(-900., -400., 800., 500.)), &small);
        assert_eq!(bounds.get_bounds().origin, small[0].room.origin);
    }

    #[test]
    fn the_first_window_fits_a_small_screen_without_a_main_one() {
        let screens = [
            screen(1, 2560., 1400., false),
            screen(2, 1366., 696., false),
        ];
        let (bounds, _) = fit(None, &screens);
        assert_eq!(bounds.get_bounds().size, size(USUAL.width, px(696.)));
        let (bounds, on) = fit(None, &[]);
        assert_eq!(bounds.get_bounds().size, USUAL);
        assert_eq!(on, None);
        let (bounds, _) = fit(Some(&saved(0., 0., 20., f32::NAN)), &screens[..1]);
        assert_eq!(bounds.get_bounds().size, USUAL);
        let (bounds, _) = fit(Some(&saved(0., 0., 20., 20.)), &screens[..1]);
        assert_eq!(bounds.get_bounds().size, LEAST);
    }
}
