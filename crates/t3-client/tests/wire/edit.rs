use super::{
    Client, Server, Socket, TOKEN, chunk, environment, request, send, success, summary,
    thread_snapshot,
};
use serde_json::{Value, json};
use std::{sync::Arc, thread};
use t3_client::{
    Checkout, Command, Config, Connection, Error, Event, FileRequest, FileSave, Files, Preview,
    Read,
};

const PATH: &str = "src/🦀.rs";
const FILES: &[&str] = &["orchestration:read", "filesystem:read", "filesystem:write"];
const BOTH: &[&str] = &[
    "orchestration:read",
    "orchestration:operate",
    "filesystem:read",
    "filesystem:write",
];

fn open(server: &Server, grants: &[&str], public: &str, private: &str) -> (Socket, Value) {
    let mut descriptor = environment();
    descriptor["serverVersion"] = json!(public);
    server.http(
        "GET /.well-known/t3/environment",
        "200 OK",
        descriptor.clone(),
    );
    let socket = server.session(json!({"authenticated":true,"permissions":grants,"scopes":BOTH}));
    descriptor["serverVersion"] = json!(private);
    let (mut socket, shell) = Server::configure(socket, descriptor);
    let open = request(&mut socket);
    assert_eq!(open["tag"], "orchestration.subscribeThread");
    chunk(&mut socket, &open["id"], json!([thread_snapshot()]));
    (socket, shell)
}

fn connect(host: &str) -> (Client, Config, Checkout) {
    let client = Client::new(Connection::connect(host, TOKEN).expect("connect"));
    let Event::Config(config) = client.next() else {
        panic!("config")
    };
    let Event::Shell(shell) = client.next() else {
        panic!("shell")
    };
    client.command(Command::Open("t".into()));
    assert!(matches!(client.next(), Event::Thread(_)));
    (client, config, shell.checkout("t").expect("checkout"))
}

fn serve_text(
    socket: &mut Socket,
    path: &str,
    text: &str,
    bytes: usize,
    truncated: bool,
    read_only: bool,
) {
    let read = request(socket);
    assert_eq!(read["tag"], "projects.readFile");
    assert_eq!(
        read["payload"],
        json!({"cwd":"/fixture","relativePath":path})
    );
    success(
        socket,
        &read["id"],
        json!({
            "relativePath":path,"contents":text,"byteLength":bytes,"truncated":truncated,"readOnly":read_only
        }),
    );
}

fn read(client: &Client, checkout: &Checkout, path: &str) -> Arc<Files> {
    client.command(Command::Files(FileRequest {
        checkout: checkout.clone(),
        operation: Read::Open(path.into()),
    }));
    let Event::Files {
        result: Ok(files), ..
    } = client.next()
    else {
        panic!("preview")
    };
    files
}

fn preview(files: &Files) -> &Preview {
    let Files::Text(file) = files else {
        panic!("text")
    };
    file
}

fn save(client: &Client, checkout: &Checkout, contents: &str) -> FileSave {
    let files = read(client, checkout, PATH);
    let save = FileSave::new(checkout, preview(&files), contents).expect("edit");
    client.command(Command::SaveFile(save.clone()));
    save
}

fn saved(client: &Client, expected: &FileSave) -> Result<Arc<Files>, Error> {
    let Event::FileSaved { request, result } = client.next() else {
        panic!("file save result")
    };
    assert!(request == *expected);
    result
}

#[test]
fn saving_needs_both_grants_and_conditional_writes_on_both_descriptors() {
    let read_only = &["orchestration:read", "filesystem:read"][..];
    let write_only = &["orchestration:read", "filesystem:write"][..];
    for (grants, public, private) in [
        (read_only, "0.1.18", "0.1.18"),
        (write_only, "0.1.18", "0.1.18"),
        (FILES, "0.1.17", "0.1.18"),
        (FILES, "0.1.18", "0.1.17"),
        (FILES, "0.1.18", "0.1.18-rc.1"),
        (FILES, "unknown", "0.1.18"),
    ] {
        let server = Server::listen();
        let host = server.endpoint();
        let peer = thread::spawn(move || {
            let (mut socket, _) = open(&server, grants, public, private);
            if grants.contains(&"filesystem:read") {
                serve_text(&mut socket, PATH, "before\n", 7, false, false);
            }
            assert_eq!(request(&mut socket)["_tag"], "Interrupt");
        });
        let (client, config, checkout) = connect(&host);
        assert!(!config.can_write_files);
        assert_eq!(config.can_read_files, grants.contains(&"filesystem:read"));
        if config.can_read_files {
            let request = save(&client, &checkout, "replacement\n");
            assert!(matches!(
                saved(&client, &request),
                Err(Error::PermissionDenied)
            ));
        }
        client.command(Command::Close);
        peer.join().expect("server");
    }
}

#[test]
fn conditional_saves_use_t3_utf16_revisions_and_preserve_both_bom_conventions() {
    // Fixed outputs of packages/shared/src/fileContentRevision.ts on the wire strings below.
    for (mark, revision, next) in [
        (
            "\u{feff}",
            "12:e66548e52cdd137e830127f877591889aeee76737e239618f8b5e9922df6d820",
            "12:f9e4f5b28739c3545c8728aef31d6c82ef4b792da89cd6cef7f41e3256ec0edd",
        ),
        (
            "",
            "11:04a2e4985c37cfbe54b4f52d4fd1d22cf66f388322eda6ac272efff31825f843",
            "11:4d11e66b01e71786e1de6bc325a7a1cdac45335f5d54512951ae226b7abd8019",
        ),
    ] {
        let server = Server::listen();
        let host = server.endpoint();
        let peer = thread::spawn(move || {
            let (mut socket, _) = open(&server, FILES, "0.1.18", "0.1.18");
            serve_text(
                &mut socket,
                PATH,
                &format!("{mark}Rust 🦀\r\n\r\n"),
                16,
                false,
                false,
            );
            for (expected, body) in [(revision, "Edit 🦀\r\n\r\n"), (next, "Second\r\n")] {
                let write = request(&mut socket);
                assert_eq!(write["tag"], "projects.writeFile");
                assert_eq!(
                    write["payload"],
                    json!({
                        "cwd":"/fixture","relativePath":PATH,"contents":format!("{mark}{body}"),
                        "ifRevisions":[expected]
                    })
                );
                success(&mut socket, &write["id"], json!({"relativePath":PATH}));
            }
        });
        let (client, config, checkout) = connect(&host);
        assert!(config.can_write_files && !config.can_operate);
        let files = read(&client, &checkout, PATH);
        let original = preview(&files);
        assert_eq!(original.edit_text().as_deref(), Some("Rust 🦀\n\n"));
        assert_eq!(original.contents(), format!("{mark}Rust 🦀\r\n\r\n"));
        let first = FileSave::new(&checkout, original, "Edit 🦀\n\n").expect("edit");
        client.command(Command::SaveFile(first.clone()));
        let files = saved(&client, &first).expect("save");
        let updated = preview(&files);
        assert_eq!(updated.bytes, 16);
        assert_eq!(updated.contents(), format!("{mark}Edit 🦀\r\n\r\n"));
        assert_eq!(updated.edit_text().as_deref(), Some("Edit 🦀\n\n"));
        let second = FileSave::new(&checkout, updated, "Second\n").expect("next edit");
        client.command(Command::SaveFile(second.clone()));
        let files = saved(&client, &second).expect("second save");
        assert_eq!(preview(&files).bytes, 11);
        assert_eq!(preview(&files).contents(), format!("{mark}Second\r\n"));
        peer.join().expect("server");
    }
}

#[test]
fn a_conflict_or_bad_reply_needs_a_new_read_and_cannot_acknowledge_chat() {
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        let (mut socket, _) = open(&server, BOTH, "0.3.0", "0.3.0");
        serve_text(&mut socket, PATH, "before\n", 7, false, false);
        let write = request(&mut socket);
        assert_eq!(write["tag"], "projects.writeFile");
        assert_eq!(
            write["payload"],
            json!({
                "cwd":"/fixture","relativePath":PATH,"contents":"after\n",
                "ifRevisions":["7:9160d4be34c8695bd172a76c7c7966587ea5a4d991ad22c87b2b91af54aa9ebb"]
            })
        );
        let chat = request(&mut socket);
        assert_eq!(chat["tag"], "orchestration.dispatchCommand");
        send(
            &mut socket,
            json!({"_tag":"Exit","requestId":write["id"],"exit":{
                "_tag":"Failure","cause":[{"_tag":"Fail","error":{
                    "_tag":"ProjectWriteFileError","failure":"changed_on_disk","relativePath":PATH,
                    "message":"private detail"
                }}]
            }}),
        );
        success(&mut socket, &chat["id"], json!({"sequence":104}));

        serve_text(&mut socket, PATH, "new\n", 4, false, false);
        let second = request(&mut socket);
        assert_eq!(second["tag"], "projects.writeFile");
        success(&mut socket, &write["id"], json!({"relativePath":PATH}));
        success(&mut socket, &second["id"], json!({"relativePath":"other"}));

        serve_text(&mut socket, PATH, "new\n", 4, false, false);
        let third = request(&mut socket);
        let chat = request(&mut socket);
        assert_eq!(third["tag"], "projects.writeFile");
        assert_eq!(chat["tag"], "orchestration.dispatchCommand");
        success(&mut socket, &third["id"], json!({"sequence":105}));
        success(&mut socket, &chat["id"], json!({"relativePath":PATH}));
    });
    let (client, config, checkout) = connect(&host);
    assert!(config.can_operate && config.can_write_files);
    let interrupt = || {
        client.command(Command::Interrupt {
            thread_id: "t".into(),
            run_id: "run-1".into(),
        })
    };
    let first = save(&client, &checkout, "after\n");
    interrupt();
    assert!(matches!(saved(&client, &first), Err(Error::FileChanged)));
    assert!(matches!(client.next(), Event::Accepted { thread_id } if thread_id == "t"));
    client.command(Command::SaveFile(first.clone()));
    assert!(matches!(saved(&client, &first), Err(Error::StaleSelection)));
    let second = save(&client, &checkout, "another\n");
    assert!(matches!(saved(&client, &second), Err(Error::Protocol)));
    client.command(Command::SaveFile(second.clone()));
    assert!(matches!(
        saved(&client, &second),
        Err(Error::StaleSelection)
    ));
    let third = save(&client, &checkout, "last\n");
    interrupt();
    assert!(matches!(saved(&client, &third), Err(Error::Protocol)));
    assert!(matches!(client.next(), Event::Error(Error::Uncertain)));
    peer.join().expect("server");
}

#[test]
fn checkout_changes_invalidate_a_save_before_dispatch_and_before_confirmation() {
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        let (mut socket, shell) = open(&server, FILES, "0.3.0", "0.3.0");
        serve_text(&mut socket, PATH, "before\n", 7, false, false);
        let mut row = summary("t");
        row["branch"] = json!("next");
        chunk(
            &mut socket,
            &shell,
            json!([{
                "kind":"thread.updated","location":"active","sequence":101,"thread":row
            }]),
        );
        serve_text(&mut socket, PATH, "before\n", 7, false, false);
        let write = request(&mut socket);
        assert_eq!(write["tag"], "projects.writeFile");
        let back = row.clone();
        row["worktreePath"] = json!("/different");
        chunk(
            &mut socket,
            &shell,
            json!([{
                "kind":"thread.updated","location":"active","sequence":102,"thread":row
            }, {
                "kind":"thread.updated","location":"active","sequence":103,"thread":back
            }]),
        );
        success(&mut socket, &write["id"], json!({"relativePath":PATH}));
    });
    let (client, _, old) = connect(&host);
    let files = read(&client, &old, PATH);
    let Event::Shell(shell) = client.next() else {
        panic!("new branch")
    };
    let new = shell.checkout("t").expect("new checkout");
    assert!(matches!(
        FileSave::new(&new, preview(&files), "mine"),
        Err(Error::StaleSelection)
    ));
    let stale = FileSave::new(&old, preview(&files), "mine").expect("original checkout");
    client.command(Command::SaveFile(stale.clone()));
    assert!(matches!(saved(&client, &stale), Err(Error::StaleSelection)));
    let next = save(&client, &new, "another\n");
    assert!(
        matches!(client.next(), Event::Shell(shell) if shell.checkout("t").as_ref()==Some(&new))
    );
    assert!(matches!(saved(&client, &next), Err(Error::StaleSelection)));
    peer.join().expect("server");
}

#[test]
fn a_lost_acknowledgement_cannot_be_replayed_on_another_connection() {
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        let (mut socket, _) = open(&server, FILES, "0.3.0", "0.3.0");
        serve_text(&mut socket, PATH, "before\n", 7, false, false);
        assert_eq!(request(&mut socket)["tag"], "projects.writeFile");
        drop(socket);
        let (mut socket, _) = open(&server, FILES, "0.3.0", "0.3.0");
        assert_eq!(request(&mut socket)["_tag"], "Interrupt");
    });
    let (client, _, checkout) = connect(&host);
    let pending = save(&client, &checkout, "mine\n");
    assert!(matches!(client.next(), Event::Disconnected(Error::Closed)));
    let (fresh, _, current) = connect(&host);
    assert_eq!(checkout, current);
    fresh.command(Command::SaveFile(pending.clone()));
    assert!(matches!(
        saved(&fresh, &pending),
        Err(Error::StaleSelection)
    ));
    fresh.command(Command::Close);
    peer.join().expect("server");
}

#[test]
fn only_complete_text_can_be_edited_and_saved_within_the_encoded_limits() {
    let cases = [
        ("truncated", "text", 4, true, false),
        ("outside", "text", 4, false, true),
        ("short", "text", 3, false, false),
        ("long", "text", 5, false, false),
        ("two-marks", "\u{feff}text", 10, false, false),
        ("mixed", "a\r\nb\n", 5, false, false),
        ("bare-cr", "a\rb", 3, false, false),
        ("binary", "a\0b", 3, false, false),
        ("nested/.GIT/config", "a", 1, false, false),
        ("git~1/hooks/x", "a", 1, false, false),
        ("nested/.git. /x", "a", 1, false, false),
        (r"folder\other", "a", 1, false, false),
    ];
    let server = Server::listen();
    let host = server.endpoint();
    let peer = thread::spawn(move || {
        let (mut socket, _) = open(&server, FILES, "0.1.18", "0.1.18");
        for (path, text, bytes, truncated, read_only) in cases {
            serve_text(&mut socket, path, text, bytes, truncated, read_only);
        }
        let packed = "x".repeat(10_001);
        let large = format!("{}\n", "a".repeat(8191)).repeat(64) + "x";
        for body in [packed, large, "\n".repeat(100_001)] {
            serve_text(&mut socket, PATH, &body, body.len(), false, false);
        }
        serve_text(&mut socket, PATH, "\r\n", 2, false, false);
        serve_text(&mut socket, PATH, "", 0, false, false);
        assert_eq!(request(&mut socket)["_tag"], "Interrupt");
    });
    let (client, _, checkout) = connect(&host);
    for path in cases.iter().map(|case| case.0).chain([PATH; 3]) {
        let files = read(&client, &checkout, path);
        let file = preview(&files);
        assert!(file.edit_text().is_none(), "{path}");
        assert!(matches!(
            FileSave::new(&checkout, file, "mine"),
            Err(Error::InvalidFile)
        ));
    }
    let files = read(&client, &checkout, PATH);
    let file = preview(&files);
    let limit = format!("{}\n", "a".repeat(8191)).repeat(64);
    assert_eq!(file.edit_text().as_deref(), Some("\n"));
    for invalid in [
        "a\r\n",
        "x\0",
        "\u{feff}text",
        &"x".repeat(10_001),
        &"\n".repeat(100_001),
        &limit,
    ] {
        assert!(matches!(
            FileSave::new(&checkout, file, invalid),
            Err(Error::InvalidFile)
        ));
    }
    let mut files = read(&client, &checkout, PATH);
    let Files::Text(empty) = Arc::get_mut(&mut files).expect("single preview") else {
        panic!("text")
    };
    assert_eq!(empty.edit_text().as_deref(), Some(""));
    assert!(FileSave::new(&checkout, empty, &limit).is_ok());
    empty.path = "another-file".into();
    assert!(matches!(
        FileSave::new(&checkout, empty, "mine"),
        Err(Error::InvalidFile)
    ));
    client.command(Command::Close);
    peer.join().expect("server");
}
