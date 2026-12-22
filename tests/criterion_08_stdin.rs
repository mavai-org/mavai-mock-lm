//! Criterion 8. The server stops when its standard input closes, unless
//! started with `--ignore-stdin`.

mod common;

use std::io::Write;
use std::net::{Ipv4Addr, TcpStream};
use std::process::Stdio;
use std::time::Duration;

use common::{ConfigFile, Running, get, port_of};

const VALID: &str = "format: mavai-mock-lm/1\nmodels:\n  mock/echo:\n    rules:\n      - answer: { text: \"Hello.\" }\n";

fn started(arguments: &[&str], input: Stdio) -> (Running, u16) {
    let mut server = Running::start(arguments, input);
    let line = server.first_line().expect("the server prints its address");
    (server, port_of(&line))
}

#[test]
fn the_server_runs_while_its_standard_input_is_open_and_stops_when_it_closes() {
    let file = ConfigFile::holding(VALID);
    let (mut server, port) = started(&["--config", file.path()], Stdio::piped());
    let mut input = server.child.stdin.take().expect("standard input is piped");

    // What is written to it is not a command: the server stays up.
    input.write_all(b"quit\nstop\n").expect("written");
    input.flush().expect("flushed");
    std::thread::sleep(Duration::from_millis(300));
    assert!(server.is_running());
    assert_eq!(get(port, "/health").status, 200);

    // The parent goes away, or closes its end.
    drop(input);
    let status = server
        .exit_status()
        .expect("the server stops once its standard input closes");
    assert!(status.success(), "{status}");
    assert_eq!(server.standard_error(), "");
    assert!(
        TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err(),
        "the port is released"
    );
}

#[test]
fn a_server_given_no_standard_input_stops_at_once() {
    let file = ConfigFile::holding(VALID);
    let (mut server, _port) = started(&["--config", file.path()], Stdio::null());
    let status = server
        .exit_status()
        .expect("the server stops: its standard input is already at its end");
    assert!(status.success(), "{status}");
}

#[test]
fn with_ignore_stdin_the_server_outlives_its_standard_input() {
    let file = ConfigFile::holding(VALID);

    // Standard input that closes after the server has started.
    let (mut closed_later, port) =
        started(&["--config", file.path(), "--ignore-stdin"], Stdio::piped());
    drop(closed_later.child.stdin.take());
    std::thread::sleep(Duration::from_millis(500));
    assert!(closed_later.is_running());
    assert_eq!(get(port, "/health").status, 200);

    // No standard input from the start, as for a server put in the
    // background by hand.
    let (mut never_had, port) =
        started(&["--ignore-stdin", "--config", file.path()], Stdio::null());
    std::thread::sleep(Duration::from_millis(500));
    assert!(never_had.is_running());
    assert_eq!(get(port, "/health").status, 200);
}
