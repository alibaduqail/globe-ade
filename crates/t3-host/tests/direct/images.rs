//! Check that a real T3 client can upload to a local agent, and that the
//! image stays with its own message on disk, in the stream and in the queue.
use super::{Client, Fixture, token};
use base64::prelude::{BASE64_STANDARD, Engine as _};
use std::{fs, os::unix::fs::PermissionsExt};
use t3_client::{Command, Error, Event, ModelSelection, Thread, UploadImage, Workspace};

pub(super) const PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+ip1sAAAAASUVORK5CYII=";

pub(super) fn picture(name: &str) -> UploadImage {
    UploadImage::new(name, BASE64_STANDARD.decode(PNG).unwrap()).unwrap()
}

fn launch(f: &Fixture, client: &Client, text: &str, images: Vec<UploadImage>) {
    client.send(Command::Launch {
        project_id: f.shown.id(),
        title: "Review the sketch".into(),
        model_selection: ModelSelection::new("claudeAgent", "default"),
        workspace: Workspace::Root,
        plan: false,
        text: text.into(),
        images,
    });
}

fn launched(client: &Client) -> String {
    client.wait_for("a launch receipt", |event| match event {
        Event::Launched(id) => Some(id),
        _ => None,
    })
}

fn check_images(f: &Fixture, view: &Thread, names: &[&str]) {
    let images: Vec<_> = view
        .messages
        .iter()
        .filter(|m| m.role == "user")
        .flat_map(|m| &m.attachments)
        .filter(|file| file.kind == "image")
        .collect();
    assert_eq!(images.len(), names.len());
    let expected = BASE64_STANDARD.decode(PNG).unwrap();
    let owner = f.engine.thread(&view.id).unwrap();
    let (folder, files) = owner.read(|thread| {
        let files = thread
            .record()
            .session
            .turns()
            .iter()
            .flat_map(|turn| turn.pictures.clone())
            .filter(|file| file.document.is_none())
            .collect::<Vec<_>>();
        (thread.pictures_folder().unwrap(), files)
    });
    assert_eq!(files.len(), images.len());
    for ((meta, name), file) in images.iter().zip(names).zip(files) {
        assert_eq!(meta.name, *name);
        assert_eq!(meta.mime_type, "image/png");
        assert_eq!(meta.size_bytes, expected.len() as u64);
        assert_eq!((file.width, file.height), (1, 1));
        assert_eq!(file.file, format!("{}.png", meta.id));
        let path = file.path(&folder).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
        assert_eq!(fs::read(path).unwrap(), expected);
        assert!(!f.shown.root.join(name).exists());
    }
    let received = fs::read_to_string(f.shown.root.join("received")).unwrap();
    assert_eq!(received.matches(PNG).count(), names.len());
}

#[test]
fn document_only_launch_keeps_its_copy_private_and_its_metadata_scoped() {
    let f = Fixture::new();
    let listener = f.listen(true);
    let client = Client::new(&listener, &token());
    client.start(true);
    let bytes = b"%PDF-1.4\nprivate contents";
    let document = UploadImage::file("source data.pdf", bytes.to_vec()).unwrap();
    launch(&f, &client, "", vec![document]);
    let id = launched(&client);
    client.send(Command::Open(id.clone()));
    let view = client.until_reply("reply 1");
    let message = &view.messages[0];
    assert!(message.text.is_empty());
    let [receipt] = message.attachments.as_slice() else {
        panic!("document")
    };
    assert_eq!(receipt.name, "source data.pdf");
    assert_eq!(receipt.kind, "file");
    assert_eq!(receipt.size_bytes, bytes.len() as u64);
    let owner = f.engine.thread(&id).unwrap();
    let folder = owner.read(|thread| thread.pictures_folder().unwrap());
    let document = owner.record().session.turns()[0].pictures[0].clone();
    assert_eq!(document.document_id(), Some(receipt.id.as_str()));
    assert_eq!(document.document_bytes(&folder).unwrap(), bytes);
    let sent = fs::read_to_string(f.shown.root.join("received")).unwrap();
    assert!(sent.contains(&document.file));
    assert!(!sent.contains("private contents"));
    assert!(!f.shown.root.join("source data.pdf").exists());
    drop(client);
    drop(listener);
    let read_only = f.listen(false);
    let reader = Client::new(&read_only, &token());
    reader.start(false);
    reader.send(Command::Open(id));
    let view = reader.until_reply("reply 1");
    assert!(view.messages[0].attachments.is_empty());
    assert!(
        !view
            .messages
            .iter()
            .any(|m| m.text.contains(&document.file))
    );
}

#[test]
fn a_picture_launch_and_image_only_followup_keep_the_original_bytes_private() {
    let f = Fixture::new();
    let listener = f.listen(true);
    let first = Client::new(&listener, &token());
    first.start(true);
    launch(&f, &first, "Explain this", vec![picture("draft.png")]);
    let id = launched(&first);
    first.send(Command::Open(id.clone()));
    let view = first.until_reply("reply 1");
    check_images(&f, &view, &["draft.png"]);
    drop(first);

    let next = Client::new(&listener, &token());
    let ready = next.start(true);
    let mut summary = ready.threads.into_iter().find(|s| s.id == id).unwrap();
    // The assistant block can finish before the provider sends the turn result.
    if summary.active_run_id.is_some() {
        summary = next.wait_for("first picture turn to finish", |event| match event {
            Event::Shell(shell) => shell
                .threads
                .into_iter()
                .find(|s| s.id == id && s.active_run_id.is_none()),
            _ => None,
        });
    }
    assert_eq!(summary.status, "completed");
    next.send(Command::Open(id.clone()));
    next.until_reply("reply 1");
    next.send(Command::Send {
        thread: summary,
        text: String::new(),
        images: vec![picture("followup.png")],
        model_selection: None,
        steer: None,
    });
    next.until_reply("reply 2");
    drop(next);
    drop(listener);

    let read_only = f.listen(false);
    let reader = Client::new(&read_only, &token());
    reader.start(false);
    reader.send(Command::Open(id));
    let view = reader.until_reply("reply 2");
    check_images(&f, &view, &["draft.png", "followup.png"]);
    assert!(view.messages.iter().all(|m| !m.text.contains(PNG)));
}

#[test]
fn the_queue_delivers_the_pictures_with_only_the_selected_followup() {
    let f = Fixture::new();
    let service = f.listen(true);
    let first = Client::new(&service, &token());
    first.start(true);
    launch(&f, &first, "wait-for-release", vec![]);
    let id = launched(&first);
    let second = Client::new(&service, &token());
    let view = second.start(true);
    let active = view.threads.iter().find(|s| s.id == id).unwrap().clone();
    assert!(active.active_run_id.is_some());
    second.send(Command::Open(id.clone()));
    second.wait_for("the active prompt", |event| match event {
        Event::Thread(t) if !t.messages.is_empty() => Some(()),
        _ => None,
    });
    second.send(Command::Send {
        thread: active,
        text: "Only after the first reply".into(),
        images: vec![
            picture("screen.png"),
            UploadImage::file("measurements.csv", b"width,123".to_vec()).unwrap(),
            picture("button.png"),
        ],
        model_selection: None,
        steer: None,
    });
    second.wait_for("saved queue entry", |event| {
        matches!(event,Event::Accepted{thread_id} if thread_id==id).then_some(())
    });
    assert_eq!(f.engine.thread(&id).unwrap().queue().len(), 1);
    assert!(!f.shown.root.join("deliveries").exists());
    fs::write(f.shown.root.join("release"), b"").unwrap();
    let view = second.until_reply("reply 2");
    assert!(view.messages[0].attachments.is_empty());
    assert_eq!(view.messages[2].attachments.len(), 3);
    let file = &view.messages[2].attachments[1];
    assert_eq!(file.name, "measurements.csv");
    let owner = f.engine.thread(&id).unwrap();
    let folder = owner.read(|thread| thread.pictures_folder().unwrap());
    let saved = owner.record().session.turns()[1].pictures[1].clone();
    assert_eq!(saved.document_id(), Some(file.id.as_str()));
    assert_eq!(saved.document_bytes(&folder).unwrap(), b"width,123");
    check_images(&f, &view, &["screen.png", "button.png"]);
}

#[test]
fn a_damaged_picture_never_reaches_an_agent_or_creates_a_conversation() {
    let f = Fixture::new();
    let server = f.listen(true);
    let client = Client::new(&server, &token());
    client.start(true);
    let corrupt = UploadImage::new("bad.png", b"\x89PNG\r\n\x1a\nbroken".to_vec()).unwrap();
    launch(&f, &client, "Read this", vec![corrupt]);
    assert!(matches!(
        client.next(),
        Event::Error(Error::Image | Error::Rejected)
    ));
    let reader = Client::new(&server, &token());
    assert!(reader.start(true).threads.is_empty());
    assert!(!f.shown.root.join("received").exists());
}
