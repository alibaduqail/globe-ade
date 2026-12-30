//! One test desktop, its agent host and an independent Rust T3 client.
use super::{Panel, Served, until};
use crate::shell::tests::click;
use gpui::{ClipboardItem, TestAppContext, VisualTestContext, px, size};
use std::{
    net::{SocketAddr, TcpStream},
    time::Duration,
};
use t3_client::{Connection, Event};

#[track_caller]
fn wait(w: &mut VisualTestContext, selector: &'static str) {
    until(w, |w| {
        w.executor().advance_clock(Duration::from_millis(20));
        w.debug_bounds(selector).is_some()
    });
}

fn clipboard(w: &mut VisualTestContext) -> String {
    w.read_from_clipboard().unwrap().text().unwrap()
}

fn copy(w: &mut VisualTestContext, selector: &'static str) -> String {
    wait(w, selector);
    click(w, selector);
    w.run_until_parked();
    clipboard(w)
}

fn session(w: &mut VisualTestContext, files: bool) -> (Connection, SocketAddr, String) {
    w.write_to_clipboard(ClipboardItem::new_string("not shared".into()));
    click(w, "local-server-start");
    wait(w, "local-server-address");
    assert!(clipboard(w) == "not shared");
    let address = copy(w, "local-server-address");
    let socket: SocketAddr = address.strip_prefix("http://").unwrap().parse().unwrap();
    assert!(socket.ip().is_loopback());
    let token = copy(w, "local-server-token");
    assert!(token.len() == 64 && token.bytes().all(|c| c.is_ascii_hexdigit()));
    let link = Connection::connect(&address, &token).unwrap();
    let mut ready = false;
    until(w, |_| {
        while let Ok(event) = link.events().try_recv() {
            match event {
                Event::Config(grants) => {
                    assert!(!grants.can_operate && !grants.can_use_terminal);
                    assert_eq!(grants.can_read_files, files);
                    ready = true;
                }
                Event::Shell(view) => {
                    assert!(ready);
                    assert_eq!(view.projects.len(), 1);
                    return true;
                }
                Event::Error(_) | Event::Disconnected(_) => panic!("direct connection failed"),
                _ => {}
            }
        }
        false
    });
    (link, socket, token)
}

#[gpui::test]
fn the_window_owns_the_local_server_and_only_copies_the_requested_credential(
    cx: &mut TestAppContext,
) {
    let served = Served::new();
    let host_lock = std::fs::File::create(served.dir.path().join("lock")).unwrap();
    host_lock.try_lock().unwrap();
    globe_host::serve_window_for_test(&served.engine);
    let (shell, w) = served.open(cx);
    w.simulate_resize(size(px(1200.), px(880.)));
    let project = served.engine.spaces()[0].id();
    until(w, |_| served.engine.service_ready(&project));

    // Opening and leaving Settings does not save broader grants.
    w.update(|window, cx| {
        shell.update(cx, |s, cx| s.open_panel(Panel::LocalServer, window, cx));
    });
    wait(w, "local-server-terminal");
    click(w, "local-server-terminal");
    click(w, "done");
    w.simulate_keystrokes("secondary-k");
    w.simulate_input("Local server");
    w.simulate_keystrokes("enter");
    wait(w, "local-server-start");
    let (client, socket, first) = session(w, false);
    click(w, "local-server-pair");
    until(w, |w| {
        clipboard(w).starts_with(&format!("http://{socket}/pair#token="))
    });
    assert!(!clipboard(w).contains(&first));
    click(w, "local-server-guest");
    until(w, |w| {
        clipboard(w).starts_with("https://app.t3.codes/pair?host=")
    });
    assert!(!clipboard(w).contains(&first));

    click(w, "done");
    wait(w, "local-server-note");
    click(w, "local-server-note");
    wait(w, "local-server-stop");
    click(w, "local-server-stop");
    w.run_until_parked();
    assert!(
        w.debug_bounds("local-server-token").is_none(),
        "the Stop button did not retire the active token"
    );
    wait(w, "local-server-start");
    assert!(TcpStream::connect_timeout(&socket, Duration::from_secs(1)).is_err());
    until(w, |_| client.events().is_closed());

    click(w, "local-server-files");
    let (_client, second, next) = session(w, true);
    assert!(first != next, "stopping must retire the token");
    served.cut();
    until(w, |w| w.debug_bounds("local-server-token").is_none());
    until(w, |_| {
        TcpStream::connect_timeout(&second, Duration::from_millis(50)).is_err()
    });
}
