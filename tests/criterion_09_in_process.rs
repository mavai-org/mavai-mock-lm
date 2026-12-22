//! Criterion 9. A Rust test starts the server in-process from the crate,
//! on a free port, and stops it by dropping its handle.
//!
//! This file uses the crate as another crate's test would: only its
//! public items.

mod common;

use std::io::Read;
use std::net::{Ipv4Addr, TcpListener};
use std::time::{Duration, Instant};

use common::{COMPLETIONS, ConfigFile, chat, connect, get, record, says, send, write_request};
use mavai_mock_lm::{Config, ConfigError, FORMAT, Server};
use serde_json::json;

const FILE: &str = r#"format: mavai-mock-lm/1
models:
  mock/echo:
    rules:
      - answer: { text: "Hello." }
  mock/faulty:
    faults:
      - { calls: [1], status: 429, retry-after: 2 }
      - { calls: [2], hang: true }
    rules:
      - answer: { text: "ok" }
"#;

fn start() -> Server {
    let config = Config::from_text(FILE).expect("the file is valid");
    Server::start(config).expect("the server starts")
}

#[test]
fn a_test_starts_the_server_from_text_and_reads_its_address_from_the_handle() {
    let server = start();
    let address = server.address();
    assert_eq!(address.ip(), Ipv4Addr::LOCALHOST);
    assert_ne!(address.port(), 0);
    assert_eq!(server.url(), format!("http://127.0.0.1:{}", address.port()));
    // It is ready when `start` returns.
    assert_eq!(
        get(address.port(), "/health").json(),
        json!({ "status": "ok" })
    );
    assert_eq!(chat(address.port(), "mock/echo", "Hi").content(), "Hello.");
}

#[test]
fn a_test_starts_the_server_from_a_configuration_file() {
    let file = ConfigFile::holding(FILE);
    let config = Config::from_path(file.path()).expect("the file is valid");
    let server = Server::start(config).expect("the server starts");
    assert_eq!(
        chat(server.address().port(), "mock/echo", "Hi").content(),
        "Hello."
    );
}

#[test]
fn an_invalid_configuration_is_an_error_naming_the_place_not_a_panic() {
    assert_eq!(FORMAT, "mavai-mock-lm/1");
    let text = FILE.replace("{ text: \"Hello.\" }", "{ text: \"Hello.\", json: {} }");
    let error: ConfigError = Config::from_text(&text).expect_err("the file is refused");
    assert_eq!(error.place(), r#"models["mock/echo"].rules[0].answer"#);
    assert!(error.message().contains("both `text` and `json`"));
    assert_eq!(
        error.to_string(),
        format!("{}: {}", error.place(), error.message())
    );
    assert!(Config::from_path("no such file.yaml").is_err());
}

#[test]
fn servers_started_together_take_ports_of_their_own_and_keep_their_own_counters() {
    let servers: Vec<Server> = (0..4).map(|_| start()).collect();
    let mut ports: Vec<u16> = servers
        .iter()
        .map(|server| server.address().port())
        .collect();
    for port in &ports {
        // Each server is at its own first call.
        assert_eq!(chat(*port, "mock/faulty", "x").status, 429);
    }
    ports.sort_unstable();
    ports.dedup();
    assert_eq!(ports.len(), 4);
}

#[test]
fn the_in_process_server_answers_the_protocol_and_the_control_calls() {
    let server = start();
    let port = server.address().port();

    let limited = chat(port, "mock/faulty", "x");
    assert_eq!(limited.status, 429);
    assert_eq!(limited.header("retry-after"), Some("2"));
    assert_eq!(chat(port, "mock/absent", "x").status, 404);
    assert_eq!(chat(port, "mock/echo", "x").status, 200);

    let recorded = record(port, "/__mock/requests?model=mock%2Fecho");
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0]["body"], says("mock/echo", "x"));
    assert_eq!(record(port, "/__mock/requests").len(), 2);

    assert_eq!(send(port, "POST", "/__mock/reset", "").status, 204);
    assert_eq!(record(port, "/__mock/requests").len(), 0);
    assert_eq!(chat(port, "mock/faulty", "x").status, 429);
}

#[test]
fn dropping_the_handle_stops_the_server_and_closes_a_request_it_was_holding() {
    let server = start();
    let address = server.address();
    let port = address.port();

    assert_eq!(chat(port, "mock/faulty", "x").status, 429);
    // The second call is never answered.
    let mut hung = connect(port);
    write_request(
        &mut hung,
        "POST",
        COMPLETIONS,
        &says("mock/faulty", "x").to_string(),
        true,
    );
    // Wait until the server has it.
    let before = Instant::now();
    while record(port, "/__mock/requests").len() < 2 {
        assert!(
            before.elapsed() < Duration::from_secs(10),
            "the call never arrived"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    let before = Instant::now();
    drop(server);
    assert!(
        before.elapsed() < Duration::from_secs(4),
        "stopping took {:?}",
        before.elapsed()
    );

    // The held request ends with no response.
    let mut received = Vec::new();
    let _ = hung.read_to_end(&mut received);
    assert_eq!(received, b"");

    // The port is released. Another test's server may be given it in the
    // meantime, so the check allows for a short-lived one.
    let before = Instant::now();
    while TcpListener::bind(address).is_err() {
        assert!(
            before.elapsed() < Duration::from_secs(20),
            "the port is not released"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_test_can_start_and_stop_a_server_many_times() {
    for _round in 0..25 {
        let server = start();
        // Every one starts afresh: this is its first call.
        assert_eq!(
            chat(server.address().port(), "mock/faulty", "x").status,
            429
        );
        drop(server);
    }
}
