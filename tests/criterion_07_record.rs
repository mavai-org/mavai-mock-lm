//! Criterion 7. `GET /__mock/requests` returns every recorded request
//! with its body as received, its call number and what served it;
//! `?model=` filters exactly; `POST /__mock/reset` clears the record and
//! the counters.

mod common;

use std::time::{Duration, Instant};

use common::{
    COMPLETIONS, Running, chat, complete, connect, get, raw, record, says, send, write_request,
};
use serde_json::{Value, json};

const FILE: &str = r#"format: mavai-mock-lm/1
seed: 9
models:
  mock/judge:
    rules:
      - when: { user-matches: "never" }
        answer: { text: "unused" }
      - answers:
          - { weight: 1, json: { verdict: pass } }
          - { weight: 1, json: { verdict: fail } }
  mock/judge-b:
    rules:
      - when: { user-matches: "known" }
        answer: { text: "b" }
  mock/faulty:
    faults:
      - { calls: [1], status: 429, retry-after: 1 }
      - { calls: [2], malformed-body: true }
      - { calls: [3], close-connection: true }
      - { calls: [4], delay-ms: 20 }
      - { calls: [5], hang: true }
    rules:
      - answer: { text: "ok" }
"#;

/// The members of an entry that say what served the call.
fn served(entry: &Value) -> Value {
    json!([
        entry["call"],
        entry["fault"],
        entry["rule"],
        entry["answer"],
        entry["status"]
    ])
}

#[test]
fn an_entry_holds_the_body_as_received_with_every_field_of_it() {
    let (_server, port) = Running::serving(FILE);
    let body = json!({
        "model": "mock/judge",
        "messages": [
            { "role": "system", "content": "You are a judge. Rubric: the advice is safe." },
            { "role": "user", "content": [{ "type": "text", "text": "Is it safe?" }] },
        ],
        "temperature": 0,
        "top_p": 0.25,
        "max_tokens": 200,
        "seed": 12_345_678_901_234_u64,
        "stop": ["\n\n", "END"],
        "user": "tester",
        "response_format": {
            "type": "json_schema",
            "json_schema": {
                "name": "judgement",
                "strict": true,
                "schema": { "type": "object", "required": ["verdict"], "additionalProperties": false }
            }
        },
        "a_field_the_server_has_never_heard_of": { "nested": [1, 2.5, null, true, "é"] },
    });
    let answer = complete(port, &body);
    assert_eq!(answer.status, 200);

    let recorded = record(port, "/__mock/requests");
    assert_eq!(recorded.len(), 1);
    let entry = &recorded[0];
    assert_eq!(entry["body"], body);
    assert_eq!(entry["model"], "mock/judge");
    assert_eq!(entry["call"], 1);
    assert_eq!(entry["fault"], Value::Null);
    assert_eq!(entry["rule"], 1);
    assert_eq!(entry["status"], 200);
    // The answer index names the answer that was sent.
    let verdicts = ["pass", "fail"];
    let chosen =
        usize::try_from(entry["answer"].as_u64().expect("an answer index")).expect("a small index");
    assert_eq!(
        serde_json::from_str::<Value>(&answer.content()).expect("JSON content")["verdict"],
        verdicts[chosen]
    );
    let members: Vec<&String> = entry.as_object().expect("an object").keys().collect();
    assert_eq!(
        members,
        ["answer", "body", "call", "fault", "model", "rule", "status"]
    );
}

#[test]
fn the_record_lists_every_request_to_a_declared_model_in_the_order_received() {
    let (_server, port) = Running::serving(FILE);
    chat(port, "mock/judge", "one");
    chat(port, "mock/judge-b", "known");
    chat(port, "mock/judge-b", "something else"); // no rule matches
    chat(port, "mock/absent", "not recorded");
    chat(port, "mock/judge", "two");
    send(port, "POST", COMPLETIONS, "not JSON, not recorded");

    let entries: Vec<Value> = record(port, "/__mock/requests")
        .iter()
        .map(|entry| {
            json!([
                entry["model"],
                entry["call"],
                entry["body"]["messages"][0]["content"],
                entry["status"]
            ])
        })
        .collect();
    assert_eq!(
        entries,
        [
            json!(["mock/judge", 1, "one", 200]),
            json!(["mock/judge-b", 1, "known", 200]),
            json!(["mock/judge-b", 2, "something else", 500]),
            json!(["mock/judge", 2, "two", 200]),
        ]
    );
}

#[test]
fn an_entry_says_what_served_the_call_fault_rule_answer_and_status() {
    let (_server, port) = Running::serving(FILE);
    let body = says("mock/faulty", "x").to_string();
    for _call in 1..=4 {
        raw(port, "POST", COMPLETIONS, &body);
    }
    // Call 5 is never answered; it is recorded once the server has it.
    let mut hung = connect(port);
    write_request(&mut hung, "POST", COMPLETIONS, &body, true);
    let before = Instant::now();
    while record(port, "/__mock/requests").len() < 5 {
        assert!(
            before.elapsed() < Duration::from_secs(10),
            "the call never arrived"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    chat(port, "mock/faulty", "x");

    let entries: Vec<Value> = record(port, "/__mock/requests?model=mock/faulty")
        .iter()
        .map(served)
        .collect();
    assert_eq!(
        entries,
        [
            json!([1, 0, null, null, 429]),  // a status replaced the answer
            json!([2, 1, null, null, 200]),  // a body that is not JSON, sent with 200
            json!([3, 2, null, null, null]), // the connection closed: nothing was sent
            json!([4, 3, 0, 0, 200]),        // delayed, then answered by rule 0
            json!([5, 4, null, null, null]), // never answered: nothing was sent
            json!([6, null, 0, 0, 200]),     // no fault: answered by rule 0
        ]
    );
}

#[test]
fn the_model_parameter_keeps_that_models_entries_and_compares_the_name_exactly() {
    let (_server, port) = Running::serving(FILE);
    for model in [
        "mock/judge",
        "mock/judge-b",
        "mock/judge",
        "mock/judge-b",
        "mock/judge-b",
    ] {
        chat(port, model, "known");
    }
    let calls = |target: &str| -> Vec<Value> {
        record(port, target)
            .iter()
            .map(|entry| json!([entry["model"], entry["call"]]))
            .collect()
    };
    let judge = [json!(["mock/judge", 1]), json!(["mock/judge", 2])];
    let judge_b = [
        json!(["mock/judge-b", 1]),
        json!(["mock/judge-b", 2]),
        json!(["mock/judge-b", 3]),
    ];
    assert_eq!(calls("/__mock/requests?model=mock/judge"), judge);
    assert_eq!(calls("/__mock/requests?model=mock/judge-b"), judge_b);
    // As a client's URL encoder writes it.
    assert_eq!(calls("/__mock/requests?model=mock%2Fjudge"), judge);
    assert_eq!(calls("/__mock/requests?model=mock%2Fjudge-b"), judge_b);
    // A prefix, another case, a pattern and an unknown name match nothing.
    for other in [
        "mock/judg",
        "mock/",
        "MOCK/JUDGE",
        "mock/judge.*",
        "mock/absent",
        "",
    ] {
        assert_eq!(
            calls(&format!("/__mock/requests?model={other}")),
            Vec::<Value>::new(),
            "{other:?}"
        );
    }
    assert_eq!(calls("/__mock/requests").len(), 5);
}

#[test]
fn a_reset_answers_204_and_clears_the_record_and_the_counters() {
    let (_server, port) = Running::serving(FILE);
    let first = chat(port, "mock/faulty", "x");
    assert_eq!(first.status, 429);
    let before: Vec<Vec<u8>> = (0..6)
        .map(|_| chat(port, "mock/judge", "the same request").body)
        .collect();
    assert_eq!(record(port, "/__mock/requests").len(), 7);

    let reset = send(port, "POST", "/__mock/reset", "");
    assert_eq!(reset.status, 204);
    assert_eq!(reset.body, b"");

    // The record is empty…
    assert_eq!(get(port, "/__mock/requests").json(), json!([]));
    // …the call counter starts again, so call 1 meets its fault again…
    assert_eq!(chat(port, "mock/faulty", "x").status, 429);
    // …and so do the occurrence counters: the seeded choices repeat.
    let after: Vec<Vec<u8>> = (0..6)
        .map(|_| chat(port, "mock/judge", "the same request").body)
        .collect();
    assert_eq!(after, before);
    let calls: Vec<Value> = record(port, "/__mock/requests?model=mock/judge")
        .iter()
        .map(|entry| entry["call"].clone())
        .collect();
    assert_eq!(calls, [1, 2, 3, 4, 5, 6].map(Value::from));
}
