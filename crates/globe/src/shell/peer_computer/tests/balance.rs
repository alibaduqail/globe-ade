//! A new thread on the computer on screen or on a computer bound to it. The
//! bound computer is another pair of test channels. No host, network or
//! profile other than a fresh temporary folder.

use super::super::{UNKNOWN, balance::Saved};
use super::*;
use globe_engine::engine::cli::balance::{Member, Preference, Settings};
use globe_protocol::SpaceId;
use std::{cell::RefCell, os::unix::fs::DirBuilderExt, path::Path};

/// The far end of a bound computer's channel.
struct Far {
    hears: Receiver<String>,
    sends: Sender<String>,
}

impl Far {
    fn push(&self, w: &mut VisualTestContext, frame: Value) {
        serde_json::from_value::<HostMessage>(frame.clone()).expect("valid host frame");
        self.sends
            .try_send(frame.to_string())
            .expect("live channel");
        w.run_until_parked();
    }

    /// Signs in and lists one space with an idle computer. Returns the watch id.
    fn greet(&self, w: &mut VisualTestContext) -> Value {
        assert!(self.hears.is_empty());
        self.push(w, fixture(DIRECTORY, "hello"));
        let watch = take(&self.hears, "watch_threads");
        self.push(
            w,
            json!({"type":"list","watch":watch["id"],"threads":[],"spaces":[{"id":"space-a",
                "name":"planes","symbol":"P","colors":["#ffaf8c","#bba6ff"],
                "model":{"provider":"codex","id":"gpt-codex"}}]}),
        );
        watch["id"].clone()
    }
}

fn line() -> (Carrier, Far) {
    let (outgoing, hears) = async_channel::bounded(12);
    let (sends, incoming) = async_channel::bounded(1);
    let carrier = Carrier {
        outgoing,
        incoming,
        activity: None,
    };
    (carrier, Far { hears, sends })
}

fn with_attic() -> Status {
    let mut status = membership();
    let mut attic = status.devices[1].clone();
    attic.id = "attic".into();
    attic.name = "attic".into();
    attic.kind = Kind::Computer;
    status.devices.push(attic);
    status.entries = 3;
    status
}

fn profile(folder: &Path) -> PathBuf {
    let data = folder.join("profile");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&data)
        .unwrap();
    data
}

fn member(device: &str, space: &str) -> Member {
    Member {
        device: device.into(),
        space: space.into(),
        label: format!("{device} · {space}"),
    }
}

fn started(desk: &Desk) -> Option<String> {
    desk.peer.read_with(desk.w, |peer, _| {
        peer.started.as_ref().map(|s| s.to_string())
    })
}

fn notice(desk: &Desk) -> Option<String> {
    desk.peer.read_with(desk.w, |peer, _| {
        peer.launch
            .as_ref()
            .and_then(|l| l.notice.as_ref())
            .map(|s| s.to_string())
    })
}

fn write(desk: &mut Desk, text: &str) {
    desk.w.simulate_input(text);
    desk.w.run_until_parked();
}

#[gpui::test]
fn without_balancing_a_new_thread_starts_here_and_no_other_computer_is_read(
    cx: &mut TestAppContext,
) {
    let mut desk = Desk::connect(cx, with_attic(), nowhere(), true);
    desk.click("peer-row-0");
    desk.click("peer-new-thread");
    assert!(desk.w.debug_bounds("peer-host-0").is_none());
    write(&mut desk, "Sketch a glider");
    desk.click("peer-start");
    let sent = desk.take("start_thread");
    assert_eq!(sent["space"], "space-1");
    assert_eq!(sent["text"], "Sketch a glider");
    assert_eq!(
        sent["settings"]["model"],
        fixture(DIRECTORY, "list")["spaces"][0]["model"]
    );
    assert_eq!(sent["settings"]["permissions"], "manual");
    desk.push(json!({"type":"reply","id":sent["id"],
        "result":{"kind":"thread_started","thread":"thread-9"}}));
    assert_eq!(started(&desk).as_deref(), Some("Started on studio."));
    assert!(desk.peer.read_with(desk.w, |peer, _| peer.launch.is_none()));
}

#[gpui::test]
fn a_settings_file_globe_cannot_read_leaves_balancing_off_and_untouched(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let data = profile(folder.path());
    let file = data.join("load-balancing.json");
    std::fs::write(&file, "{\"enabled\":true").unwrap();
    let dial = Dial {
        data,
        open: Rc::new(|_: &str| -> Carrier { panic!("a damaged file binds nothing") }),
    };
    let mut desk = Desk::connect(cx, with_attic(), dial, true);
    desk.click("peer-row-0");
    desk.click("peer-new-thread");
    assert!(desk.w.debug_bounds("peer-balance").is_none());
    write(&mut desk, "Sketch a glider");
    desk.click("peer-start");
    assert_eq!(desk.take("start_thread")["space"], "space-1");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{\"enabled\":true");
}

#[gpui::test]
fn balancing_starts_on_the_previewed_or_picked_computer_and_never_retries_elsewhere(
    cx: &mut TestAppContext,
) {
    let folder = tempfile::tempdir().unwrap();
    let data = profile(folder.path());
    let mut settings = Settings {
        enabled: true,
        ..Settings::default()
    };
    assert!(settings.bind(member("studio", "space-1"), None));
    let group = settings.groups[0].id.clone();
    assert!(settings.bind(member("attic", "space-a"), Some(&group)));
    settings.save(&data, &Settings::default()).unwrap();
    let (channels, mut ends): (Vec<_>, Vec<_>) = (0..3).map(|_| line()).unzip();
    let channels = RefCell::new(channels);
    let dial = Dial {
        data: data.clone(),
        open: Rc::new(move |id: &str| {
            assert_eq!(id, "attic");
            channels.borrow_mut().remove(0)
        }),
    };
    let mut desk = Desk::connect(cx, with_attic(), dial, true);
    desk.click("peer-row-0");

    // The user's pick outranks the idle computer that the preview recommends.
    desk.click("peer-new-thread");
    let attic = ends.remove(0);
    attic.greet(desk.w);
    assert!(desk.w.debug_bounds("peer-host-0").is_some());
    assert!(desk.w.debug_bounds("peer-host-1").is_some());
    write(&mut desk, "Sketch a glider");
    desk.click("peer-host-use-1");
    desk.click("peer-start");
    let sent = desk.take("start_thread");
    assert_eq!(sent["space"], "space-1");
    assert!(attic.hears.is_empty());
    desk.push(json!({"type":"reply","id":sent["id"],
        "result":{"kind":"thread_started","thread":"thread-9"}}));
    assert_eq!(started(&desk).as_deref(), Some("Started on studio."));

    // Without a pick, the bound computer with fewer running threads takes it.
    desk.click("peer-new-thread");
    let attic = ends.remove(0);
    attic.greet(desk.w);
    write(&mut desk, "Fold a dart");
    desk.click("peer-start");
    let sent = take(&attic.hears, "start_thread");
    assert_eq!(sent["space"], "space-a");
    assert_eq!(sent["text"], "Fold a dart");
    assert_eq!(
        sent["settings"]["model"],
        json!({"provider":"codex","id":"gpt-codex"})
    );
    assert_eq!(sent["settings"]["permissions"], "manual");
    assert!(desk.hears.is_empty());
    attic.push(
        desk.w,
        json!({"type":"reply","id":sent["id"],"result":{"kind":"thread_started","thread":"t-2"}}),
    );
    assert_eq!(
        started(&desk).as_deref(),
        Some("Started on attic. Open that computer from Devices to follow it.")
    );

    // A channel that closes before the reply leaves the result unknown, and
    // nothing goes to the computer on screen instead.
    desk.click("peer-new-thread");
    let attic = ends.remove(0);
    attic.greet(desk.w);
    write(&mut desk, "Fold another");
    desk.click("peer-start");
    take(&attic.hears, "start_thread");
    drop(attic);
    desk.w.run_until_parked();
    assert_eq!(notice(&desk).as_deref(), Some(UNKNOWN));
    assert!(desk.hears.is_empty());
    desk.click("peer-start");
    assert!(desk.hears.is_empty());

    // Preferences and the switch are saved where the engine reads them.
    desk.click("peer-host-preference-1");
    assert_eq!(
        Settings::read(&data).unwrap().computer("attic"),
        Preference::Last
    );
    desk.click("peer-balance");
    assert!(!Settings::read(&data).unwrap().enabled);
    desk.click("peer-start");
    assert_eq!(desk.take("start_thread")["space"], "space-1");
}

fn bound_dial(data: &Path, count: usize) -> (Dial, Vec<Far>) {
    let (channels, ends): (Vec<_>, Vec<_>) = (0..count).map(|_| line()).unzip();
    let channels = RefCell::new(channels);
    let dial = Dial {
        data: data.to_owned(),
        open: Rc::new(move |id: &str| {
            assert_eq!(id, "attic");
            channels.borrow_mut().remove(0)
        }),
    };
    (dial, ends)
}

fn bound_settings(data: &Path) -> Settings {
    let mut settings = Settings {
        enabled: true,
        ..Settings::default()
    };
    assert!(settings.bind(member("studio", "space-1"), None));
    let group = settings.groups[0].id.clone();
    assert!(settings.bind(member("attic", "space-a"), Some(&group)));
    settings.save(data, &Settings::default()).unwrap();
    settings
}

#[gpui::test]
fn pending_start_resolves_as_unknown_when_probe_is_revoked_or_offline(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let data = profile(folder.path());
    bound_settings(&data);
    let (dial, mut ends) = bound_dial(&data, 3);
    let mut desk = Desk::connect(cx, with_attic(), dial, true);
    desk.click("peer-row-0");

    for variant in ["removed", "offline", "removing"] {
        desk.click("peer-new-thread");
        let attic = ends.remove(0);
        attic.greet(desk.w);
        write(&mut desk, "Hold this draft");
        desk.click("peer-start");
        take(&attic.hears, "start_thread");
        let mut status = with_attic();
        match variant {
            "removed" => {
                status.devices.retain(|d| d.id != "attic");
                status.entries = 2;
            }
            "offline" => {
                let d = status.devices.iter_mut().find(|d| d.id == "attic").unwrap();
                d.online = false;
                d.connected = false;
            }
            "removing" => {
                let d = status.devices.iter_mut().find(|d| d.id == "attic").unwrap();
                d.removing = true;
            }
            _ => unreachable!(),
        }
        desk.peer
            .update(desk.w, |peer, cx| peer.report(&status, cx));
        desk.w.run_until_parked();
        assert_eq!(notice(&desk).as_deref(), Some(UNKNOWN), "{variant}");
        desk.peer.read_with(desk.w, |peer, cx| {
            let launch = peer.launch.as_ref().expect("launch");
            assert!(launch.pending.is_none(), "{variant}");
            assert_eq!(launch.choice.as_deref(), Some("attic"), "{variant}");
            assert!(launch.unconfirmed.contains("attic"), "{variant}");
            assert_eq!(
                launch.draft.read(cx).value(),
                "Hold this draft",
                "{variant}"
            );
        });
        assert!(desk.hears.is_empty(), "{variant}");
        desk.click("peer-start");
        assert!(desk.hears.is_empty(), "{variant}");
        // Cancel now resolves instead of trapping the user.
        desk.click("peer-launch-cancel");
        assert_eq!(
            notice(&desk).as_deref(),
            Some("Go back again to discard this message."),
            "{variant}"
        );
        desk.click("peer-launch-cancel");
        assert!(desk.peer.read_with(desk.w, |peer, _| peer.launch.is_none()));
        // Restore full membership before the next variant.
        desk.peer
            .update(desk.w, |peer, cx| peer.report(&with_attic(), cx));
        desk.w.run_until_parked();
    }
}

#[gpui::test]
fn pending_start_resolves_as_unknown_on_protocol_reach_close(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let data = profile(folder.path());
    bound_settings(&data);
    let (dial, mut ends) = bound_dial(&data, 1);
    let mut desk = Desk::connect(cx, with_attic(), dial, true);
    desk.click("peer-row-0");
    desk.click("peer-new-thread");
    let attic = ends.remove(0);
    attic.greet(desk.w);
    write(&mut desk, "Draft survives protocol close");
    desk.click("peer-start");
    take(&attic.hears, "start_thread");
    attic.push(
        desk.w,
        json!({"type":"error","error":{"code":"device_removed","message":"Removed."}}),
    );
    assert_eq!(notice(&desk).as_deref(), Some(UNKNOWN));
    desk.peer.read_with(desk.w, |peer, cx| {
        let launch = peer.launch.as_ref().expect("launch");
        assert!(launch.pending.is_none());
        assert_eq!(launch.choice.as_deref(), Some("attic"));
        assert!(launch.unconfirmed.contains("attic"));
        assert_eq!(
            launch.draft.read(cx).value(),
            "Draft survives protocol close"
        );
    });
    assert!(desk.hears.is_empty());
    desk.click("peer-launch-cancel");
    assert_eq!(
        notice(&desk).as_deref(),
        Some("Go back again to discard this message.")
    );
}

#[gpui::test]
fn local_outcome_unknown_blocks_duplicate_start_until_resolved(cx: &mut TestAppContext) {
    let mut desk = Desk::connect(cx, with_attic(), nowhere(), true);
    desk.click("peer-row-0");
    desk.click("peer-new-thread");
    write(&mut desk, "Local start");
    desk.click("peer-start");
    let sent = desk.take("start_thread");
    desk.push(json!({"type":"reply","id":sent["id"],
        "error":{"code":"outcome_unknown","message":"Unknown."}}));
    assert_eq!(notice(&desk).as_deref(), Some(UNKNOWN));
    desk.click("peer-start");
    assert!(desk.hears.is_empty());
    desk.click("peer-launch-copy");
    assert_eq!(
        desk.w
            .read_from_clipboard()
            .and_then(|c| c.text())
            .as_deref(),
        Some("Local start")
    );
    desk.click("peer-launch-resolve");
    desk.click("peer-start");
    let retry = desk.take("start_thread");
    assert_ne!(retry["id"], sent["id"]);
    desk.push(json!({"type":"reply","id":retry["id"],
        "result":{"kind":"thread_started","thread":"thread-local"}}));
}

#[gpui::test]
fn bound_outcome_unknown_blocks_duplicate_start_until_resolved(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let data = profile(folder.path());
    bound_settings(&data);
    let (dial, mut ends) = bound_dial(&data, 1);
    let mut desk = Desk::connect(cx, with_attic(), dial, true);
    desk.click("peer-row-0");
    desk.click("peer-new-thread");
    let attic = ends.remove(0);
    attic.greet(desk.w);
    write(&mut desk, "Remote start");
    desk.click("peer-start");
    let sent = take(&attic.hears, "start_thread");
    attic.push(
        desk.w,
        json!({"type":"reply","id":sent["id"],
            "error":{"code":"outcome_unknown","message":"Unknown."}}),
    );
    assert_eq!(notice(&desk).as_deref(), Some(UNKNOWN));
    assert_eq!(
        desk.peer.read_with(desk.w, |peer, _| peer
            .launch
            .as_ref()
            .unwrap()
            .choice
            .clone()),
        Some("attic".to_owned())
    );
    desk.click("peer-start");
    assert!(attic.hears.is_empty());
    assert!(desk.hears.is_empty());
    desk.click("peer-launch-resolve");
    desk.click("peer-start");
    let retry = take(&attic.hears, "start_thread");
    assert_ne!(retry["id"], sent["id"]);
}

#[gpui::test]
fn archiving_a_thread_on_a_bound_computer_updates_its_load(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let data = profile(folder.path());
    bound_settings(&data);
    let (dial, mut ends) = bound_dial(&data, 1);
    let mut desk = Desk::connect(cx, with_attic(), dial, true);
    desk.click("peer-row-0");
    desk.click("peer-new-thread");
    let attic = ends.remove(0);
    let watch = attic.greet(desk.w);
    let attic_status = |desk: &Desk| {
        desk.peer.read_with(desk.w, |peer, _| {
            peer.plan()
                .expect("plan")
                .rows()
                .iter()
                .find(|row| row.host == "attic")
                .expect("attic row")
                .status()
        })
    };
    assert_eq!(attic_status(&desk), "0 running · Normal");
    attic.push(
        desk.w,
        json!({"type":"put_thread","watch":watch,"thread":{
            "id":"t-busy","space":"space-a","title":"Busy","state":"running",
            "pinned":false,"settled":false,"archived":false,"unread":false,
            "needs_attention":false,"active_ms":1}}),
    );
    assert_eq!(attic_status(&desk), "1 running · Normal");
    attic.push(
        desk.w,
        json!({"type":"put_thread","watch":watch,"thread":{
            "id":"t-busy","space":"space-a","title":"Busy","state":"running",
            "pinned":false,"settled":false,"archived":true,"unread":false,
            "needs_attention":false,"active_ms":2}}),
    );
    assert_eq!(attic_status(&desk), "0 running · Normal");
}

#[gpui::test]
fn external_opt_out_and_concurrent_edit_reload_instead_of_damaging(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let data = profile(folder.path());
    let initial = bound_settings(&data);
    let (dial, mut ends) = bound_dial(&data, 1);
    let mut desk = Desk::connect(cx, with_attic(), dial, true);
    desk.click("peer-row-0");

    // External opt-out before opening New thread is observed without dialing attic.
    let mut opted_out = initial.clone();
    opted_out.enabled = false;
    opted_out.save(&data, &initial).unwrap();
    desk.click("peer-new-thread");
    assert!(desk.w.debug_bounds("peer-host-0").is_none());
    assert!(ends.len() == 1);
    desk.click("peer-launch-cancel");

    // Re-enable before opening New thread, then mutate externally while panel is open.
    initial.save(&data, &opted_out).unwrap();
    desk.click("peer-new-thread");
    let attic = ends.remove(0);
    attic.greet(desk.w);
    let mut external = initial.clone();
    external.set_computer("attic", Preference::Prefer);
    external.save(&data, &initial).unwrap();
    desk.click("peer-host-preference-0");
    assert_eq!(
        notice(&desk).as_deref(),
        Some("Load balancing settings changed in another window. Loaded the saved choices.")
    );
    assert!(desk.w.debug_bounds("peer-balance").is_some());
    assert_eq!(
        Settings::read(&data).unwrap().computer("attic"),
        Preference::Prefer
    );
}

#[gpui::test]
fn save_failure_keeps_picked_host_and_never_switches_silently(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let data = profile(folder.path());
    bound_settings(&data);
    let (dial, mut ends) = bound_dial(&data, 1);
    let mut desk = Desk::connect(cx, with_attic(), dial, true);
    desk.click("peer-row-0");
    desk.click("peer-new-thread");
    let attic = ends.remove(0);
    attic.greet(desk.w);
    write(&mut desk, "Stay on attic");
    desk.click("peer-host-use-0");
    // Corrupt file on disk so the next save fails without AlreadyExists.
    std::fs::write(data.join("load-balancing.json"), "{bad").unwrap();
    desk.click("peer-host-preference-0");
    assert_eq!(
        desk.peer.read_with(desk.w, |peer, _| peer
            .launch
            .as_ref()
            .unwrap()
            .choice
            .clone()),
        Some("attic".to_owned())
    );
    assert!(
        notice(&desk)
            .as_deref()
            .is_some_and(|s| s.contains("won’t switch"))
    );
    desk.click("peer-start");
    assert!(desk.hears.is_empty());
    assert!(attic.hears.is_empty());
    // Explicit fallback to local computer works.
    desk.click("peer-host-local");
    desk.click("peer-start");
    assert_eq!(desk.take("start_thread")["space"], "space-1");
}

#[gpui::test]
fn long_space_name_binds_with_clamped_label(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let data = profile(folder.path());
    let dial = Dial {
        data: data.clone(),
        open: Rc::new(|_: &str| -> Carrier { panic!("no group members elsewhere") }),
    };
    let mut desk = Desk::connect(cx, with_attic(), dial, true);
    desk.peer.update(desk.w, |peer, _| {
        let space = peer
            .spaces
            .get_mut(&SpaceId::try_from("space-1".to_owned()).unwrap())
            .unwrap();
        space.name = "x".repeat(250);
    });
    desk.click("peer-row-0");
    desk.click("peer-new-thread");
    desk.click("peer-balance");
    desk.click("peer-bind");
    let saved = Settings::read(&data).unwrap();
    assert_eq!(saved.groups.len(), 1);
    assert_eq!(saved.groups[0].members[0].label.chars().count(), 200);
}

#[gpui::test]
fn settings_loading_blocks_start_and_hides_controls(cx: &mut TestAppContext) {
    let mut desk = Desk::connect(cx, with_attic(), nowhere(), true);
    desk.click("peer-row-0");
    desk.click("peer-new-thread");
    write(&mut desk, "Wait for settings");
    desk.peer.update(desk.w, |peer, cx| {
        peer.saved = Saved::Loading;
        cx.notify();
    });
    desk.w.run_until_parked();
    assert!(desk.w.debug_bounds("peer-balance").is_none());
    assert!(desk.w.debug_bounds("peer-host-0").is_none());
    desk.click("peer-start");
    assert!(desk.hears.is_empty());
}
