//! Keep this test in its own process. On macOS a child started by another
//! test can hold a copy of the listening socket until exec.

mod common;

use common::{Computer, TEXT, replay};
use std::{
    io::ErrorKind,
    net::{Ipv4Addr, TcpStream},
};

#[test]
fn stopping_closes_the_port_and_every_connection() {
    let mut computer = Computer::new(&replay(TEXT, &[]));
    let (mut phone, _) = computer.pair();
    let mut unsigned = computer.connect();
    let port = computer.listener().port();
    computer.stop_listening();
    let reconnect = TcpStream::connect((Ipv4Addr::LOCALHOST, port));
    assert_eq!(phone.farewell(), None);
    assert_eq!(unsigned.farewell(), None);
    assert_eq!(
        reconnect.expect_err("the port stayed open").kind(),
        ErrorKind::ConnectionRefused
    );
}
