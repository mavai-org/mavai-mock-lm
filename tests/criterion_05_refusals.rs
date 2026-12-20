//! Criterion 5. Each refusal in the table has the stated status and error
//! body; a request with `"stream": true` is refused and not recorded.

mod common;

use common::{Answer, COMPLETIONS, Running, chat, complete, record, says, send};
use serde_json::{Value, json};

const FILE: &str = r#"format: mavai-mock-lm/1
models:
  mock/echo:
    rules:
      - answer: { text: "Hello." }
  mock/picky:
    rules:
      - when: { user-matches: "aspirin" }
        answer: { text: "Not for children under 16." }
  mock/faulty:
    faults:
      - { calls: [1], status: 429 }
      - { calls: [2], status: 400 }
      - { calls: [3], status: 401, message: "No such key." }
      - { calls: [4], status: 499 }
      - { calls: [5], status: 500 }
      - { calls: [6], status: 503 }
      - { calls: [7], status: 599 }
    rules:
      - answer: { text: "ok" }
"#;

/// Checks the error body's shape and returns its `type`, `code` and
/// `message`.
fn error(answer: &Answer) -> (Value, Value, String) {
    assert_eq!(answer.header("content-type"), Some("application/json"));
    let body = answer.json();
    let members: Vec<&String> = body.as_object().expect("an object").keys().collect();
    assert_eq!(members, ["error"], "{body}");
    let error = &body["error"];
    let members: Vec<&String> = error.as_object().expect("an object").keys().collect();
    assert_eq!(members, ["code", "message", "param", "type"], "{body}");
    assert_eq!(error["param"], Value::Null, "{body}");
    let message = error["message"]
        .as_str()
        .expect("the message is a string")
        .to_owned();
    assert_ne!(message, "", "{body}");
    (error["type"].clone(), error["code"].clone(), message)
}

fn refused(answer: &Answer, status: u16, kind: &str, code: &Value) -> String {
    assert_eq!(answer.status, status, "{}", answer.text());
    let (found_kind, found_code, message) = error(answer);
    assert_eq!(found_kind, kind, "{}", answer.text());
    assert_eq!(found_code, *code, "{}", answer.text());
    message
}

#[test]
fn a_body_that_is_not_json_or_lacks_model_or_messages_is_refused_400() {
    let (_server, port) = Running::serving(FILE);
    let bodies = [
        "this is not JSON".to_owned(),
        String::new(),
        "{\"model\": \"mock/echo\", \"messages\": [".to_owned(),
        json!({ "messages": [{ "role": "user", "content": "x" }] }).to_string(),
        json!({ "model": "mock/echo" }).to_string(),
        json!({ "model": "mock/echo", "messages": [] }).to_string(),
    ];
    for body in bodies {
        let answer = send(port, "POST", COMPLETIONS, &body);
        refused(&answer, 400, "invalid_request_error", &Value::Null);
    }
    assert_eq!(record(port, "/__mock/requests"), Vec::<Value>::new());
}

#[test]
fn a_streaming_request_is_refused_400_with_a_message_saying_so_and_is_not_recorded() {
    let (_server, port) = Running::serving(FILE);
    let mut body = says("mock/echo", "x");
    body["stream"] = json!(true);
    let message = refused(
        &complete(port, &body),
        400,
        "invalid_request_error",
        &Value::Null,
    );
    assert!(message.contains("Streaming is not supported"), "{message}");
    assert_eq!(record(port, "/__mock/requests"), Vec::<Value>::new());

    // It was not counted as a call either: the next request is call 1.
    assert_eq!(chat(port, "mock/echo", "x").status, 200);
    let recorded = record(port, "/__mock/requests");
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0]["call"], 1);
}

#[test]
fn a_model_the_file_does_not_declare_is_refused_404_model_not_found() {
    let (_server, port) = Running::serving(FILE);
    for model in ["mock/absent", "gpt-4o", "mock/ech", "MOCK/ECHO"] {
        let message = refused(
            &chat(port, model, "x"),
            404,
            "invalid_request_error",
            &json!("model_not_found"),
        );
        assert!(message.contains(model), "{message}");
    }
    assert_eq!(record(port, "/__mock/requests"), Vec::<Value>::new());
}

#[test]
fn a_request_no_rule_matches_is_refused_500_and_recorded() {
    let (_server, port) = Running::serving(FILE);
    let message = refused(
        &chat(port, "mock/picky", "ibuprofen"),
        500,
        "server_error",
        &Value::Null,
    );
    assert!(message.contains("no rule"), "{message}");
    assert!(message.contains("mock/picky"), "{message}");
    let recorded = record(port, "/__mock/requests");
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0]["status"], 500);
    assert_eq!(recorded[0]["rule"], Value::Null);
}

#[test]
fn a_status_fault_has_its_status_and_the_error_type_of_its_class() {
    let (_server, port) = Running::serving(FILE);
    let next = |status: u16, kind: &str| {
        refused(&chat(port, "mock/faulty", "x"), status, kind, &Value::Null)
    };
    assert!(next(429, "rate_limit_error").contains("429"));
    assert!(next(400, "invalid_request_error").contains("400"));
    // The fault's own message, where it gives one.
    assert_eq!(next(401, "invalid_request_error"), "No such key.");
    next(499, "invalid_request_error");
    next(500, "server_error");
    next(503, "server_error");
    next(599, "server_error");
    assert_eq!(chat(port, "mock/faulty", "x").content(), "ok");
}

#[test]
fn any_other_path_or_method_is_refused_404() {
    let (_server, port) = Running::serving(FILE);
    let body = says("mock/echo", "x").to_string();
    let others = [
        ("GET", "/", ""),
        ("GET", "/v1/models", ""),
        ("GET", COMPLETIONS, ""),
        ("PUT", COMPLETIONS, body.as_str()),
        ("POST", "/v1/chat/completions/", body.as_str()),
        ("POST", "/chat/completions", body.as_str()),
        ("POST", "/v1/completions", body.as_str()),
        ("POST", "/v1/embeddings", body.as_str()),
        ("POST", "/v1/messages", body.as_str()),
        ("POST", "/api/chat", body.as_str()),
        ("POST", "/health", ""),
        ("GET", "/__mock/reset", ""),
        ("POST", "/__mock/requests", ""),
        ("DELETE", "/__mock/requests", ""),
        ("POST", "/__mock/config", "{}"),
    ];
    for (method, path, body) in others {
        let answer = send(port, method, path, body);
        assert_eq!(answer.status, 404, "{method} {path}");
        let (kind, code, _) = error(&answer);
        assert_eq!(kind, "invalid_request_error", "{method} {path}");
        assert_eq!(code, Value::Null, "{method} {path}");
    }
    assert_eq!(record(port, "/__mock/requests"), Vec::<Value>::new());
}
