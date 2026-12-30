use super::*;
use globe_testing::script;

const IOS_ID: &str = "B9EBC42A-710A-4189-B202-140E3106E290";

#[test]
fn discovery_covers_simulators_avds_and_adb_access_without_probing_a_screen() {
    let scratch = tempfile::tempdir().expect("scratch");
    let xcrun = scratch.path().join("xcrun");
    let adb = scratch.path().join("adb");
    let emulator = scratch.path().join("emulator");
    script(
        &xcrun,
        &format!(
            r#"#!/bin/sh
[ "$*" = "simctl list devices available --json" ] || exit 1
echo '{{"devices":{{"com.apple.CoreSimulator.SimRuntime.iOS-18-2":[{{"name":"iPhone 16","udid":"{IOS_ID}","state":"Booted","isAvailable":true}},{{"name":"Old","udid":"{IOS_ID}","state":"Shutdown","isAvailable":false}}],"com.apple.CoreSimulator.SimRuntime.tvOS-18-2":[{{"name":"TV","udid":"{IOS_ID}","state":"Booted","isAvailable":true}}]}}}}'
"#
        ),
    );
    script(
        &adb,
        r#"#!/bin/sh
case "$*" in
"devices -l") printf 'List of devices attached\nemulator-5554 device product:sdk model:Pixel_9 transport_id:1\nA45XZ unauthorized usb:1\n10.0.0.1:3333 offline\n--bad device\n' ;;
"-s emulator-5554 emu avd name") printf 'Pixel_9_API_35\nOK\n';;
*) exit 1;;
esac
"#,
    );
    script(
        &emulator,
        r#"#!/bin/sh
[ "$*" = "-list-avds" ] || exit 1
printf '%s\n' Pixel_9_API_35 Tablet_API_34 '-wipe-data'
"#,
    );
    let sdk = Service {
        xcrun: Some(xcrun),
        adb: Some(adb),
        emulator: Some(emulator),
    };
    let list = sdk.discover(&AtomicBool::new(false));
    assert!(list.issues.is_empty(), "{:?}", list.issues);
    let has = |device, state| {
        list.targets
            .iter()
            .any(|t| t.device == device && t.state == state)
    };
    assert!(has(Device::Simulator(IOS_ID.into()), State::Running));
    assert!(has(Device::Android("emulator-5554".into()), State::Running));
    assert!(has(Device::Android("A45XZ".into()), State::Unauthorized));
    assert!(has(Device::Android("10.0.0.1:3333".into()), State::Offline));
    assert!(has(Device::Avd("Tablet_API_34".into()), State::Stopped));
    assert_eq!(list.targets.len(), 5);
    let android = list
        .targets
        .iter()
        .find(|t| t.device == Device::Android("emulator-5554".into()))
        .expect("Android");
    assert_eq!(android.name, "Pixel 9");
    assert_eq!(android.avd_name.as_deref(), Some("Pixel_9_API_35"));
    assert_eq!(android.display_name(), "Pixel 9 · emulator-5554");
    let ios = list
        .targets
        .iter()
        .find(|t| t.device == Device::Simulator(IOS_ID.into()))
        .expect("iOS");
    assert_eq!(ios.name, "iPhone 16");
    assert_eq!(ios.version, "iOS 18.2");
    assert_eq!(ios.display_name(), "iPhone 16 · iOS 18.2");
}

#[test]
fn preview_only_uses_the_named_device_and_rejects_non_images() {
    let scratch = tempfile::tempdir().expect("scratch");
    let png = scratch.path().join("sample.png");
    image::DynamicImage::new_rgb8(192, 1800)
        .save(&png)
        .expect("sample");
    let adb = scratch.path().join("adb");
    let xcrun = scratch.path().join("xcrun");
    script(
        &adb,
        &format!(
            r#"#!/bin/sh
[ "$*" = "-s emulator-5556 exec-out screencap -p" ] || exit 1
cat '{}'
"#,
            png.display()
        ),
    );
    script(
        &xcrun,
        &format!(
            r#"#!/bin/sh
[ "$1 $2 $3 $4 $5" = "simctl io {IOS_ID} screenshot --type=png" ] || exit 1
cp '{}' "$6"
"#,
            png.display()
        ),
    );
    let sdk = Service {
        adb: Some(adb),
        xcrun: Some(xcrun),
        ..Default::default()
    };
    for id in [
        Device::Simulator(IOS_ID.into()),
        Device::Android("emulator-5556".into()),
    ] {
        let frame = sdk.frame(&id, &AtomicBool::new(false)).expect("frame");
        assert_eq!(frame.size, (192, 1800));
        assert_eq!(frame.png, std::fs::read(&png).expect("original"));
        assert!(frame.preview.height() <= 1024);
        let corrupt = tempfile::NamedTempFile::new_in(scratch.path()).expect("bad file");
        let original = scratch.path().join("saved.png");
        std::fs::rename(&png, &original).expect("move fixture");
        corrupt.persist_noclobber(&png).expect("replace");
        assert!(sdk.frame(&id, &AtomicBool::new(false)).is_err());
        std::fs::rename(&original, &png).expect("restore");
        assert!(sdk.frame(&id, &AtomicBool::new(true)).is_err());
    }
}

#[test]
fn a_reconnected_android_transport_requires_a_new_choice() {
    let dir = tempfile::tempdir().expect("fixture");
    let adb = dir.path().join("adb");
    let changed = dir.path().join("changed");
    let action = dir.path().join("action");
    script(
        &adb,
        &format!(
            r#"#!/bin/sh
if [ "$*" = "devices -l" ]; then
  transport=17
  [ ! -f '{}' ] || transport=19
  echo "emulator-5554 device model:Pixel transport_id:$transport"
else
  echo "$*" >> '{}'
fi
"#,
            changed.display(),
            action.display()
        ),
    );
    let sdk = Service::scripted(adb);
    let cancel = AtomicBool::new(false);
    let initial = sdk.discover(&cancel).targets.remove(0);
    std::fs::write(changed, "").expect("switch transport");
    assert!(sdk.shareable_frame(&initial, &cancel).is_err());
    assert!(sdk.shutdown(&initial, &cancel).is_err());
    assert!(!action.exists());
}

#[test]
fn a_shared_capture_contains_only_visible_pixels_from_the_approved_screen() {
    let dir = tempfile::tempdir().expect("fixture");
    let sdk = dir.path().join("adb");
    let file = dir.path().join("device.png");
    let mut image = image::RgbaImage::from_pixel(3, 2, image::Rgba([4, 8, 12, 255]));
    image.put_pixel(0, 0, image::Rgba([91, 92, 93, 0]));
    image.save(&file).expect("fixture");
    let mut bytes = std::fs::read(&file).expect("png");
    bytes.extend_from_slice(b"private location");
    std::fs::write(&file, bytes).expect("extra data");
    script(
        &sdk,
        &format!(
            r#"#!/bin/sh
case "$*" in
"devices -l") echo "emulator-5554 device transport_id:17 model:Pixel" ;;
"-t 17 exec-out screencap -p") cat '{}' ;;
*) exit 1 ;;
esac
"#,
            file.display()
        ),
    );
    let sdk = Service::scripted(sdk);
    let cancel = AtomicBool::new(false);
    let target = sdk.discover(&cancel).targets.remove(0);
    let frame = sdk.shareable_frame(&target, &cancel).expect("capture");
    assert!(!frame.png.ends_with(b"private location"));
    let sent = image::load_from_memory(&frame.png)
        .expect("decodable PNG")
        .to_rgb8();
    assert_eq!(sent.dimensions(), (3, 2));
    assert_eq!(sent.get_pixel(1, 0).0, [4, 8, 12]);
    assert_eq!(sent.get_pixel(0, 0).0, [255, 255, 255]);
    assert_eq!(sent, frame.preview.to_rgb8());
}

#[test]
fn toolbar_and_input_use_only_supported_actions_for_the_selected_target() {
    let scratch = tempfile::tempdir().expect("scratch");
    let log = scratch.path().join("sent");
    let tool = scratch.path().join("device");
    script(
        &tool,
        &format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n", log.display()),
    );
    let sdk = Service {
        adb: Some(tool.clone()),
        xcrun: Some(tool),
        ..Default::default()
    };
    let phone = Device::Android("A45XZ".into());
    let ios = Device::Simulator(IOS_ID.into());
    let cancel = AtomicBool::new(false);
    let gesture = |to| Action::Gesture {
        size: (100, 200),
        from: (1, 40),
        to,
        millis: 500,
    };
    for action in [
        Action::Key(Key::Back),
        Action::Text("Check build 1.0".into()),
        gesture((1, 40)),
        gesture((99, 199)),
        Action::Rotation(None),
    ] {
        sdk.act(&phone, &action, &cancel).expect("Android control");
    }
    sdk.act(&ios, &Action::Dark(true), &cancel)
        .expect("iOS control");
    for action in [
        Action::ShutDown,
        Action::Text("Hello;echo data".into()),
        Action::Text("a\nb".into()),
        gesture((100, 200)),
        Action::Rotation(Some(9)),
    ] {
        assert!(sdk.act(&phone, &action, &cancel).is_err());
    }
    assert!(sdk.act(&ios, &Action::Key(Key::Back), &cancel).is_err());
    assert!(
        sdk.act(&phone, &Action::Key(Key::Back), &AtomicBool::new(true))
            .is_err()
    );
    assert_eq!(
        std::fs::read_to_string(log).expect("commands"),
        format!(
            "-s A45XZ shell input keyevent KEYCODE_BACK\n-s A45XZ shell input text Check%sbuild%s1.0\n-s A45XZ shell input tap 1 40\n-s A45XZ shell input swipe 1 40 99 199 500\n-s A45XZ shell wm user-rotation free\nsimctl ui {IOS_ID} appearance dark\n"
        )
    );
}

#[test]
fn boot_and_shutdown_require_the_selected_virtual_device() {
    let scratch = tempfile::tempdir().expect("fixture");
    let xcrun = scratch.path().join("xcrun");
    let log = scratch.path().join("commands");
    script(
        &xcrun,
        &format!(
            r#"#!/bin/sh
case "$*" in
"simctl boot {IOS_ID}"|"simctl shutdown {IOS_ID}") echo "$*" >> '{}';;
"simctl list devices available --json") echo '{{"devices":{{"com.apple.CoreSimulator.SimRuntime.iOS-18-2":[{{"name":"Demo","udid":"{IOS_ID}","state":"Booted"}}]}}}}';;
*) exit 1;;
esac
"#,
            log.display()
        ),
    );
    let sdk = Service {
        xcrun: Some(xcrun),
        ..Default::default()
    };
    let cancel = AtomicBool::new(false);
    let (listing, target) = sdk
        .boot(&Device::Simulator(IOS_ID.into()), &cancel)
        .expect("simulator");
    assert_eq!(listing.targets[0], target);
    let mut stale = target.clone();
    stale.name = "Other".into();
    assert!(sdk.shutdown(&stale, &cancel).is_err());
    sdk.shutdown(&target, &cancel).expect("shutdown");
    assert_eq!(
        std::fs::read_to_string(log).expect("SDK calls"),
        format!("simctl boot {IOS_ID}\nsimctl shutdown {IOS_ID}\n")
    );
}

#[test]
fn recordings_stay_private_until_saved_and_failure_never_leaves_a_partial_file() {
    let scratch = tempfile::tempdir().expect("scratch");
    let downloads = tempfile::tempdir().expect("downloads");
    {
        use std::os::unix::fs::PermissionsExt;
        let private = private_capture_dir(downloads.path()).expect("recording directory");
        assert_eq!(
            private
                .path()
                .metadata()
                .expect("mode")
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
    let tool = scratch.path().join("device");
    script(
        &tool,
        &format!(
            r#"#!/bin/sh
case "$1 $2 $3" in
"simctl io {IOS_ID}") [ "$4 $5" = "recordVideo --codec=h264" ] || exit 1 ; printf '\000\000\000\014ftypqt  ' > "$6";;
"-s emulator-5544 exec-out") [ "$*" = "-s emulator-5544 exec-out screenrecord --output-format=h264 --time-limit 30 --bit-rate 4000000 -" ] || exit 1; printf '\000\000\000\001\147TestData';;
*) exit 1;;
esac
"#
        ),
    );
    let sdk = Service {
        adb: Some(tool.clone()),
        xcrun: Some(tool.clone()),
        ..Default::default()
    };
    let recorder = Recording::default();
    drop(
        sdk.record(
            &Device::Simulator(IOS_ID.into()),
            downloads.path(),
            &recorder,
        )
        .expect("finishing during panel close"),
    );
    assert_eq!(
        downloads.path().read_dir().expect("closed").count(),
        0,
        "closing before publication discards a completed recording"
    );
    let stopped = Recording::default();
    stopped.cancel();
    for (id, ext) in [
        (Device::Simulator(IOS_ID.into()), "mov"),
        (Device::Android("emulator-5544".into()), "h264"),
    ] {
        let video = sdk
            .record(&id, downloads.path(), &recorder)
            .expect("record")
            .save()
            .expect("publish");
        assert_eq!(video.parent(), Some(downloads.path()));
        assert_eq!(video.extension().and_then(|s| s.to_str()), Some(ext));
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            video.metadata().expect("file").permissions().mode() & 0o077,
            0
        );
        assert!(sdk.record(&id, downloads.path(), &stopped).is_err());
    }
    script(&tool, "#!/bin/sh\necho 'Permission denied'\nexit 0\n");
    assert!(
        sdk.record(
            &Device::Android("emulator-5544".into()),
            downloads.path(),
            &recorder
        )
        .is_err()
    );
    assert_eq!(downloads.path().read_dir().expect("directory").count(), 2);
}
