//! Criterion 6. Each fault action behaves as the format document states:
//! a status with its `Retry-After`, a delay, a request never answered, a
//! body that is not JSON, a connection closed.

mod common;

use std::io::Read;
use std::time::{Duration, Instant};

use common::{COMPLETIONS, Running, chat, connect, file_with_model, get, raw, says, write_request};
use serde_json::Value;

fn serving(model: &str) -> (Running, u16) {
    Running::serving(&file_with_model(0, model))
}

#[test]
fn a_status_fault_answers_with_that_status_and_its_retry_after() {
    let (_server, port) = serving(
        "faults:\n  - { calls: [1, 2], status: 429, retry-after: 1 }\n  - { calls: [3], status: 503 }\nrules:\n  - answer: { text: \"ok\" }",
    );
    for _call in 1..=2 {
        let limited = chat(port, "mock/m", "x");
        assert_eq!(limited.status, 429);
        assert_eq!(limited.header("retry-after"), Some("1"));
        assert_eq!(limited.json()["error"]["type"], "rate_limit_error");
    }
    let unavailable = chat(port, "mock/m", "x");
    assert_eq!(unavailable.status, 503);
    assert_eq!(unavailable.header("retry-after"), None);
    // The fault replaced the answer on those calls only.
    assert_eq!(chat(port, "mock/m", "x").content(), "ok");
}

#[test]
fn a_delay_fault_waits_and_then_answers_from_the_rules() {
    let (_server, port) =
        serving("faults:\n  - { calls: [2], delay-ms: 400 }\nrules:\n  - answer: { text: \"ok\" }");
    let before = Instant::now();
    let prompt = chat(port, "mock/m", "x");
    let unhurried = before.elapsed();

    let before = Instant::now();
    let delayed = chat(port, "mock/m", "x");
    let waited = before.elapsed();

    assert!(waited >= Duration::from_millis(400), "{waited:?}");
    assert!(unhurried < Duration::from_millis(400), "{unhurried:?}");
    assert_eq!(delayed.status, 200);
    // But for the wait, it is the answer an undelayed call gets.
    assert_eq!(delayed.body, prompt.body);
}

#[test]
fn a_hang_fault_accepts_the_request_and_never_answers() {
    let (_server, port) =
        serving("faults:\n  - { calls: [1], hang: true }\nrules:\n  - answer: { text: \"ok\" }");
    let mut hung = connect(port);
    write_request(
        &mut hung,
        "POST",
        COMPLETIONS,
        &says("mock/m", "x").to_string(),
        true,
    );
    hung.set_read_timeout(Some(Duration::from_millis(700)))
        .expect("a read timeout");
    let mut byte = [0_u8; 1];
    let nothing = hung
        .read(&mut byte)
        .expect_err("the read times out: nothing is sent and the connection stays open");
    assert!(
        matches!(
            nothing.kind(),
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
        ),
        "{nothing}"
    );

    // The server goes on serving others while the request hangs.
    assert_eq!(get(port, "/health").status, 200);
    assert_eq!(chat(port, "mock/m", "x").content(), "ok");

    // And still nothing has come.
    hung.set_read_timeout(Some(Duration::from_millis(100)))
        .expect("a read timeout");
    assert!(hung.read(&mut byte).is_err());
}

#[test]
fn a_malformed_body_fault_answers_200_with_a_body_that_is_not_json() {
    let (_server, port) = serving(
        "faults:\n  - { calls: [1], malformed-body: true }\nrules:\n  - answer: { text: \"ok\" }",
    );
    let malformed = chat(port, "mock/m", "x");
    assert_eq!(malformed.status, 200);
    assert_ne!(malformed.body, b"");
    assert!(
        serde_json::from_slice::<Value>(&malformed.body).is_err(),
        "{}",
        malformed.text()
    );
    // The response itself is well formed: its length is its body's.
    assert_eq!(
        malformed.header("content-length"),
        Some(malformed.body.len().to_string().as_str())
    );
    assert_eq!(chat(port, "mock/m", "x").content(), "ok");
}

#[test]
fn a_close_connection_fault_closes_the_connection_without_a_response() {
    let (_server, port) = serving(
        "faults:\n  - { calls: [1], close-connection: true }\nrules:\n  - answer: { text: \"ok\" }",
    );
    let before = Instant::now();
    let received = raw(port, "POST", COMPLETIONS, &says("mock/m", "x").to_string());
    assert_eq!(received, b"", "not a byte of a response");
    assert!(
        before.elapsed() < Duration::from_secs(5),
        "the connection is closed, not left open"
    );
    assert_eq!(chat(port, "mock/m", "x").content(), "ok");
}

#[test]
fn a_fault_by_probability_applies_to_some_calls_and_the_same_ones_on_every_run() {
    let model =
        "faults:\n  - { probability: 0.5, status: 503 }\nrules:\n  - answer: { text: \"ok\" }";
    let run = || -> Vec<u16> {
        let (_server, port) = Running::serving(&file_with_model(7, model));
        (0..40)
            .map(|index| chat(port, "mock/m", &format!("question {index}")).status)
            .collect()
    };
    let first = run();
    assert_eq!(first, run());
    let faults = first.iter().filter(|status| **status == 503).count();
    assert!((8..=32).contains(&faults), "{faults} of 40 at 0.5");
    assert!(first.iter().all(|status| [200, 503].contains(status)));
}
