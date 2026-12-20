//! Criterion 1. Started with a valid file, the server prints
//! `http://127.0.0.1:<port>` as the first line of its output, answers
//! `GET /health`, and accepts connections on `127.0.0.1` only.

mod common;

use std::net::{IpAddr, Ipv6Addr, SocketAddr, TcpStream, UdpSocket};
use std::process::Stdio;
use std::time::Duration;

use common::{ConfigFile, Running, get, port_of};
use serde_json::json;

const VALID: &str = "format: mavai-mock-lm/1\nmodels:\n  mock/echo:\n    rules:\n      - answer: { text: \"Hello.\" }\n";

#[test]
fn the_first_line_of_standard_output_is_the_address_and_nothing_else() {
    let file = ConfigFile::holding(VALID);
    let mut server = Running::start(&["--config", file.path()], Stdio::piped());
    let line = server.first_line().expect("the server prints its address");
    // `port_of` checks the whole line: the scheme, 127.0.0.1, a port, and
    // nothing before or after.
    let port = port_of(&line);
    assert_ne!(port, 0);
}

#[test]
fn health_answers_ok_as_soon_as_the_address_is_printed() {
    let (_server, port) = Running::serving(VALID);
    let answer = get(port, "/health");
    assert_eq!(answer.status, 200);
    assert_eq!(answer.json(), json!({ "status": "ok" }));
}

#[test]
fn two_servers_started_together_each_take_a_free_port_of_their_own() {
    let (_one, first) = Running::serving(VALID);
    let (_two, second) = Running::serving(VALID);
    assert_ne!(first, second);
    assert_eq!(get(first, "/health").status, 200);
    assert_eq!(get(second, "/health").status, 200);
}

/// An address of this machine that is not the loopback address, if it has
/// one: the address it would send from to reach another network. Nothing
/// is sent to find it.
fn another_address_of_this_machine() -> Option<IpAddr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    // 192.0.2.1 is reserved for documentation; connecting a UDP socket
    // only chooses a route.
    socket.connect("192.0.2.1:9").ok()?;
    let address = socket.local_addr().ok()?.ip();
    (!address.is_loopback() && !address.is_unspecified()).then_some(address)
}

fn refuses(address: IpAddr, port: u16) -> bool {
    TcpStream::connect_timeout(&SocketAddr::new(address, port), Duration::from_secs(2)).is_err()
}

#[test]
fn connections_are_accepted_on_127_0_0_1_only() {
    let (_server, port) = Running::serving(VALID);
    assert_eq!(get(port, "/health").status, 200);

    // Not on the IPv6 loopback address.
    assert!(
        refuses(IpAddr::V6(Ipv6Addr::LOCALHOST), port),
        "the server answers on [::1]:{port}"
    );
    // And not on the address other machines reach this one by. A machine
    // with no network has no such address, and then there is nothing more
    // to try.
    if let Some(address) = another_address_of_this_machine() {
        assert!(
            refuses(address, port),
            "the server answers on {address}:{port}"
        );
    }
}
