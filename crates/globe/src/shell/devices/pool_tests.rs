//! The pool as the owner uses it in the Devices panel.
use crate::shell::{
    Panel,
    devices::simlock::tests::Fake,
    tests::{click, setup},
};
use gpui::{TestAppContext, VisualTestContext, px, size};
use std::time::Duration;

fn press(view: &mut VisualTestContext, id: &'static str) {
    click(view, id);
    view.run_until_parked();
}

#[gpui::test]
fn only_presses_reach_the_pool_and_a_lease_is_returned_when_globe_quits(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("fixture");
    let project = dir.path().join("project");
    std::fs::create_dir(&project).expect("project");
    let fake = Fake::new();
    cx.executor().allow_parking();
    let (shell, view) = setup(cx);
    view.simulate_resize(size(px(1180.), px(1400.)));
    view.update(|window, cx| {
        cx.set_reduce_motion(true);
        shell.update(cx, |s, cx| {
            s.preferences = Some(dir.path().join("spaces.json"));
            s.open_folders(vec![project], window, cx);
            s.open_panel(Panel::Devices, window, cx);
            s.devices.pool.fixture = Some(fake.client.clone());
        });
    });
    view.run_until_parked();
    assert_eq!(fake.calls(), "", "opening the panel asks nothing");

    press(view, "device-pool-find");
    assert_eq!(fake.count("agent "), 0, "listing leases nothing");
    press(view, "device-pool-lease-0");
    assert_eq!(fake.count("agent open"), 1);

    press(view, "device-pool-shot-0");
    assert!(view.debug_bounds("device-pool-attach").is_some());

    view.executor().advance_clock(Duration::from_secs(121));
    view.run_until_parked();
    assert_eq!(fake.count("/renew"), 1);

    // The lease outlives the panel, and its screenshot does not.
    view.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.close_settings(window, cx);
            s.open_panel(Panel::Devices, window, cx);
        })
    });
    view.run_until_parked();
    assert!(view.debug_bounds("device-pool-return-0").is_some());
    assert!(view.debug_bounds("device-pool-attach").is_none());

    press(view, "device-pool-return-0");
    assert_eq!(fake.count("agent close"), 1);
    assert!(view.debug_bounds("device-pool-return-0").is_none());

    press(view, "device-pool-lease-0");
    view.update(|_, cx| shell.update(cx, |s, cx| s.shutdown(cx)));
    assert_eq!(fake.count("--request DELETE"), 1);
}

#[gpui::test]
fn a_lease_ends_after_an_hour(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("fixture");
    let project = dir.path().join("project");
    std::fs::create_dir(&project).expect("project");
    let fake = Fake::new();
    cx.executor().allow_parking();
    let (shell, view) = setup(cx);
    view.simulate_resize(size(px(1180.), px(1400.)));
    view.update(|window, cx| {
        cx.set_reduce_motion(true);
        shell.update(cx, |s, cx| {
            s.preferences = Some(dir.path().join("spaces.json"));
            s.open_folders(vec![project], window, cx);
            s.open_panel(Panel::Devices, window, cx);
            s.devices.pool.fixture = Some(fake.client.clone());
        });
    });
    view.run_until_parked();
    press(view, "device-pool-find");
    press(view, "device-pool-lease-0");
    for _ in 0..30 {
        view.executor().advance_clock(Duration::from_secs(120));
        view.run_until_parked();
    }
    assert_eq!(fake.count("/renew"), 29);
    assert_eq!(fake.count("agent close"), 1);
    assert!(view.debug_bounds("device-pool-return-0").is_none());
}

#[gpui::test]
fn a_lease_simlock_ended_at_renewal_takes_its_screenshot_with_it(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("fixture");
    let project = dir.path().join("project");
    std::fs::create_dir(&project).expect("project");
    let fake = Fake::new();
    cx.executor().allow_parking();
    let (shell, view) = setup(cx);
    view.simulate_resize(size(px(1180.), px(1400.)));
    view.update(|window, cx| {
        cx.set_reduce_motion(true);
        shell.update(cx, |s, cx| {
            s.preferences = Some(dir.path().join("spaces.json"));
            s.open_folders(vec![project], window, cx);
            s.open_panel(Panel::Devices, window, cx);
            s.devices.pool.fixture = Some(fake.client.clone());
        });
    });
    view.run_until_parked();
    press(view, "device-pool-find");
    press(view, "device-pool-lease-0");
    press(view, "device-pool-shot-0");
    assert!(view.debug_bounds("device-pool-attach").is_some());

    fake.set("code-POST", "404");
    view.executor().advance_clock(Duration::from_secs(121));
    view.run_until_parked();
    assert_eq!(fake.count("/renew"), 1);
    assert!(view.debug_bounds("device-pool-return-0").is_none());
    let shot = view.update(|_, cx| {
        let session = shell.read(cx).devices.session.as_ref();
        session.is_some_and(|session| session.pool_shot.is_some())
    });
    assert!(
        !shot,
        "the screenshot of a device Globe no longer holds is freed"
    );
    let message = view.update(|_, cx| shell.read(cx).devices.pool.message);
    assert_eq!(message, Some(Ok("Simlock ended a pool lease.")));
    assert_eq!(fake.count("agent close"), 0, "nothing to return");
}
