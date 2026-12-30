//! Tells the user about a thread while no window is open. A window tells them by
//! itself.
//!
//! A notification shows on a locked screen, so it holds a thread's title, its
//! project and one fixed word. What was asked or said stays out.

use globe_engine::engine::{Engine, ListChange, Listed, Space};
use std::{
    collections::HashMap,
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

/// What the system shows.
#[derive(Debug, PartialEq)]
pub(crate) struct Notification {
    /// The thread it is about. A newer one about the same thread replaces it.
    pub thread: String,
    pub title: String,
    pub body: String,
}

/// The spaces and threads as they were when they last changed.
#[derive(Default)]
struct Seen {
    spaces: HashMap<String, String>,
    threads: HashMap<String, Listed>,
}

impl Seen {
    fn space(&mut self, space: &Space) {
        self.spaces.insert(space.id(), space.name.clone());
    }

    /// Takes in a change, and returns what there is to say about it.
    fn hear(&mut self, change: ListChange) -> Option<Notification> {
        match change {
            ListChange::Space(space) => self.space(&space),
            ListChange::SpaceRemoved(id) => drop(self.spaces.remove(&id)),
            ListChange::ThreadRemoved(id) => drop(self.threads.remove(&id)),
            ListChange::Thread(now) => {
                let now = *now;
                let before = self.threads.insert(now.id.clone(), now.clone())?;
                let alert = now.summary.alert(&before.summary)?;
                let project = self.spaces.get(&now.space).map_or("", String::as_str);
                return Some(Notification {
                    title: now.summary.title.into_owned(),
                    body: format!("{} · {project}", alert.label()),
                    thread: now.id,
                });
            }
        }
        None
    }
}

/// Follows the threads, and shows what is worth it while no window is open and
/// `wanted` is set.
pub(crate) fn follow(
    engine: Engine,
    wanted: Arc<AtomicBool>,
    show: impl Fn(Notification) + Send + 'static,
    changed: impl Fn() + Send + 'static,
) -> io::Result<()> {
    let follow = thread::Builder::new().name("notifications".into());
    follow.spawn(move || {
        // A watch that falls behind ends. The next one starts from how things are.
        loop {
            let watch = engine.watch_threads();
            let mut seen = Seen::default();
            watch.spaces.iter().for_each(|space| seen.space(space));
            let threads = watch.threads.into_iter();
            seen.threads = threads.map(|t| (t.id.clone(), t)).collect();
            changed();
            while let Ok(change) = watch.changes.recv_blocking() {
                changed();
                let news = seen.hear(change);
                if let Some(news) = news
                    && wanted.load(Ordering::Relaxed)
                    && !engine.has_window()
                {
                    show(news);
                }
            }
        }
    })?;
    Ok(())
}

/// Shows it. `clicked` runs when the user clicks it. On a Mac it never does: the
/// system starts Globe, which hears of the click by itself.
#[cfg(target_os = "macos")]
pub(crate) fn show(news: Notification, _clicked: impl FnOnce(String) + Send + 'static) {
    use block2::RcBlock;
    use objc2::{rc::autoreleasepool, runtime::Bool};
    use objc2_foundation::{NSError, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNMutableNotificationContent, UNNotificationRequest,
    };
    let Some(center) = center() else {
        return;
    };
    autoreleasepool(|_| {
        // The system asks the user the first time, and never again.
        center.requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
            &RcBlock::new(|_: Bool, _: *mut NSError| {}),
        );
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&news.title));
        content.setBody(&NSString::from_str(&news.body));
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(&news.thread),
            &content,
            None,
        );
        center.addNotificationRequest_withCompletionHandler(&request, None);
    });
}

/// Takes away what still shows, for a user who is back.
#[cfg(target_os = "macos")]
pub(crate) fn clear() {
    if let Some(center) = center() {
        center.removeAllDeliveredNotifications();
    }
}

/// The system's service. It ends a program that is in no app bundle, such as one
/// that `cargo run` starts.
#[cfg(target_os = "macos")]
fn center() -> Option<objc2::rc::Retained<objc2_user_notifications::UNUserNotificationCenter>> {
    objc2_foundation::NSBundle::mainBundle().bundleIdentifier()?;
    Some(objc2_user_notifications::UNUserNotificationCenter::currentNotificationCenter())
}

/// Shows it. `clicked` runs when the user clicks it.
#[cfg(not(target_os = "macos"))]
pub(crate) fn show(news: Notification, clicked: impl FnOnce(String) + Send + 'static) {
    // It blocks until the notification is gone, which can take for ever.
    let shown = thread::Builder::new().name("notification".into());
    let _ = shown.spawn(move || {
        let shown = notify_rust::Notification::new()
            .appname("Globe ADE")
            .summary(&news.title)
            .body(&news.body)
            .action("default", "default")
            .show();
        if let Ok(shown) = shown {
            shown.wait_for_action(|action| {
                if action == "default" {
                    clicked(news.thread);
                }
            });
        }
    });
}

/// Linux lets nobody take back a notification whose click it waits for. It goes
/// away as the desktop likes.
#[cfg(not(target_os = "macos"))]
pub(crate) fn clear() {}

#[cfg(all(test, target_os = "linux"))]
#[test]
#[ignore = "scripts/check-linux-notification.sh supplies a private desktop"]
fn default_action_routes_the_thread_once() -> Result<(), Box<dyn std::error::Error>> {
    use std::{env, sync::mpsc, time::Duration};

    // Never send to the user's desktop when someone runs all ignored tests.
    let bus = env::var("GLOBE_TEST_NOTIFICATION_BUS")?;
    assert!(!bus.is_empty());
    assert_eq!(env::var("DBUS_SESSION_BUS_ADDRESS")?, bus);

    const THREAD: &str = "c11e1069-ab09-4b00-bbe8-127cce87cd0f";
    let news = Notification {
        thread: THREAD.into(),
        title: "Check the build".into(),
        body: "Done · Test project".into(),
    };
    let (clicked, opened) = mpsc::sync_channel(1);
    show(news, move |thread| {
        let _ = clicked.send(thread);
    });
    assert_eq!(opened.recv_timeout(Duration::from_secs(10))?, THREAD);
    assert_eq!(
        opened.recv_timeout(Duration::from_secs(2)),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
    Ok(())
}
