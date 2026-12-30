use super::{Engine, Record, Worker, connect_to_host, until};
use crate::shell::tests::click;
use globe_engine::engine::Space;
use gpui::{ClipboardItem, Image, ImageFormat, TestAppContext};
use std::{fs, io::Cursor, time::Duration};

#[gpui::test]
fn pasted_pictures_wait_for_send_and_go_only_to_the_connected_agent(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let space = Space {
        root: root.join("selected"),
        name: "Sketches".into(),
        symbol: "S".into(),
        colors: (0, 0),
        model: Default::default(),
        instructions: None,
    };
    fs::create_dir(&space.root).unwrap();
    let script = root.join("provider");
    globe_testing::script(
        &script,
        include_str!("../../../../../t3-host/tests/fixtures/provider.sh"),
    );
    let engine = Engine::new(Some(Worker::start(root.join("profile"))));
    engine.use_program(script);
    engine.set_spaces(vec![space.clone()]);
    let mut record = Record::new(space.root.clone());
    record
        .session
        .import_exchange("Start".into(), "Previous answer".into());
    record.draft = "Separate host draft".into();
    let handle = engine.adopt(record, space.model.clone());
    engine.loaded(&space.root);

    let (listener, _, w) = connect_to_host(
        cx,
        &engine,
        space.id(),
        t3_host::Access {
            operate: true,
            ..Default::default()
        },
    );
    until(w, |w| {
        w.executor().advance_clock(Duration::from_millis(20));
        w.debug_bounds("remote-send").is_some() && w.debug_bounds("remote-activity").is_some()
    });
    let mut encoded = Cursor::new(Vec::new());
    image::RgbImage::from_pixel(22, 13, image::Rgb([47, 120, 89]))
        .write_to(&mut encoded, image::ImageFormat::Png)
        .unwrap();
    let sketch = Image::from_bytes(ImageFormat::Png, encoded.into_inner());
    w.write_to_clipboard(ClipboardItem::new_image(&sketch));
    w.simulate_keystrokes("secondary-v");
    until(w, |w| w.debug_bounds("remote-images-ready").is_some());

    let folder = handle.read(|t| t.pictures_folder().unwrap());
    assert!(!folder.exists());
    assert!(!space.root.join("received").exists());
    click(w, "remote-send");
    until(w, |w| {
        w.executor().advance_clock(Duration::from_millis(20));
        handle.read(|t| !t.busy() && t.record().session.turns().len() == 2)
            && w.debug_bounds("remote-images-ready").is_none()
    });
    let picture = handle.read(|t| {
        let record = t.record();
        assert_eq!(record.draft, "Separate host draft");
        let pictures = &record.session.turns()[1].pictures;
        assert_eq!(pictures.len(), 1);
        pictures[0].clone()
    });
    let bytes = fs::read(picture.path(&folder).unwrap()).unwrap();
    let actual = image::load_from_memory(&bytes).unwrap();
    assert_eq!((actual.width(), actual.height()), (22, 13));
    let request = fs::read_to_string(space.root.join("received")).unwrap();
    assert!(request.contains("image/png"));
    assert!(!request.contains("Separate host draft"));
    click(w, "back-to-local");
    w.run_until_parked();
    w.simulate_keystrokes("secondary-a secondary-c");
    assert_eq!(
        w.read_from_clipboard().unwrap().text().as_deref(),
        Some("Unsaved local note")
    );
    drop(listener);
    engine.shutdown();
}
