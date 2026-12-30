use super::{Batch, CAPACITY, Fault, MAX_BYTES, MAX_PENDING, Store, decode, parse};
use base64::prelude::{BASE64_STANDARD, Engine as _};
use globe_core::git::Stop;
use image::{DynamicImage, ImageFormat};
use serde_json::{Value, json};
use std::{io::Cursor, time::Instant};
use uuid::Uuid;

const THREAD: &str = "cc8dcb3c-de84-42e7-ae87-9d9ab24eda31";
const PIXEL: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+ip1sAAAAASUVORK5CYII=";

fn upload(data: &[u8], mime: &str) -> Value {
    json!({
        "type":"image", "name":"picture", "mimeType":mime, "sizeBytes":data.len(),
        "dataUrl":format!("data:{mime};base64,{}", BASE64_STANDARD.encode(data))
    })
}

fn pixel() -> Value {
    upload(&BASE64_STANDARD.decode(PIXEL).unwrap(), "image/png")
}

fn picture(width: u32, format: ImageFormat) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    DynamicImage::new_rgb8(width, 1)
        .write_to(&mut out, format)
        .unwrap();
    out.into_inner()
}

fn request(attachments: Value) -> Value {
    json!({"threadId":THREAD,"messageId":"msg","attachments":attachments})
}

fn batch(images: Value) -> Result<Batch, Fault> {
    let request = parse(&serde_json::to_vec(&request(images)).unwrap())?;
    decode(request.attachments, &Stop::default())
}

#[test]
fn file_uploads_bind_to_one_message_or_question_and_cannot_bypass_the_image_decoder() {
    let file = |bytes: &[u8]| {
        let mut item = upload(bytes, "application/octet-stream");
        item["type"] = json!("file");
        item["questionId"] = json!("0");
        item["name"] = json!("notes.txt");
        item
    };
    let parse_answer = |items: Value| {
        let mut input = request(items);
        input["requestId"] = json!("q");
        let request = parse(&serde_json::to_vec(&input).unwrap())?;
        decode(request.attachments, &Stop::default())
    };
    let notes = file(b"sample");
    assert!(batch(json!([notes])).is_err());
    let mut message = notes.clone();
    message.as_object_mut().unwrap().remove("questionId");
    let mixed = batch(json!([message, pixel()])).expect("ordinary document and image");
    let store = Store::default();
    let receipts = store
        .register(THREAD.into(), "msg".into(), false, mixed)
        .unwrap();
    let refs = receipts["attachments"].as_array().unwrap();
    assert_eq!(refs[0]["type"], "file");
    assert_eq!(refs[0]["name"], "notes.txt");
    assert!(store.take(THREAD, "other", refs, false).is_err());
    let claimed = store.take(THREAD, "msg", refs, false).unwrap();
    assert_eq!(&*claimed[0].data, b"sample");
    assert!(parse_answer(json!([message])).is_err());
    assert!(batch(Value::Array(vec![message.clone(); 100])).is_ok());
    assert!(batch(Value::Array(vec![message.clone(); 101])).is_err());
    assert!(batch(json!([message, notes])).is_err());
    assert!(parse_answer(json!([pixel()])).is_err());
    for id in [
        json!("01"),
        json!("-1"),
        json!("notes"),
        json!(1),
        Value::Null,
    ] {
        let mut bad = notes.clone();
        bad["questionId"] = id;
        assert!(parse_answer(json!([bad])).is_err());
    }
    assert!(parse_answer(Value::Array(vec![notes.clone(); 100])).is_ok());
    assert!(parse_answer(Value::Array(vec![notes.clone(); 101])).is_err());
    let mut bad = notes.clone();
    bad["name"] = json!("fake.png");
    assert!(parse_answer(json!([bad])).is_err());
    let image = file(&BASE64_STANDARD.decode(PIXEL).unwrap());
    assert!(parse_answer(json!([image])).is_err());
    let mut disguised = image;
    disguised.as_object_mut().unwrap().remove("questionId");
    assert!(batch(json!([disguised])).is_err());
}

#[test]
fn abandoned_receipts_expire_with_their_connection_and_cannot_cross_it() {
    let root = Store::default();
    let peer = root.fork();
    let second = root.fork();
    let upload = |store: &Store| {
        store
            .register(
                THREAD.into(),
                "msg".into(),
                false,
                batch(json!([pixel()])).unwrap(),
            )
            .unwrap()
    };
    let first = upload(&peer);
    let refs = first["attachments"].as_array().unwrap();
    assert!(second.take(THREAD, "msg", refs, false).is_err());
    let other = upload(&second);
    assert_ne!(first, other);
    assert_eq!(root.pending().batches.len(), 2);
    drop(peer);
    assert_eq!(root.pending().batches.len(), 1);
    assert!(second.take(THREAD, "msg", refs, false).is_err());
    assert!(
        second
            .take(
                THREAD,
                "msg",
                other["attachments"].as_array().unwrap(),
                false
            )
            .is_ok()
    );
}

#[test]
fn only_the_exact_receipts_can_claim_all_images_once() {
    let store = Store::default();
    let jpg = picture(3, ImageFormat::Jpeg);
    let images = json!([pixel(), upload(&jpg, "image/jpeg")]);
    let persist =
        |images| store.register(THREAD.into(), "msg".into(), true, batch(images).unwrap());
    let result = persist(images.clone()).unwrap();
    assert_eq!(persist(images.clone()).unwrap(), result);
    let mut changed = images.clone();
    changed[0]["name"] = json!("other");
    assert_eq!(persist(changed), Err(Fault::Stale));
    let mut changed = images;
    changed[0] = upload(&picture(2, ImageFormat::Png), "image/png");
    assert_eq!(persist(changed), Err(Fault::Stale));

    let refs = result["attachments"].as_array().unwrap();
    assert_eq!(refs.len(), 2);
    assert_ne!(refs[0]["id"], refs[1]["id"]);
    for item in refs {
        let id = item["id"].as_str().unwrap();
        let uuid = Uuid::parse_str(id).unwrap();
        assert_eq!(uuid.get_version_num(), 4);
        assert_eq!(uuid.to_string(), id);
    }
    assert_eq!(
        refs[0],
        json!({"type":"image","id":refs[0]["id"],"name":"picture","mimeType":"image/png","sizeBytes":68})
    );
    assert_eq!(
        refs[1],
        json!({"type":"image","id":refs[1]["id"],"name":"picture","mimeType":"image/jpeg","sizeBytes":jpg.len()})
    );
    assert!(store.take("other", "msg", refs, true).is_err());
    assert!(store.take(THREAD, "other", refs, true).is_err());
    assert!(store.take(THREAD, "msg", refs, false).is_err());
    assert!(store.take(THREAD, "msg", &refs[..1], true).is_err());
    let mut reversed = refs.clone();
    reversed.reverse();
    assert!(store.take(THREAD, "msg", &reversed, true).is_err());
    for (key, wrong) in [
        ("id", refs[1]["id"].clone()),
        ("type", json!("file")),
        ("name", json!("other")),
        ("mimeType", json!("image/jpeg")),
        ("sizeBytes", json!(67)),
        ("path", json!("file")),
    ] {
        let mut forged = refs.clone();
        forged[0][key] = wrong;
        assert!(store.take(THREAD, "msg", &forged, true).is_err());
    }
    let claimed = store.take(THREAD, "msg", refs, true).unwrap();
    assert_eq!(claimed.len(), 2);
    assert_eq!((claimed[0].width, claimed[0].height), (1, 1));
    assert_eq!((claimed[1].width, claimed[1].height), (3, 1));
    assert!(claimed[0].data.as_ref() == BASE64_STANDARD.decode(PIXEL).unwrap().as_slice());
    assert!(claimed[1].data.as_ref() == jpg.as_slice());
    assert!(store.take(THREAD, "msg", refs, true).is_err());
}

#[test]
fn reject_unknown_fields_unsafe_names_and_untrusted_image_descriptions() {
    let original = request(json!([pixel()]));
    for (field, bad) in [
        ("projectId", json!("elsewhere")),
        ("threadId", json!(" ")),
        ("messageId", json!("orbit:internal")),
        ("messageId", json!("__proto__")),
    ] {
        let mut input = original.clone();
        input[field] = bad;
        assert!(matches!(
            parse(&serde_json::to_vec(&input).unwrap()),
            Err(Fault::Invalid)
        ));
    }
    for (field, bad) in [
        ("id", json!("provided")),
        ("type", json!("file")),
        ("source", Value::Null),
        ("name", json!("..")),
        ("name", json!("C:picture")),
        ("name", json!("folder/file")),
        ("name", json!("folder\\file")),
        ("name", json!("bad\nname")),
        ("name", json!("🖼".repeat(128))),
        ("name", json!(" ")),
        ("mimeType", json!("image/gif")),
        ("sizeBytes", json!(67)),
        ("sizeBytes", json!(MAX_BYTES + 1)),
        ("dataUrl", json!("file:///picture")),
        (
            "dataUrl",
            json!(format!(
                "data:image/png;base64,{}",
                PIXEL.replace("YII=", "YIJ=")
            )),
        ),
    ] {
        let mut item = pixel();
        item[field] = bad;
        assert!(
            matches!(batch(json!([item])), Err(Fault::Invalid)),
            "{field}"
        );
    }
    assert!(batch(json!([])).is_err());
    assert!(batch(Value::Array(vec![pixel(); 11])).is_err());
    assert!(batch(Value::Array(vec![pixel(); 10])).is_ok());
}

#[test]
fn declared_type_and_header_are_insufficient_and_cancellation_returns_no_batch() {
    let png = BASE64_STANDARD.decode(PIXEL).unwrap();
    let jpg = picture(2, ImageFormat::Jpeg);
    let mut damaged = png.clone();
    damaged[46] ^= 1;
    for item in [
        upload(&png, "image/jpeg"),
        upload(&jpg, "image/png"),
        upload(&damaged, "image/png"),
        upload(&png[..png.len() - 1], "image/png"),
        upload(&jpg[..jpg.len() - 1], "image/jpeg"),
        upload(&picture(2577, ImageFormat::Png), "image/png"),
        upload(&picture(2577, ImageFormat::Jpeg), "image/jpeg"),
    ] {
        assert!(matches!(batch(json!([pixel(), item])), Err(Fault::Invalid)));
    }
    let valid = upload(&picture(2576, ImageFormat::Png), "image/png");
    assert!(batch(json!([valid])).is_ok());
    let input = parse(&serde_json::to_vec(&request(json!([valid]))).unwrap()).unwrap();
    let stop = Stop::default();
    stop.now();
    assert!(matches!(
        decode(input.attachments, &stop),
        Err(Fault::Unavailable)
    ));
}

#[test]
fn the_lease_limits_pending_bytes_and_releases_them_on_claim() {
    let store = Store::default();
    // Represent a full lease with shared backing bytes to keep the test small.
    let mut full = batch(Value::Array(vec![pixel(); 9])).unwrap();
    let bytes: std::sync::Arc<[u8]> = vec![0; MAX_BYTES].into();
    let mut remaining = CAPACITY;
    for image in &mut full.images {
        image.data = if remaining >= MAX_BYTES {
            bytes.clone()
        } else {
            vec![0; remaining].into()
        };
        image.receipt.size_bytes = image.data.len();
        remaining -= image.data.len();
    }
    let result = store
        .register(THREAD.into(), "msg".into(), false, full)
        .unwrap();
    let another = || {
        store.register(
            THREAD.into(),
            "more".into(),
            false,
            batch(json!([pixel()])).unwrap(),
        )
    };
    assert_eq!(another(), Err(Fault::Busy));
    assert!(
        store
            .take(
                THREAD,
                "msg",
                result["attachments"].as_array().unwrap(),
                false
            )
            .is_ok()
    );
    assert!(another().is_ok());
}

#[test]
fn tiny_uploads_are_bounded_and_expired_receipts_do_not_revive() {
    let store = Store::default();
    let register = |store: &Store, i: usize| {
        store.register(
            THREAD.into(),
            i.to_string(),
            true,
            batch(json!([pixel()])).unwrap(),
        )
    };
    let first = register(&store, 0).unwrap();
    for i in 1..MAX_PENDING {
        register(&store, i).unwrap();
    }
    assert_eq!(register(&store, MAX_PENDING), Err(Fault::Busy));
    store.pending().batches[0].expires = Instant::now();
    assert!(register(&store, MAX_PENDING).is_ok());
    assert!(
        store
            .take(THREAD, "0", first["attachments"].as_array().unwrap(), true)
            .is_err()
    );
}
