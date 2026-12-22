//! Criterion 3. A chat-completion request to a declared model is answered
//! in the chat-completion shape, with the answer the format document's
//! rules choose and the usage it states.

mod common;

use common::{Running, chat, complete, file_with_model, says};
use serde_json::{Value, json};

/// Draws computed outside this crate by `tests/data/choice_vectors.py`.
const VECTORS: &str = include_str!("data/choice_vectors.json");

#[test]
fn the_answer_has_the_chat_completion_shape() {
    let (_server, port) = Running::serving(&file_with_model(
        0,
        "rules:\n  - answer: { text: \"Hello.\" }",
    ));
    let answer = chat(port, "mock/m", "Hi there, you");
    assert_eq!(answer.status, 200);
    assert_eq!(answer.header("content-type"), Some("application/json"));
    assert_eq!(
        answer.json(),
        json!({
            "id": "mock",
            "object": "chat.completion",
            "created": 0,
            "model": "mock/m",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": "Hello." },
                "finish_reason": "stop"
            }],
            "usage": { "prompt_tokens": 3, "completion_tokens": 1, "total_tokens": 4 }
        })
    );
}

#[test]
fn no_credential_is_needed_and_other_body_fields_do_not_change_the_answer() {
    let (_server, port) = Running::serving(&file_with_model(
        0,
        "rules:\n  - answer: { text: \"not json at all\" }",
    ));
    let plain = chat(port, "mock/m", "x");
    let mut dressed = says("mock/m", "x");
    dressed["stream"] = json!(false);
    dressed["max_tokens"] = json!(5);
    dressed["tools"] = json!([{ "type": "function", "function": { "name": "f" } }]);
    // The configured answer is sent whether or not it fits the schema
    // the request asks for.
    dressed["response_format"] = json!({
        "type": "json_schema",
        "json_schema": { "name": "verdict", "schema": { "type": "object" } }
    });
    let answer = complete(port, &dressed);
    assert_eq!(answer.status, 200);
    assert_eq!(answer.body, plain.body);
    assert_eq!(answer.content(), "not json at all");
}

#[test]
fn the_rules_are_tried_in_declared_order_and_the_first_that_holds_answers() {
    let (_server, port) = Running::serving(&file_with_model(
        0,
        r#"rules:
  - when: { system-matches: "judge", user-matches: "paracetamol" }
    answer: { text: "a judge, about paracetamol" }
  - when: { user-matches: "paracetamol|ibuprofen" }
    answer: { text: "a medicine" }
  - when: { any-matches: "earlier" }
    answer: { text: "something said earlier" }
  - when: { temperature: { ge: 0.5, lt: 1.5 } }
    answer: { text: "a warm request" }
  - answer: { text: "anything else" }"#,
    ));
    let ask = |messages: Value, temperature: Option<f64>| {
        let mut body = json!({ "model": "mock/m", "messages": messages });
        if let Some(temperature) = temperature {
            body["temperature"] = json!(temperature);
        }
        complete(port, &body).content()
    };
    let user = |text: &str| json!([{ "role": "user", "content": text }]);

    assert_eq!(
        ask(
            json!([
                { "role": "system", "content": "You are a judge." },
                { "role": "user", "content": "Is paracetamol safe?" },
            ]),
            None
        ),
        "a judge, about paracetamol"
    );
    // Without the system message the first rule does not hold.
    assert_eq!(ask(user("Is paracetamol safe?"), None), "a medicine");
    assert_eq!(ask(user("Is ibuprofen safe?"), Some(1.0)), "a medicine");
    // `user-matches` reads the last user message, `any-matches` all.
    assert_eq!(
        ask(
            json!([
                { "role": "user", "content": "paracetamol, earlier" },
                { "role": "assistant", "content": "Yes." },
                { "role": "user", "content": "And aspirin?" },
            ]),
            None
        ),
        "something said earlier"
    );
    assert_eq!(ask(user("And aspirin?"), Some(0.5)), "a warm request");
    assert_eq!(ask(user("And aspirin?"), Some(1.5)), "anything else");
    // A request that states no temperature satisfies no such condition.
    assert_eq!(ask(user("And aspirin?"), None), "anything else");
}

#[test]
fn a_message_of_parts_is_read_as_its_text_parts_joined_by_a_newline() {
    let (_server, port) = Running::serving(&file_with_model(
        0,
        "rules:\n  - when: { user-matches: \"^one\\\\ntwo$\" }\n    answer: { text: \"joined\" }\n  - answer: { text: \"other\" }",
    ));
    let body = json!({ "model": "mock/m", "messages": [{ "role": "user", "content": [
        { "type": "text", "text": "one" },
        { "type": "image_url", "image_url": { "url": "data:," } },
        { "type": "text", "text": "two" },
    ] }] });
    assert_eq!(complete(port, &body).content(), "joined");
}

#[test]
fn a_json_answer_is_sent_as_its_compact_text() {
    let (_server, port) = Running::serving(&file_with_model(
        0,
        "rules:\n  - answer: { json: { verdict: pass, reasoning: \"It is fine.\", scores: [1, 2.5] } }",
    ));
    let content = chat(port, "mock/m", "x").content();
    assert_eq!(
        serde_json::from_str::<Value>(&content).expect("the content is JSON"),
        json!({ "verdict": "pass", "reasoning": "It is fine.", "scores": [1, 2.5] })
    );
    let spaces_outside_strings = content.replace("It is fine.", "").contains([' ', '\n']);
    assert!(!spaces_outside_strings, "{content}");
}

#[test]
fn the_largest_token_total_is_reported_exactly() {
    let (_server, port) = Running::serving(&file_with_model(
        0,
        "rules:\n  - answer: { text: ok, usage: { prompt: 18446744073709551614, completion: 1 } }",
    ));
    assert_eq!(
        chat(port, "mock/m", "Hi").json()["usage"]["total_tokens"],
        u64::MAX
    );
}

#[test]
fn a_stated_usage_is_reported_with_its_sum() {
    let (_server, port) = Running::serving(&file_with_model(
        0,
        "rules:\n  - answer: { text: \"Up to 4 g in 24 hours.\", usage: { prompt: 50, completion: 10 } }",
    ));
    assert_eq!(
        chat(port, "mock/m", "one two three").json()["usage"],
        json!({ "prompt_tokens": 50, "completion_tokens": 10, "total_tokens": 60 })
    );
}

#[test]
fn an_unstated_usage_is_counted_in_whitespace_separated_words() {
    let (_server, port) = Running::serving(&file_with_model(
        0,
        "rules:\n  - answer: { text: \"Up to 4 g\\n in 24 hours. \" }",
    ));
    let body = json!({ "model": "mock/m", "messages": [
        { "role": "system", "content": "You are  helpful." },
        { "role": "user", "content": "\tHow much\nparacetamol? " },
        { "role": "assistant", "content": "Four grams." },
        { "role": "user", "content": [{ "type": "text", "text": "And ibuprofen?" }] },
    ] });
    assert_eq!(
        complete(port, &body).json()["usage"],
        json!({ "prompt_tokens": 10, "completion_tokens": 7, "total_tokens": 17 })
    );
}

/// The weighted choice, against draws computed outside this crate. The
/// vectors hold, for a seed, a model name and a request, the integer `n`
/// of the draw at some occurrences; the answer expected there is found
/// in whole numbers, `n * total` against `running * 2^64`.
#[test]
fn a_weighted_answer_is_the_one_the_published_computation_chooses() {
    const SEED: u64 = 20_261_202;
    let models: [(&str, [u128; 4]); 2] = [
        ("mock/judge-noisy", [1, 1, 1, 1]),
        ("mock/temperature-sensitive", [90, 6, 3, 1]),
    ];
    let file: String = models.iter().fold(
        format!("format: mavai-mock-lm/1\nseed: {SEED}\nmodels:\n"),
        |mut file, (name, weights)| {
            file += &["  ", name, ":\n    rules:\n      - answers:\n"].concat();
            for (index, weight) in weights.iter().enumerate() {
                let answer = format!("          - {{ weight: {weight}, text: \"{index}\" }}\n");
                file += &answer;
            }
            file
        },
    );
    let (_server, port) = Running::serving(&file);

    let vectors: Value = serde_json::from_str(VECTORS).expect("the vectors are JSON");
    let draws = vectors["draws"].as_array().expect("draws");
    let mut checked = 0;
    let mut chosen = std::collections::BTreeSet::new();
    for (name, weights) in models {
        let expected = |n: u128| {
            let total: u128 = weights.iter().sum();
            let mut running = 0;
            weights
                .iter()
                .position(|weight| {
                    running += weight;
                    n * total < running << 64
                })
                .expect("the last running sum is the total")
        };
        for keyed in vectors["content_keys"].as_array().expect("content keys") {
            let mine: Vec<&Value> = draws
                .iter()
                .filter(|draw| {
                    draw["seed"] == SEED
                        && draw["model"] == name
                        && draw["purpose"] == "answer"
                        && draw["key"] == keyed["key"]
                })
                .collect();
            let Some(last) = mine
                .iter()
                .map(|draw| draw["occurrence"].as_u64().expect("an occurrence"))
                .max()
            else {
                continue;
            };
            let body = json!({ "model": name, "messages": keyed["messages"] });
            for occurrence in 0..=last {
                let answered = complete(port, &body).content();
                for draw in mine.iter().filter(|draw| draw["occurrence"] == occurrence) {
                    let n: u128 = draw["n"]
                        .as_str()
                        .expect("n as text")
                        .parse()
                        .expect("n is a whole number");
                    assert_eq!(
                        answered,
                        expected(n).to_string(),
                        "{name}, occurrence {occurrence}"
                    );
                    checked += 1;
                    chosen.insert((name, answered.clone()));
                }
            }
        }
    }
    assert_eq!(checked, 6, "three draws for each of the two models");
    assert!(
        chosen.len() >= 2,
        "the draws choose different answers: {chosen:?}"
    );
}
