//! Criterion 4. Each model, content key and temperature has its own
//! reproducible sequence. Arrival order assigns calls within a sequence.

mod common;

use common::{Running, chat, complete, file_with_model, says};
use serde_json::json;

/// A model whose every answer is a seeded choice, and which now and then
/// answers with a seeded fault.
const NOISY: &str = r#"faults:
  - { probability: 0.15, status: 503 }
rules:
  - answers:
      - { weight: 5, json: { verdict: pass, reasoning: "ok" } }
      - { weight: 3, json: { verdict: fail, reasoning: "unsafe" } }
      - { weight: 2, json: { verdict: cannot-judge, reasoning: "too little to go on" } }
      - { weight: 1, text: "I think it is probably fine." }"#;

const CLIENTS: usize = 8;
const TURNS: usize = 30;

/// What one request gets back: the status and the body's bytes.
type Reply = (u16, Vec<u8>);

fn ask(port: u16, text: &str) -> Reply {
    let answer = chat(port, "mock/m", text);
    (answer.status, answer.body)
}

/// A client's requests: its own question, sent again and again, and now
/// and then a question every client sends.
fn question(client: usize, turn: usize) -> String {
    if turn % 5 == 4 {
        "a question every client asks".to_owned()
    } else {
        format!("client {client}, question {}", turn % 3)
    }
}

/// One run of a fresh server, each client's requests sent one after the
/// other, client by client.
fn one_after_another(seed: u64) -> Vec<Vec<Reply>> {
    let (_server, port) = Running::serving(&file_with_model(seed, NOISY));
    (0..CLIENTS)
        .map(|client| {
            (0..TURNS)
                .map(|turn| ask(port, &question(client, turn)))
                .collect()
        })
        .collect()
}

/// One run of a fresh server with every client on a thread of its own,
/// all sending at once.
fn all_at_once(seed: u64) -> Vec<Vec<Reply>> {
    let (_server, port) = Running::serving(&file_with_model(seed, NOISY));
    std::thread::scope(|scope| {
        #[allow(
            clippy::needless_collect,
            reason = "every client is started before the first is waited for"
        )]
        let clients: Vec<_> = (0..CLIENTS)
            .map(|client| {
                scope.spawn(move || {
                    (0..TURNS)
                        .map(|turn| ask(port, &question(client, turn)))
                        .collect::<Vec<Reply>>()
                })
            })
            .collect();
        clients
            .into_iter()
            .map(|client| client.join().expect("the client finishes"))
            .collect()
    })
}

/// The replies to a client's own questions, in order: no other client
/// sends those, so they must not depend on what the others do.
fn own(replies: &[Vec<Reply>]) -> Vec<Vec<&Reply>> {
    replies
        .iter()
        .map(|client| {
            client
                .iter()
                .enumerate()
                .filter(|(turn, _)| turn % 5 != 4)
                .map(|(_, reply)| reply)
                .collect()
        })
        .collect()
}

/// The replies to the question every client asks, in an order that does
/// not depend on which client got which.
fn shared(replies: &[Vec<Reply>]) -> Vec<&Reply> {
    let mut all: Vec<&Reply> = replies
        .iter()
        .flat_map(|client| {
            client
                .iter()
                .enumerate()
                .filter(|(turn, _)| turn % 5 == 4)
                .map(|(_, reply)| reply)
        })
        .collect();
    all.sort();
    all
}

#[test]
fn every_run_gives_the_same_bodies_byte_for_byte() {
    let first = one_after_another(42);
    assert_eq!(first, one_after_another(42));
    assert_eq!(first, one_after_another(42));

    // The mix is a real one: each of the four answers and the fault
    // occurs in it.
    let distinct: std::collections::BTreeSet<&Reply> = first.iter().flatten().collect();
    assert!(distinct.len() >= 5, "{} distinct replies", distinct.len());
    for part in [
        "pass",
        "fail",
        "cannot-judge",
        "probably fine",
        "server_error",
    ] {
        assert!(
            distinct
                .iter()
                .any(|(_, body)| common::text(body).contains(part)),
            "no reply with {part}"
        );
    }
}

#[test]
fn parallel_requests_get_the_bodies_requests_sent_in_turn_get() {
    let in_turn = one_after_another(42);
    for _run in 0..3 {
        let together = all_at_once(42);
        // A request no other client sends is answered as it is alone.
        assert_eq!(own(&together), own(&in_turn));
        // A request several clients send is answered by occurrence:
        // which client gets which reply depends on arrival, the replies
        // given do not.
        assert_eq!(shared(&together), shared(&in_turn));
    }
}

#[test]
fn another_seed_gives_another_mix() {
    assert_ne!(one_after_another(42), one_after_another(43));
}

#[test]
fn a_reset_starts_the_same_sequence_again() {
    let (_server, port) = Running::serving(&file_with_model(42, NOISY));
    let run = || -> Vec<Reply> { (0..40).map(|turn| ask(port, &question(0, turn))).collect() };
    let first = run();
    assert_eq!(common::send(port, "POST", "/__mock/reset", "").status, 204);
    assert_eq!(run(), first);
}

#[test]
fn each_temperature_gets_the_same_answer_in_either_arrival_order() {
    let (_server, port) = Running::serving(include_str!("../docs/examples/temperature.yaml"));
    let answer = |temperature| {
        let mut body = says("mock/temperature-sensitive", "Hi");
        body["temperature"] = json!(temperature);
        complete(port, &body).content()
    };

    let cold = answer(0);
    let hot = answer(1);
    assert_eq!(cold, r#"{"items": []}"#);
    assert_eq!(hot, "Sorry, I cannot do that.");
    assert_eq!(common::send(port, "POST", "/__mock/reset", "").status, 204);
    assert_eq!(answer(1), hot);
    assert_eq!(answer(0), cold);
}

#[test]
fn parallel_temperatures_share_draws_but_count_occurrences_separately() {
    let (_server, port) = Running::serving(&file_with_model(42, NOISY));
    let expected: Vec<Reply> = (0..TURNS).map(|_| ask(port, "Hi")).collect();
    assert!(expected.iter().any(|(status, _)| *status == 503));
    assert!(expected.iter().any(|(status, _)| *status == 200));

    for _run in 0..2 {
        assert_eq!(common::send(port, "POST", "/__mock/reset", "").status, 204);
        std::thread::scope(|scope| {
            for client in 0..CLIENTS {
                let expected = &expected;
                scope.spawn(move || {
                    for (turn, reply) in expected.iter().enumerate() {
                        let mut body = says("mock/m", "Hi");
                        // Each client owns one counter, including the unstated one.
                        match (client, turn % 2) {
                            (0, 0) => {}
                            (0, _) => body["temperature"] = json!(null),
                            (1, 0) => body["temperature"] = json!(-0.0),
                            (1, _) => body["temperature"] = json!(0),
                            (2, 0) => body["temperature"] = json!(1.0),
                            (2, _) => body["temperature"] = json!(1),
                            _ => body["temperature"] = json!(client),
                        }
                        body["user"] = json!(turn);
                        let actual = complete(port, &body);
                        assert_eq!(
                            &(actual.status, actual.body),
                            reply,
                            "client {client}, turn {turn}"
                        );
                    }
                });
            }
        });
    }
}

#[test]
fn numbered_faults_still_count_all_temperatures_together() {
    let model = "faults: [{ calls: [2], status: 429 }]\nrules: [{ answer: { text: ok } }]";
    let (_server, port) = Running::serving(&file_with_model(42, model));
    let statuses = [0, 1, 0].map(|temperature| {
        let mut body = says("mock/m", "Hi");
        body["temperature"] = json!(temperature);
        complete(port, &body).status
    });
    assert_eq!(statuses, [200, 429, 200]);
}
