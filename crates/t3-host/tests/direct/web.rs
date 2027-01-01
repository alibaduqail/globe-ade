use super::*;
use async_tungstenite::tungstenite::{Message, client, client::IntoClientRequest};
use serde_json::{Value, json};
use std::path::Path;
use t3_host::{CredentialKind, Endpoint};

fn start(fixture: &Fixture, dist: &Path) -> std::io::Result<Listener> {
    start_on(fixture, dist, Endpoint::Local, Access::default())
}

fn start_on(
    fixture: &Fixture,
    dist: &Path,
    endpoint: Endpoint,
    access: Access,
) -> std::io::Result<Listener> {
    let endpoint = endpoint
        .prepare()
        .unwrap()
        .with_web_dist(dist)
        .map_err(std::io::Error::other)?;
    Listener::start_on(
        fixture.engine.clone(),
        Options {
            project_id: fixture.shown.id(),
            access,
            token_digest: token_digest(&token()).unwrap(),
        },
        endpoint,
    )
}

fn request(listener: &Listener, target: &str, host: &str, headers: &str) -> (u16, String, Vec<u8>) {
    http(
        listener,
        target,
        &format!("{host}:{}", listener.port()),
        headers,
        "",
    )
}

fn http(
    listener: &Listener,
    target: &str,
    authority: &str,
    headers: &str,
    payload: &str,
) -> (u16, String, Vec<u8>) {
    let port = listener.port();
    let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    socket.set_read_timeout(Some(WAIT)).unwrap();
    let bytes = format!(
        "{target} HTTP/1.1\r\nHost: {authority}\r\n{headers}Content-Length: {}\r\n\r\n{payload}",
        payload.len()
    );
    socket.write_all(bytes.as_bytes()).unwrap();
    let mut response = Vec::new();
    socket.read_to_end(&mut response).unwrap();
    let end = response.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let body = response.split_off(end + 4);
    let head = String::from_utf8(response).unwrap();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, head, body)
}

const LOCAL: &str = "127.0.0.1";
const SESSION: &str = "GET /api/auth/session";
const PAIR: &str = "POST /api/auth/browser-session";
const FETCH: &str = "Sec-Fetch-Site: same-origin\r\n";

fn web_listener(fixture: &Fixture, endpoint: Endpoint) -> Listener {
    let dist = fixture.shown.root.join("browser");
    fs::create_dir_all(dist.join("assets")).unwrap();
    fs::write(dist.join("index.html"), "app").unwrap();
    start_on(
        fixture,
        &dist,
        endpoint,
        Access {
            operate: true,
            ..Default::default()
        },
    )
    .unwrap()
}

fn pair(listener: &Listener, code: &str, headers: &str) -> (u16, String, Vec<u8>) {
    let authority = listener.origin().split_once("://").unwrap().1;
    http(
        listener,
        PAIR,
        authority,
        &format!("Content-Type: application/json\r\n{headers}"),
        &json!({"credential":code}).to_string(),
    )
}

fn issued_cookie(head: &str) -> &str {
    head.lines()
        .find_map(|line| line.strip_prefix("Set-Cookie: "))
        .unwrap()
        .split_once(';')
        .unwrap()
        .0
}

#[test]
fn same_origin_browser_pairs_reads_and_loses_its_socket_on_revocation() {
    let fixture = Fixture::new();
    let listener = web_listener(&fixture, Endpoint::Local);
    let state = |headers: &str| {
        let (status, _, body) = request(&listener, SESSION, LOCAL, &format!("{FETCH}{headers}"));
        assert_eq!(status, 200);
        serde_json::from_slice::<Value>(&body).unwrap()
    };
    let before = state("");
    assert_eq!(before["authenticated"], false);
    assert!(before.get("permissions").is_none());
    assert_eq!(before["auth"]["policy"], "loopback-browser");
    let origin = format!("Origin: {}\r\n", listener.origin());
    let code = listener.issue_pairing_code(Access::default()).unwrap();
    let (status, head, body) = pair(&listener, &code, &origin);
    assert_eq!(status, 200);
    let cookie = issued_cookie(&head);
    let (name, secret) = cookie.split_once('=').unwrap();
    assert_eq!(before["auth"]["sessionCookieName"], name);
    assert!(head.contains("HttpOnly") && head.contains("SameSite=Strict"));
    assert!(head.contains("Path=/") && head.contains("Max-Age=86400"));
    assert!(!head.contains("Domain="));
    let response = serde_json::from_slice::<Value>(&body).unwrap();
    assert_eq!(response["authenticated"], true);
    assert_eq!(response["sessionMethod"], "browser-session-cookie");
    assert_eq!(response["permissions"], json!(["orchestration:read"]));
    assert!(!response.to_string().contains(secret));
    assert!(!response.to_string().contains(&code));
    assert!(response.get("auth").is_none() && response.get("sessionId").is_none());
    let header = format!("Cookie: other=1; {cookie}\r\n");
    let signed_in = state(&header);
    assert_eq!(signed_in["authenticated"], true);
    assert_eq!(signed_in["sessionMethod"], response["sessionMethod"]);
    assert_eq!(signed_in["expiresAt"], response["expiresAt"]);
    assert_eq!(signed_in["permissions"], response["permissions"]);
    assert_eq!(signed_in["auth"]["explicitPermissions"], true);
    let projects = || {
        request(
            &listener,
            "GET /api/projects",
            LOCAL,
            &format!("{FETCH}{header}"),
        )
    };
    let (status, _, body) = projects();
    assert_eq!(status, 200);
    let data = serde_json::from_slice::<Value>(&body).unwrap();
    assert_eq!(data["projects"].as_array().unwrap().len(), 1);
    assert_eq!(data["projects"][0]["id"], fixture.shown.id());

    let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, listener.port())).unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    let mut handshake = format!(
        "ws://{LOCAL}:{}/ws?orchestrationProtocol=2&clientCapabilities=settingsSecretReferences%2ChttpUsageLimitSources&clientSurface=web&frameParts=1&ackWindow=1",
        listener.port()
    )
    .into_client_request()
    .unwrap();
    handshake
        .headers_mut()
        .insert("origin", listener.origin().parse().unwrap());
    handshake
        .headers_mut()
        .insert("cookie", cookie.parse().unwrap());
    let (mut socket, _) = client(handshake, stream).unwrap();
    socket.send(Message::text(r#"{"_tag":"Ping"}"#)).unwrap();
    assert_eq!(
        socket.read().unwrap().into_text().unwrap().as_str(),
        r#"{"_tag":"Pong"}"#
    );
    socket
        .send(Message::text(
            json!({"_tag":"Request","id":1,"tag":"subscribeProjectClones","payload":{}})
                .to_string(),
        ))
        .unwrap();
    let update: Value = serde_json::from_slice(&socket.read().unwrap().into_data()).unwrap();
    assert_eq!(update, json!({"_tag":"Chunk","requestId":1,"values":[[]]}));
    let id = signed_in["sessionId"].as_str().unwrap();
    assert!(listener.revoke(CredentialKind::Session, id).unwrap());
    let closed = socket.get_mut().read_exact(&mut [0; 1]).unwrap_err();
    assert!(matches!(
        closed.kind(),
        std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::ConnectionReset
    ));
    assert_eq!(state(&header), before);
    assert_eq!(projects().0, 401);
    assert_eq!(pair(&listener, &code, &origin).0, 401);
    assert!(
        Client::new(&listener, &token())
            .start(true)
            .threads
            .is_empty()
    );
}

#[test]
fn browser_exchange_requires_an_opted_in_origin_and_a_disposable_grant() {
    let fixture = Fixture::new();
    let direct = fixture.listen(false);
    let code = direct.issue_pairing_code(Access::default()).unwrap();
    let origin = format!("Origin: {}\r\n", direct.origin());
    assert_eq!(pair(&direct, &code, &origin).0, 404);
    assert_eq!(request(&direct, SESSION, LOCAL, FETCH).0, 401);
    assert_eq!(
        direct.credentials(CredentialKind::Pairing).unwrap().len(),
        1
    );

    let server = web_listener(&fixture, Endpoint::Local);
    let origin = format!("Origin: {}\r\n", server.origin());
    let code = server.issue_pairing_code(Access::default()).unwrap();
    for headers in [
        "",
        FETCH,
        "Origin: https://app.t3.codes\r\n",
        "Origin: null\r\n",
        "Origin: http://127.0.0.1:1\r\n",
    ] {
        assert_eq!(pair(&server, &code, headers).0, 403);
    }
    assert_eq!(pair(&server, &token(), &origin).0, 401);
    let bad = format!("{origin}Authorization: Bearer {}\r\n", token());
    assert_eq!(pair(&server, &code, &bad).0, 403);
    let (status, head, _) = pair(&server, &code, &origin);
    assert_eq!(status, 200);
    let direct_pair =
        |grant: &str| Client::from_connection(Connection::pair(server.origin(), grant).unwrap());
    assert!(matches!(
        direct_pair(&code).next(),
        Event::Disconnected(Error::Authentication)
    ));
    let direct_code = server.issue_pairing_code(Access::default()).unwrap();
    assert!(direct_pair(&direct_code).start(false).threads.is_empty());
    assert_eq!(pair(&server, &direct_code, &origin).0, 401);
    let cookie = issued_cookie(&head);
    let (name, raw) = cookie.split_once('=').unwrap();
    let header = format!("Cookie: {cookie}\r\n");
    let projects = |headers: &str| request(&server, "GET /api/projects", LOCAL, headers).0;
    assert_eq!(projects(&header), 401);
    assert_eq!(
        projects(&format!("Origin: https://app.t3.codes\r\n{header}")),
        401
    );
    assert_eq!(
        projects(&format!("Sec-Fetch-Site: same-site\r\n{header}")),
        403
    );
    assert_eq!(
        projects(&format!("{FETCH}Cookie: {cookie}; {cookie}\r\n")),
        400
    );
    assert_eq!(
        projects(&format!("{FETCH}Cookie: {name}={}\r\n", token())),
        401
    );
    assert_eq!(
        projects(&format!("{FETCH}Authorization: Bearer {raw}\r\n{header}")),
        401
    );
    assert_eq!(projects(&format!("{FETCH}{header}")), 200);
    assert_eq!(
        request(
            &server,
            "GET /ws?orchestrationProtocol=2",
            LOCAL,
            &format!("{FETCH}{header}")
        )
        .0,
        401
    );
    assert_eq!(
        request(
            &server,
            "GET /ws?orchestrationProtocol=2",
            LOCAL,
            &format!("Origin: https://app.t3.codes\r\n{header}")
        )
        .0,
        403
    );
    assert_eq!(
        request(
            &server,
            "POST /api/auth/websocket-ticket/rpc",
            LOCAL,
            &format!("{origin}{header}")
        )
        .0,
        401
    );
}

#[test]
fn pairing_again_replaces_only_the_previous_browser_grant_and_keeps_guest_expiry() {
    let fixture = Fixture::new();
    let listener = web_listener(
        &fixture,
        Endpoint::Proxy {
            origin: "https://globe.example:8443".into(),
            port: 0,
        },
    );
    let origin = format!("Origin: {}\r\n", listener.origin());
    let code = listener
        .issue_pairing_code(Access {
            operate: true,
            ..Default::default()
        })
        .unwrap();
    let (status, head, body) = pair(&listener, &code, &origin);
    assert_eq!(status, 200);
    assert!(head.contains("; Secure") && head.contains("Set-Cookie: __Host-orbit_direct_8443="));
    let first = issued_cookie(&head);
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["permissions"],
        json!(["orchestration:read", "orchestration:operate"])
    );
    let get = |cookie: &str| {
        let (status, _, body) = http(
            &listener,
            SESSION,
            "globe.example:8443",
            &format!("{FETCH}Cookie: {cookie}\r\n"),
            "",
        );
        assert_eq!(status, 200);
        serde_json::from_slice::<Value>(&body).unwrap()
    };
    let headers = format!("{origin}Cookie: {first}\r\n");
    assert_eq!(pair(&listener, &code, &headers).0, 401);
    assert_eq!(get(first)["authenticated"], true);
    let other = listener.issue_session(Access::default(), 60).unwrap();
    let guest = listener.issue_guest_code().unwrap();
    let (status, head, _) = pair(&listener, &guest, &headers);
    assert_eq!(status, 200);
    assert!(head.contains("Max-Age=900"));
    assert_eq!(get(first)["authenticated"], false);
    let next = get(issued_cookie(&head));
    assert_eq!(next["permissions"], json!(["orchestration:read"]));
    let entries = listener.credentials(CredentialKind::Session).unwrap();
    assert_eq!(entries.len(), 2);
    assert!(
        entries
            .iter()
            .any(|row| row.guest && row.id == next["sessionId"])
    );
    assert!(entries.iter().any(|row| row.id == other.credential.id));
}

#[test]
fn sign_out_cannot_target_another_tab_or_clear_a_replacement_cookie() {
    let fixture = Fixture::new();
    let listener = web_listener(&fixture, Endpoint::Local);
    let origin = format!("Origin: {}\r\n", listener.origin());
    let guest = listener.issue_guest_code().unwrap();
    let (status, head, _) = pair(&listener, &guest, &origin);
    assert_eq!(status, 200);
    let cookie = format!("Cookie: {}\r\n", issued_cookie(&head));
    let get = || request(&listener, SESSION, LOCAL, &format!("{FETCH}{cookie}"));
    let (_, features, state) = get();
    assert!(features.contains("guest-v1"));
    assert!(!features.contains("saved-changes-v1"));
    let session: Value = serde_json::from_slice(&state).unwrap();
    let other = listener.issue_session(Access::default(), 60).unwrap();
    let logout = |headers: &str, id: &Value| {
        http(
            &listener,
            "POST /api/auth/browser-logout",
            &format!("{LOCAL}:{}", listener.port()),
            &format!("Content-Type: application/json\r\n{cookie}{headers}"),
            &json!({"sessionId":id}).to_string(),
        )
    };
    for (headers, id) in [
        (String::new(), session["sessionId"].clone()),
        (
            "Origin: https://example.invalid\r\n".into(),
            session["sessionId"].clone(),
        ),
        (origin.clone(), json!(other.credential.id)),
        (
            format!("{origin}Authorization: Bearer {}\r\n", other.token),
            session["sessionId"].clone(),
        ),
    ] {
        let (status, head, _) = logout(&headers, &id);
        assert!(status >= 400);
        assert!(!head.contains("Set-Cookie:"));
        assert_eq!(get().2, state);
    }
    let (status, head, body) = logout(&origin, &session["sessionId"]);
    assert_eq!(status, 200);
    assert!(head.contains("Max-Age=0; HttpOnly; SameSite=Strict"));
    assert_eq!(
        issued_cookie(&head),
        format!(
            "{}=",
            session["auth"]["sessionCookieName"].as_str().unwrap()
        )
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap(),
        json!({"authenticated":false})
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&get().2).unwrap()["authenticated"],
        false
    );
    assert_eq!(logout(&origin, &session["sessionId"]).0, 401);
    let remaining = listener.credentials(CredentialKind::Session).unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, other.credential.id);
}

#[test]
fn only_an_opted_in_listener_serves_the_app_and_its_history_routes() {
    let fixture = Fixture::new();
    let dist = fixture.shown.root.join("dist");
    fs::create_dir_all(dist.join("assets")).unwrap();
    fs::write(dist.join("index.html"), "<main>app</main>").unwrap();
    assert_eq!(request(&fixture.listen(false), "GET /", LOCAL, "").0, 404);
    let server = start(&fixture, &dist).unwrap();
    for target in [
        "GET /",
        "GET /index.html",
        "GET /pair",
        "GET /settings/connections/",
        "GET /threads/env-1/mcp%3A1?view=chat",
        "GET /linked/via/server/thread",
    ] {
        let (status, head, body) = request(&server, target, LOCAL, "");
        assert_eq!(status, 200, "{target}");
        assert!(head.contains("Content-Type: text/html; charset=utf-8"));
        assert!(head.contains("Content-Security-Policy: frame-ancestors 'none'"));
        assert!(head.contains("Referrer-Policy: no-referrer"));
        assert_eq!(body, b"<main>app</main>");
    }
}

#[test]
fn build_assets_keep_their_bytes_and_mime_types() {
    let fixture = Fixture::new();
    let dist = fixture.shown.root.join("dist");
    fs::create_dir_all(dist.join("assets/pdfjs-1.2")).unwrap();
    fs::write(dist.join("index.html"), "app").unwrap();
    let assets = [
        ("assets/main.js", "text/javascript"),
        ("assets/theme.css", "text/css"),
        ("assets/pdfjs-1.2/codec.wasm", "application/wasm"),
        ("assets/Mono+Regular.woff2", "font/woff2"),
        ("favicon-32x32.png", "image/png"),
        ("manifest.webmanifest", "application/manifest+json"),
        ("third-party-licenses.json", "application/json"),
    ];
    let bytes = [0, 255, 13, 10, 1];
    for (name, _) in assets {
        fs::write(dist.join(name), bytes).unwrap();
    }
    let server = start(&fixture, &dist).unwrap();
    let origin = format!("Origin: {}\r\n", server.origin());
    for (name, mime) in assets {
        let (status, head, body) = request(&server, &format!("GET /{name}?v=1"), LOCAL, &origin);
        assert_eq!(status, 200, "{name}");
        assert!(head.contains(&format!("Content-Type: {mime}")));
        assert!(head.contains("X-Content-Type-Options: nosniff"));
        assert!(head.contains("Cross-Origin-Resource-Policy: same-origin"));
        assert_eq!(body, bytes);
    }
    let (status, head, body) = request(&server, "HEAD /assets/main.js", LOCAL, "");
    assert_eq!(status, 200);
    assert!(head.contains("Content-Length: 5\r\n"));
    assert!(body.is_empty());
}

#[test]
fn rebuilds_can_replace_assets_without_switching_the_trusted_root() {
    let f = Fixture::new();
    let dist = f.shown.root.join("build");
    let assets = dist.join("assets");
    fs::create_dir_all(&assets).unwrap();
    fs::write(dist.join("index.html"), "page").unwrap();
    fs::write(assets.join("app.js"), "before").unwrap();
    let server = start(&f, &dist).unwrap();
    let page = || request(&server, "GET /assets/app.js", LOCAL, "");
    assert_eq!(page().2, b"before");
    fs::rename(&assets, dist.join("old")).unwrap();
    assert_eq!(page().0, 404);
    fs::write(f.hidden.root.join("app.js"), "private").unwrap();
    std::os::unix::fs::symlink(&f.hidden.root, &assets).unwrap();
    assert_eq!(page().0, 404);
    fs::remove_file(&assets).unwrap();
    fs::create_dir(&assets).unwrap();
    fs::write(assets.join("app.js"), "after").unwrap();
    assert_eq!(page().2, b"after");
    fs::rename(&dist, f.shown.root.join("moved")).unwrap();
    fs::create_dir_all(&assets).unwrap();
    fs::write(assets.join("app.js"), "untrusted").unwrap();
    assert_eq!(page().2, b"after");
}

#[test]
fn the_app_cannot_shadow_protocol_routes_or_disclose_private_files() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new();
    let dist = fixture.shown.root.join("dist");
    let assets = dist.join("assets");
    fs::create_dir_all(&assets).unwrap();
    fs::write(dist.join("index.html"), "app").unwrap();
    let profile = fixture.engine.archive().unwrap().root().to_owned();
    let secret = profile.join("private.js");
    fs::write(&secret, token()).unwrap();
    fs::write(dist.join("spaces.json"), token()).unwrap();
    fs::write(assets.join(".hidden.js"), token()).unwrap();
    fs::write(assets.join("credentials.json"), token()).unwrap();
    symlink(&secret, assets.join("linked.js")).unwrap();
    symlink(&profile, assets.join("folder")).unwrap();
    fs::hard_link(&secret, assets.join("alias.js")).unwrap();
    fs::File::create(assets.join("large.js"))
        .unwrap()
        .set_len(128 << 20)
        .unwrap();
    let server = start(&fixture, &dist).unwrap();
    for path in [
        "/api",
        "/api/unknown?test",
        "/oauth/unknown",
        "/ws",
        "/mcp/unknown",
        "/.well-known/other",
        "/assets",
        "/assets/missing",
        "/assets/missing.js",
        "/missing.css",
        "/spaces.json",
        "/assets/credentials.json",
        "/assets/.hidden.js",
        "/assets/%2ehidden.js",
        "/assets/../index.html",
        "/assets/%2e%2e/index.html",
        "/assets/folder/private.js",
        "/assets/linked.js",
        "/assets/alias.js",
        "/assets/large.js",
        "/%61pi/unknown",
        "/a%2fb",
        "//other",
    ] {
        let (status, _, body) = request(
            &server,
            &format!("GET {path}"),
            LOCAL,
            "Accept: text/html\r\n",
        );
        assert_eq!(status, 404, "{path}");
        assert!(body.is_empty(), "{path}");
    }
    assert_eq!(request(&server, "GET /api/projects", LOCAL, "").0, 401);
    assert_eq!(request(&server, "POST /pair", LOCAL, "").0, 404);
    let (status, head, body) = request(
        &server,
        &format!("GET /pair?token={}", token()),
        LOCAL,
        &format!("Authorization: Bearer {}\r\n", token()),
    );
    assert_eq!(status, 200);
    assert_eq!(body, b"app");
    assert!(!head.contains(&token()));
    assert!(!head.to_ascii_lowercase().contains("set-cookie:"));
}

#[test]
fn the_app_keeps_the_listeners_host_and_origin_checks() {
    let fixture = Fixture::new();
    let dist = fixture.shown.root.join("dist");
    fs::create_dir_all(dist.join("assets")).unwrap();
    fs::write(dist.join("index.html"), "app").unwrap();
    let server = start(&fixture, &dist).unwrap();
    assert_eq!(request(&server, "GET /", "other.invalid", "").0, 403);
    for origin in ["https://other.invalid", "https://app.t3.codes", "null"] {
        let headers = format!("Origin: {origin}\r\n");
        assert_eq!(request(&server, "GET /", LOCAL, &headers).0, 403);
    }
    let (status, head, _) = request(
        &server,
        "GET /.well-known/t3/environment",
        LOCAL,
        "Origin: https://app.t3.codes\r\n",
    );
    assert_eq!(status, 200);
    assert!(head.contains("Content-Type: application/json"));
}

#[test]
fn startup_rejects_a_profile_or_an_incomplete_build() {
    let fixture = Fixture::new();
    let profile = fixture.engine.archive().unwrap().root().to_owned();
    for dist in [
        profile.clone(),
        profile.join("web"),
        profile.parent().unwrap().to_owned(),
    ] {
        fs::create_dir_all(dist.join("assets")).unwrap();
        fs::write(dist.join("index.html"), "app").unwrap();
        assert!(start(&fixture, &dist).is_err());
    }
    let dist = fixture.shown.root.join("dist");
    fs::create_dir_all(dist.join("assets")).unwrap();
    assert!(start(&fixture, &dist).is_err());
    std::os::unix::fs::symlink(profile.join("index.html"), dist.join("index.html")).unwrap();
    assert!(start(&fixture, &dist).is_err());
}
