use super::{Panel, service::Service};
use crate::{
    shell::tests::{click, first_run::launch},
    spaces::{Project, Settings},
    theme::Theme,
};
use globe_testing::script;
use gpui::{TestAppContext, px, size};

#[gpui::test]
fn a_running_chat_can_only_see_the_single_photo_the_user_reviews(cx: &mut TestAppContext) {
    use crate::{chat::tests::wait_for, shell::tests::setup};
    use globe_engine::engine::cli::devices::{Action, Owner, Request};
    use serde_json::json;

    let dir = tempfile::tempdir().expect("fixture");
    let project = dir.path().join("project");
    std::fs::create_dir(&project).expect("project");
    let provider = dir.path().join("provider");
    let init = json!({"type":"system","subtype":"init","session_id":"fixture",
        "cwd":project,"model":"claude-haiku-5-5","tools":[]});
    script(
        &provider,
        &format!(
            "#!/bin/sh\nIFS= read -r line\nprintf '%s\\n' '{init}'\nn=0\nwhile [ \"$n\" -lt 128 ] && IFS= read -r line; do n=$((n+1)); done\n"
        ),
    );
    let adb = dir.path().join("adb");
    let image = dir.path().join("photo.png");
    let calls = dir.path().join("calls");
    image::DynamicImage::new_rgb8(180, 320)
        .save(&image)
        .expect("png");
    script(
        &adb,
        &format!(
            r#"#!/bin/sh
printf '%s\n' "$*" >> '{}'
case "$*" in
"devices -l") printf 'List of devices attached\nemulator-5554 device model:Demo\nemulator-5556 device model:Other\n';;
"-s emulator-5554 exec-out screencap -p") cat '{}';;
*) exit 1;;
esac
"#,
            calls.display(),
            image.display()
        ),
    );
    cx.executor().allow_parking();
    let (shell, view) = setup(cx);
    view.simulate_resize(size(px(1180.), px(1020.)));
    view.update(|window, cx| {
        cx.set_reduce_motion(true);
        shell.update(cx, |s, cx| {
            s.preferences = Some(dir.path().join("spaces.json"));
            s.open_folders(vec![project], window, cx);
        });
    });
    view.run_until_parked();
    let chat = view.read(|cx| {
        let s = shell.read(cx);
        let space = &s.spaces[s.active];
        space.threads[space.selected].clone()
    });
    view.simulate_input("Inspect demo");
    view.update(|w, cx| chat.update(cx, |chat, cx| chat.submit_to(provider, w, cx)));
    let owner = |v: &gpui::VisualTestContext| {
        v.read(|cx| {
            shell
                .read(cx)
                .engine
                .thread(chat.read(cx).id())?
                .read(Owner::current)
        })
    };
    wait_for(view, "local device requester", |v| owner(v).is_some());
    let owner = owner(view).expect("active");
    let ask = |view: &mut gpui::VisualTestContext, id: &str, action: Action| {
        view.update(|window, cx| {
            shell.update(cx, |s, cx| {
                s.request_device(
                    id.to_owned(),
                    owner.thread.clone(),
                    Request {
                        owner: owner.clone(),
                        action,
                    },
                    window,
                    cx,
                );
            })
        });
        view.run_until_parked();
    };
    let shot = || {
        Action::Screenshot(
            serde_json::from_value(json!({"deviceId":"emulator-5554"})).expect("request"),
        )
    };
    let press = |view: &mut gpui::VisualTestContext, id| {
        click(view, id);
        view.run_until_parked();
    };
    view.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.request_device(
                "other-turn".into(),
                owner.thread.clone(),
                Request {
                    owner: Owner {
                        turn: owner.turn + 1,
                        ..owner.clone()
                    },
                    action: Action::List,
                },
                window,
                cx,
            );
            assert!(s.devices.session.is_none());
        });
    });
    ask(view, "before-open", shot());
    assert!(view.read(|cx| shell.read(cx).devices.session.is_none()));
    ask(view, "inventory", Action::List);
    assert!(!calls.exists());
    view.update(|_, cx| {
        shell.update(cx, |s, _| {
            s.devices.session.as_mut().expect("panel").service = Some(Service::scripted(adb));
        })
    });
    press(view, "device-request-scan");
    assert_eq!(
        std::fs::read_to_string(&calls).expect("scan"),
        "devices -l\n"
    );
    press(view, "device-request-share-list");
    ask(view, "no-choice", shot());
    assert!(view.debug_bounds("device-request-capture").is_none());
    ask(
        view,
        "open",
        Action::Open(serde_json::from_value(json!({"deviceId":"emulator-5554"})).expect("open")),
    );
    assert!(view.debug_bounds("device-request-open-1").is_none());
    press(view, "device-request-open-0");
    ask(view, "review", shot());
    ask(view, "competing-request", Action::List);
    assert!(view.debug_bounds("device-request-scan").is_none());
    assert!(view.debug_bounds("device-request-share").is_none());
    assert_eq!(
        std::fs::read_to_string(&calls).expect("opening never captures"),
        "devices -l\n"
    );
    press(view, "device-request-capture");
    assert!(view.debug_bounds("device-screen").is_some());
    assert!(view.debug_bounds("device-attach").is_none());
    assert!(view.debug_bounds("device-copy").is_none());
    press(view, "device-request-decline");
    assert!(view.debug_bounds("device-screen").is_none());
    ask(view, "share", shot());
    view.update(|_, cx| shell.update(cx, |s, cx| s.cancel_device_request("review", cx)));
    press(view, "device-request-capture");
    press(view, "device-request-share");
    assert!(view.debug_bounds("device-screen").is_none());
    ask(view, "new-photo", shot());
    assert!(view.debug_bounds("device-request-share").is_none());
    view.executor()
        .advance_clock(std::time::Duration::from_secs(271));
    view.run_until_parked();
    assert!(view.debug_bounds("device-request-capture").is_none());
    ask(
        view,
        "close",
        Action::Close(serde_json::from_value(json!({})).expect("close")),
    );
    press(view, "device-request-close");
    ask(view, "closed", shot());
    assert!(view.debug_bounds("device-request-capture").is_none());
    assert_eq!(
        std::fs::read_to_string(&calls).expect("approved shots only"),
        "devices -l\ndevices -l\n-s emulator-5554 exec-out screencap -p\ndevices -l\n-s emulator-5554 exec-out screencap -p\n"
    );
    ask(
        view,
        "choose",
        Action::Open(serde_json::from_value(json!({})).expect("open")),
    );
    assert!(view.debug_bounds("device-request-open-1").is_some());
    press(view, "device-request-open-0");
    ask(view, "will-switch", shot());
    assert!(view.debug_bounds("device-request-capture").is_some());
    view.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.close_settings(window, cx);
            s.new_thread(window, cx);
            s.accept_device("will-switch", None, window, cx);
        });
    });
    ask(view, "inactive", Action::List);
    assert!(view.read(|cx| shell.read(cx).devices.session.is_none()));
    assert_eq!(
        std::fs::read_to_string(&calls)
            .expect("calls")
            .lines()
            .count(),
        5
    );
    view.update(|_, cx| shell.update(cx, |s, cx| s.shutdown(cx)));
}

#[gpui::test]
fn device_preview_requires_a_click_and_closing_discards_the_session(cx: &mut TestAppContext) {
    let scratch = tempfile::tempdir().expect("fixture");
    let adb = scratch.path().join("adb");
    let screen = scratch.path().join("screen.png");
    let log = scratch.path().join("calls");
    image::DynamicImage::new_rgb8(180, 320)
        .save(&screen)
        .expect("fixture image");
    script(
        &adb,
        &format!(
            r#"#!/bin/sh
printf '%s\n' "$*" >> '{}'
case "$*" in
"devices -l") printf 'List of devices attached\nemulator-5554 device model:Test_Phone\n';;
"-s emulator-5554 exec-out screencap -p") cat '{}';;
"-s emulator-5554 shell input tap 90 160") :;;
*) exit 1;;
esac
"#,
            log.display(),
            screen.display()
        ),
    );
    let root = scratch.path().join("Project");
    std::fs::create_dir(&root).expect("project");
    let file = scratch.path().join("spaces.json");
    Settings {
        projects: vec![Project {
            root: root.canonicalize().expect("root"),
            theme: Theme::for_space(0),
            profile: Default::default(),
            last_thread: None,
            groups: Default::default(),
            snoozed: Default::default(),
            used_ms: 0,
            instructions: None,
        }],
        ..Default::default()
    }
    .save(&file)
    .expect("settings");
    cx.update(crate::initialize);
    let (shell, w) = launch(cx, file);
    w.simulate_resize(size(px(1180.), px(1100.)));
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.open_panel(Panel::Devices, window, cx);
            s.devices.session.as_mut().expect("local project").service =
                Some(Service::scripted(adb.clone()));
        })
    });
    w.run_until_parked();
    assert!(!log.exists());
    click(w, "device-scan");
    w.run_until_parked();
    assert_eq!(std::fs::read_to_string(&log).expect("scan"), "devices -l\n");
    assert!(w.debug_bounds("device-screen").is_none());
    click(w, "select-device-0");
    w.run_until_parked();
    assert_eq!(
        std::fs::read_to_string(&log).expect("select"),
        "devices -l\n"
    );
    click(w, "device-preview");
    w.run_until_parked();
    assert!(w.debug_bounds("device-screen").is_some());
    let before = std::fs::read_to_string(&log).expect("capture");
    assert_eq!(
        before,
        "devices -l\n-s emulator-5554 exec-out screencap -p\n"
    );
    click(w, "device-screen");
    w.run_until_parked();
    let after_tap = std::fs::read_to_string(&log).expect("tap");
    assert_eq!(
        after_tap,
        format!(
            "{before}-s emulator-5554 shell input tap 90 160\n-s emulator-5554 exec-out screencap -p\n"
        )
    );
    click(w, "device-copy");
    w.run_until_parked();
    let copied = w.read_from_clipboard().expect("screenshot");
    let [gpui::ClipboardEntry::Image(image)] = copied.entries() else {
        panic!("expected only an image")
    };
    assert_eq!(image.bytes(), std::fs::read(&screen).expect("fixture"));
    click(w, "device-attach");
    w.run_until_parked();
    w.read(|cx| {
        let s = shell.read(cx);
        assert!(s.devices.session.is_none());
        let space = &s.spaces[s.active];
        let chat = space.threads[space.selected].read(cx);
        assert_eq!(
            chat.stash_draft(cx).expect("unsent draft").pictures.len(),
            1
        );
        assert_eq!(s.engine.working(), 0);
    });
    assert_eq!(std::fs::read_to_string(&log).expect("closed"), after_tap);
    w.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.open_panel(Panel::Devices, window, cx);
            s.devices.session.as_mut().expect("local project").service =
                Some(Service::scripted(adb));
        })
    });
    w.run_until_parked();
    click(w, "device-scan");
    w.run_until_parked();
    assert!(
        w.debug_bounds("device-preview").is_some(),
        "remembers the chosen target"
    );
    assert!(
        w.debug_bounds("device-screen").is_none(),
        "a scan cannot restart capture"
    );
    click(w, "device-live");
    w.run_until_parked();
    assert!(w.debug_bounds("device-screen").is_some());
    let last = std::fs::read_to_string(&log).expect("live");
    w.update(|window, cx| shell.update(cx, |s, cx| s.close_settings(window, cx)));
    w.executor()
        .advance_clock(std::time::Duration::from_secs(3));
    w.run_until_parked();
    assert_eq!(std::fs::read_to_string(log).expect("last"), last);
}
