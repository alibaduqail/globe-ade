//! The stream as the gateway might send it, split at every awkward place.
use super::*;

pub(in crate::shell::devices) fn frame(tag: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = (payload.len() as u32 + 1).to_be_bytes().to_vec();
    out.push(tag);
    out.extend_from_slice(payload);
    out
}

/// One sequence set, one picture set and two-byte unit lengths.
pub(in crate::shell::devices) const RECORD: &[u8] = &[
    1, 0x42, 0xc0, 0x1e, 0xfd, 0xe1, 0, 2, 0x67, 0x42, 1, 0, 1, 0x68,
];

#[test]
fn frames_come_out_whole_however_the_body_is_cut() {
    let mut body = frame(1, RECORD);
    body.extend(frame(9, b"size change"));
    body.extend(frame(2, &[0, 1, 0x65]));
    body.extend(frame(4, b"jpeg"));
    body.extend(frame(7, br#"{"reason":"idle"}"#));
    for cut in 1..body.len() {
        let mut demuxer = Demuxer::default();
        let mut chunks = demuxer.push(&body[..cut]).expect("first part");
        chunks.extend(demuxer.push(&body[cut..]).expect("second part"));
        assert_eq!(
            chunks,
            [
                Chunk::Description(RECORD.to_vec()),
                Chunk::Picture(vec![0, 1, 0x65]),
                Chunk::Still(b"jpeg".to_vec()),
                Chunk::End("Simlock ended the lease because the device went unused."),
            ],
            "cut at {cut}"
        );
    }
}

#[test]
fn a_length_beyond_any_real_frame_stops_the_stream() {
    let mut demuxer = Demuxer::default();
    assert!(demuxer.push(&u32::MAX.to_be_bytes()).is_err());
}

#[test]
fn an_unknown_ending_still_says_the_lease_ended() {
    assert_eq!(ending(b"not json"), "Simlock ended the lease.");
    assert_eq!(ending(br#"{"reason":"expired"}"#), "The lease expired.");
}

#[test]
fn parameter_sets_and_pictures_become_annex_b() {
    let avc = Avc::parse(RECORD).expect("record");
    assert_eq!(avc.header, [0, 0, 0, 1, 0x67, 0x42, 0, 0, 0, 1, 0x68]);
    let mut out = Vec::new();
    avc.annex_b(&[0, 2, 0x65, 0x88, 0, 1, 0x06], &mut out)
        .expect("two units");
    assert_eq!(out, [0, 0, 0, 1, 0x65, 0x88, 0, 0, 0, 1, 0x06]);
}

#[test]
fn a_record_or_picture_that_overruns_itself_is_refused() {
    assert!(Avc::parse(&RECORD[..RECORD.len() - 1]).is_err());
    assert!(Avc::parse(&[0; 7]).is_err());
    let avc = Avc::parse(RECORD).expect("record");
    let mut out = Vec::new();
    assert!(avc.annex_b(&[0, 9, 0x65], &mut out).is_err());
    assert!(avc.annex_b(&[0, 0], &mut out).is_err());
    assert!(avc.annex_b(&[], &mut out).is_err());
}

#[test]
fn only_the_newest_decoded_picture_is_kept() {
    let picture = |value: u8| {
        let mut out = b"P6\n2 1\n255\n".to_vec();
        out.extend([value; 6]);
        out
    };
    let mut body = picture(1);
    body.extend(picture(2));
    body.extend(&picture(3)[..5]);
    let mut pictures = Pictures::default();
    let newest = pictures.push(&body).expect("pictures").expect("one whole");
    assert_eq!(newest.as_raw(), &[2; 6]);
    let last = pictures
        .push(&picture(3)[5..])
        .expect("rest")
        .expect("third");
    assert_eq!(last.as_raw(), &[3; 6]);
    assert_eq!(pictures.push(&[]), Ok(None));
}

#[test]
fn a_decoder_picture_too_large_to_show_is_refused() {
    let mut pictures = Pictures::default();
    assert!(pictures.push(b"P6\n5000 10\n255\n").is_err());
    assert!(Pictures::default().push(b"GIF89a").is_err());
}

#[test]
fn the_answer_head_gives_the_status_and_codec() {
    let bytes =
        b"HTTP/2 200\r\nsimlock-stream-codec: mjpeg\r\nsimlock-stream-width: 18\r\n\r\nbody";
    let (answer, at) = head(bytes).expect("head").expect("complete");
    assert_eq!(
        answer,
        Head {
            status: 200,
            codec: Some(Codec::Mjpeg)
        }
    );
    assert_eq!(&bytes[at..], b"body");
    let refused = b"HTTP/1.1 503 Service Unavailable\r\n\r\n";
    assert_eq!(head(refused).expect("head").expect("whole").0.status, 503);
    assert_eq!(head(refused).expect("head").expect("whole").0.codec, None);
    assert_eq!(head(b"HTTP/1.1 200 OK\r\n"), Ok(None));
    assert!(head(&[b'x'; 20 << 10]).is_err());
}

#[test]
fn the_content_type_names_the_codec_when_simlock_s_own_header_is_missing() {
    let codec = |bytes: &[u8]| head(bytes).expect("head").expect("complete").0.codec;
    assert_eq!(
        codec(b"HTTP/1.1 200 OK\r\nContent-Type: application/vnd.simlock.stream+h264\r\n\r\n"),
        Some(Codec::H264)
    );
    assert_eq!(
        codec(b"HTTP/2 200\r\ncontent-type: Application/Vnd.Simlock.Stream+MJPEG; x=1\r\n\r\n"),
        Some(Codec::Mjpeg)
    );
    assert_eq!(
        codec(
            b"HTTP/2 200\r\ncontent-type: application/vnd.simlock.stream+h264\r\nsimlock-stream-codec: mjpeg\r\n\r\n"
        ),
        Some(Codec::Mjpeg),
        "Simlock's header comes first"
    );
    assert_eq!(
        codec(b"HTTP/2 200\r\ncontent-type: application/json\r\nsimlock-stream-codec: vp9\r\n\r\n"),
        None
    );
}

#[test]
fn an_mjpeg_stream_as_simlock_s_capture_frames_it_gives_each_jpeg_as_a_picture() {
    let mut body = frame(5, br#"{"codec":"mjpeg","width":18,"height":32,"fps":30}"#);
    body.extend(frame(6, b""));
    body.extend(frame(3, b"first"));
    body.extend(frame(6, b""));
    body.extend(frame(3, b"second"));
    let chunks = Demuxer::default().push(&body).expect("frames");
    assert_eq!(
        chunks,
        [
            Chunk::Picture(b"first".to_vec()),
            Chunk::Picture(b"second".to_vec())
        ]
    );
}

#[test]
fn a_jpeg_from_the_stream_is_decoded() {
    let mut bytes = Vec::new();
    DynamicImage::new_rgb8(18, 32)
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Jpeg,
        )
        .expect("jpeg");
    let picture = jpeg(&bytes).expect("decoded");
    assert_eq!((picture.width(), picture.height()), (18, 32));
    assert!(jpeg(b"not a picture").is_err());
}
