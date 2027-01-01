use super::*;
use futures_lite::StreamExt;
use std::time::Instant;

const THREAD: &str = "5a0c6f8e-2b7d-4c1a-9e3f-0d4b8a6c2e71";

fn board() -> Arc<Board> {
    Arc::default()
}

fn admit(board: &Arc<Board>, expiry: Expiry) -> Proposer {
    let session = Uuid::new_v4();
    let invite = Invite {
        thread: THREAD.into(),
        model: Model::default(),
    };
    board.admit(session, invite, expiry);
    board.proposer(session).unwrap()
}

fn live() -> Expiry {
    Expiry::after(Duration::from_secs(60)).unwrap()
}

fn propose(guest: &Proposer, id: &str, text: &str) -> Result<Value, Fault> {
    guest.queue(Propose {
        thread_id: THREAD.into(),
        proposal_id: id.into(),
        text: text.into(),
    })
}

fn only(board: &Board) -> Suggestion {
    let mut list = board.list();
    assert_eq!(list.len(), 1);
    list.remove(0)
}

#[test]
fn the_owner_sends_only_the_reviewed_text_and_only_once() {
    let board = board();
    let guest = admit(&board, live());
    let text = "Please also run the Linux tests.";
    let first = propose(&guest, "c-1", text).unwrap();
    assert_eq!(first["proposal"]["state"], "pending");
    assert_eq!(propose(&guest, "c-1", text).unwrap(), first);
    assert_eq!(propose(&guest, "c-1", "Other text"), Err(Fault::Stale));
    let shown = only(&board);
    assert_eq!(shown.thread_id, THREAD);
    assert_eq!(shown.digest, hex(&Sha256::digest(text.as_bytes()).into()));
    let other = hex(&Sha256::digest(b"Other text").into());
    let kind = |result: io::Result<Option<Approved>>| result.err().map(|error| error.kind());
    assert_eq!(
        kind(board.review(&shown.id, &other, Decision::Send)),
        Some(io::ErrorKind::InvalidData)
    );
    assert_eq!(
        kind(board.review(&shown.id, &shown.digest.to_uppercase(), Decision::Send)),
        Some(io::ErrorKind::InvalidInput)
    );
    assert_eq!(
        kind(board.review("not-an-id", &shown.digest, Decision::Send)),
        Some(io::ErrorKind::InvalidInput)
    );
    assert_eq!(only(&board).state, SuggestionState::Pending);
    let approved = board
        .review(&shown.id, &shown.digest, Decision::Send)
        .unwrap()
        .unwrap();
    assert_eq!(approved.text, text);
    assert_eq!(approved.thread, THREAD);
    assert_eq!(only(&board).state, SuggestionState::Sending);
    for decision in [Decision::Send, Decision::Decline] {
        assert_eq!(
            kind(board.review(&shown.id, &shown.digest, decision)),
            Some(io::ErrorKind::NotFound)
        );
    }
    assert_eq!(
        guest.withdraw(json!({"proposalId":"c-1"})),
        Err(Fault::Stale)
    );
    board.finish(approved.id(), Ok(Accepted::Queued));
    board.finish(approved.id(), Err(Fault::Unknown));
    assert_eq!(only(&board).state, SuggestionState::Queued);
    let receipt = guest.board.snapshot(guest.session).unwrap();
    assert_eq!(receipt["proposals"][0]["state"], "queued");
    assert!(receipt["proposals"][0]["decidedAt"].is_string());
    assert_eq!(
        propose(&guest, "c-1", text).unwrap()["proposal"]["state"],
        "queued"
    );
}

#[test]
fn a_declined_or_failed_suggestion_tells_the_guest_why() {
    let board = board();
    let guest = admit(&board, live());
    propose(&guest, "keep", "First").unwrap();
    propose(&guest, "drop", "Second").unwrap();
    let list = board.list();
    let find = |id: &str| list.iter().find(|s| s.text == id).unwrap().clone();
    let (first, second) = (find("First"), find("Second"));
    assert!(matches!(
        board.review(&second.id, &second.digest, Decision::Decline),
        Ok(None)
    ));
    let approved = board
        .review(&first.id, &first.digest, Decision::Send)
        .unwrap()
        .unwrap();
    board.finish(approved.id(), Err(Fault::Stale));
    let receipts = guest.board.snapshot(guest.session).unwrap()["proposals"].clone();
    assert_eq!(receipts[0]["proposalId"], "drop");
    assert_eq!(receipts[0]["state"], "declined");
    assert_eq!(receipts[0]["reason"], Value::Null);
    assert_eq!(receipts[1]["state"], "failed");
    assert_eq!(receipts[1]["reason"], "stale");
}

#[test]
fn a_guest_suggests_only_valid_text_for_its_thread_within_its_limits() {
    let board = board();
    let guest = admit(&board, live());
    let other_thread = guest.queue(Propose {
        thread_id: Uuid::new_v4().to_string(),
        proposal_id: "c-1".into(),
        text: "Hello".into(),
    });
    assert_eq!(other_thread, Err(Fault::Denied));
    assert_eq!(propose(&guest, "c-1", "/compact"), Err(Fault::Denied));
    assert_eq!(propose(&guest, "c-1", " \n/model x"), Err(Fault::Denied));
    assert_eq!(
        propose(&guest, "c-1", "\u{feff}/model x"),
        Err(Fault::Invalid)
    );
    let long = "a".repeat(MAX_TEXT + 1);
    for text in [
        "",
        " \n\t",
        "nul\0",
        "bell\u{7}",
        "safe\u{202e}txt.exe",
        "isolate\u{2066}x\u{2069}",
        "zero\u{200b}width",
        long.as_str(),
    ] {
        assert_eq!(
            propose(&guest, "c-1", text),
            Err(Fault::Invalid),
            "{text:?}"
        );
    }
    let too_long = "i".repeat(65);
    for id in ["", "has space", "slash/", too_long.as_str()] {
        assert_eq!(propose(&guest, id, "Hello"), Err(Fault::Invalid), "{id:?}");
    }
    assert!(propose(&guest, "ok", &"a".repeat(MAX_TEXT)).is_ok());
    assert!(propose(&guest, "lines", "One\r\n\tTwo").is_ok());
    assert!(propose(&guest, "third", "Three").is_ok());
    assert_eq!(propose(&guest, "fourth", "Four"), Err(Fault::Busy));
    assert_eq!(
        guest.withdraw(json!({"proposalId":"third"})).unwrap()["proposal"]["state"],
        "withdrawn"
    );
    assert!(guest.withdraw(json!({"proposalId":"third"})).is_ok());
    assert_eq!(
        guest.withdraw(json!({"proposalId":"none"})),
        Err(Fault::Missing)
    );
    assert_eq!(
        guest.withdraw(json!({"proposalId":"third", "x":1})),
        Err(Fault::Invalid)
    );
    assert!(propose(&guest, "fourth", "Four").is_ok());

    let second = admit(&board, live());
    let third = admit(&board, live());
    for n in 0..3 {
        assert!(propose(&second, &format!("s{n}"), "Two").is_ok());
    }
    assert!(propose(&third, "t0", "Three").is_ok());
    assert!(propose(&third, "t1", "Three").is_ok());
    let open = |board: &Board| {
        board
            .list()
            .iter()
            .filter(|s| s.state == SuggestionState::Pending)
            .count()
    };
    assert_eq!(open(&board), 8);
    assert_eq!(propose(&third, "t2", "Three"), Err(Fault::Busy));
    let snapshot = third.board.snapshot(third.session).unwrap();
    assert_eq!(snapshot["proposals"].as_array().unwrap().len(), 2);
    assert!(
        snapshot["proposals"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["text"] == "Three")
    );
}

#[test]
fn finished_receipts_are_bounded_per_guest() {
    let board = board();
    let guest = admit(&board, live());
    for n in 0..KEPT + 4 {
        propose(&guest, &format!("c{n}"), &format!("Text {n}")).unwrap();
        let pending = board
            .list()
            .into_iter()
            .find(|s| s.state == SuggestionState::Pending)
            .unwrap();
        board
            .review(&pending.id, &pending.digest, Decision::Decline)
            .unwrap();
    }
    propose(&guest, "last", "Last").unwrap();
    let list = board.list();
    assert_eq!(list.len(), KEPT + 1);
    assert_eq!(list[0].text, "Last");
    assert!(!list.iter().any(|s| s.text == "Text 0"));
    // A client may reconnect after losing its first receipt. Dropping the
    // old text must never turn that retry into another suggestion.
    assert!(matches!(propose(&guest, "c0", "Text 0"), Err(Fault::Stale)));
    assert!(matches!(
        propose(&guest, "c0", "New text"),
        Err(Fault::Stale)
    ));
    assert_eq!(board.list(), list);
}

#[test]
fn only_accepted_proposals_consume_the_session_allowance() {
    let board = board();
    let guest = admit(&board, live());
    for n in 0..PROPOSALS_PER_SESSION {
        let id = format!("item-{n}");
        let entry = propose(&guest, &id, "Proposed").unwrap();
        assert_eq!(propose(&guest, &id, "Proposed").unwrap(), entry);
        guest.withdraw(json!({"proposalId": id})).unwrap();
    }
    assert!(matches!(
        propose(&guest, "extra", "Proposed"),
        Err(Fault::Busy)
    ));
    assert!(matches!(
        propose(&guest, "item-0", "Proposed"),
        Err(Fault::Stale)
    ));
    assert!(propose(&admit(&board, live()), "item-0", "Proposed").is_ok());
}

#[test]
fn revoking_expiring_or_closing_ends_every_pending_suggestion() {
    let board = board();
    let revoked = admit(&board, live());
    let expired = admit(&board, live());
    let sending = admit(&board, live());
    propose(&revoked, "r", "Revoked").unwrap();
    propose(&expired, "e", "Expired").unwrap();
    propose(&sending, "s", "Sending").unwrap();
    let find = |text: &str| board.list().into_iter().find(|s| s.text == text).unwrap();
    let pending = find("Sending");
    let approved = board
        .review(&pending.id, &pending.digest, Decision::Send)
        .unwrap()
        .unwrap();

    board.end(revoked.session);
    let shown = find("Revoked");
    assert_eq!(shown.state, SuggestionState::Revoked);
    assert_eq!(propose(&revoked, "r2", "Again"), Err(Fault::Denied));
    assert_eq!(
        revoked.withdraw(json!({"proposalId":"r"})),
        Err(Fault::Denied)
    );
    assert_eq!(
        board
            .review(&shown.id, &shown.digest, Decision::Send)
            .err()
            .map(|e| e.kind()),
        Some(io::ErrorKind::PermissionDenied)
    );
    assert_eq!(
        revoked.board.snapshot(revoked.session).unwrap()["active"],
        false
    );

    board.0.lock().unwrap().guests[1].expiry = Expiry {
        deadline: Instant::now() + Duration::from_secs(60),
        at: jiff::Timestamp::UNIX_EPOCH,
    };
    assert_eq!(find("Expired").state, SuggestionState::Expired);
    assert_eq!(propose(&expired, "e2", "Again"), Err(Fault::Denied));

    board.close();
    assert_eq!(find("Sending").state, SuggestionState::Sending);
    board.finish(approved.id(), Ok(Accepted::Started));
    assert_eq!(find("Sending").state, SuggestionState::Sent);
    assert_eq!(propose(&sending, "s2", "Again"), Err(Fault::Denied));
    assert!(board.watch().is_none());
    assert!(sending.watch().is_err());
    let late = Uuid::new_v4();
    board.admit(
        late,
        Invite {
            thread: THREAD.into(),
            model: Model::default(),
        },
        live(),
    );
    assert!(board.proposer(late).is_none());
}

#[test]
fn the_stream_shows_each_change_and_ends_with_the_session() {
    let board = board();
    let guest = admit(&board, live());
    let neighbour = admit(&board, live());
    let (initial, updates) = guest.watch().unwrap();
    assert_eq!(initial["threadId"], THREAD);
    assert_eq!(initial["active"], true);
    assert_eq!(
        initial["limits"],
        json!({"pending":3, "textBytes":MAX_TEXT})
    );
    assert_eq!(initial["proposals"], json!([]));
    let mut updates = std::pin::pin!(updates);
    propose(&neighbour, "n", "Not yours").unwrap();
    propose(&guest, "c-1", "Yours").unwrap();
    let next = async_io::block_on(updates.next()).unwrap().unwrap();
    assert_eq!(next["proposals"].as_array().unwrap().len(), 1);
    assert_eq!(next["proposals"][0]["text"], "Yours");
    board.end(guest.session);
    let last = async_io::block_on(updates.next()).unwrap().unwrap();
    assert_eq!(last["active"], false);
    assert_eq!(last["proposals"][0]["state"], "revoked");
    assert!(async_io::block_on(updates.next()).is_none());
    let (ended, rest) = guest.watch().unwrap();
    assert_eq!(ended["active"], false);
    assert!(async_io::block_on(std::pin::pin!(rest).next()).is_none());
}

#[test]
fn only_an_admitted_guest_has_a_proposer() {
    let board = board();
    assert!(board.proposer(Uuid::new_v4()).is_none());
    let guest = admit(&board, live());
    assert!(board.proposer(guest.session).is_some());
    assert_eq!(failure(Fault::Busy, "Full.")["reason"], "busy");
    assert_eq!(
        failure(Fault::Unsupported, "No.")["_tag"],
        "OrbitGuestProposalError"
    );
    assert_eq!(unhex(&"ab".repeat(32)), Some([0xab; 32]));
    assert_eq!(unhex(&"ab".repeat(31)), None);
    assert_eq!(unhex(&"zz".repeat(32)), None);
}
