//! The engine: what the server does with a chat-completion request.
//!
//! The engine is a pure function of the configuration, its counters and
//! the request body. It opens no socket and never waits: a delay or a
//! hang is returned as part of the decision, for the server to carry out
//! after the engine's lock is released.
//!
//! One lock guards the counters and the request record. A call's number,
//! its occurrence and its record entry are settled under it, so the record
//! is in the order the calls were counted. Numbered faults use that order.
//! Seeded choices count each content key and temperature separately.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

use regex::Regex;
use serde_json::{Value, json};

use crate::choice::{self, Purpose};
use crate::config::{
    Action, Answer, Answers, Condition, Config, Content, Model, Selector, TemperatureBounds,
};

/// The configuration with the state a running server keeps beside it.
#[derive(Debug)]
pub(crate) struct Engine {
    config: Config,
    state: Mutex<State>,
}

/// Everything a reset clears.
#[derive(Debug, Default)]
struct State {
    counters: HashMap<String, Counters>,
    record: Vec<Entry>,
}

/// One model's counters since start or reset.
#[derive(Debug, Default)]
struct Counters {
    /// The calls the model has received.
    calls: u64,
    /// Calls by content key and numeric temperature, or None when unstated.
    occurrences: HashMap<(String, Option<u64>), u64>,
}

/// One entry of the request record.
#[derive(Debug)]
struct Entry {
    model: String,
    call: u64,
    body: Value,
    served: Served,
}

/// What served a call, as the request record reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Served {
    /// The zero-based index of the fault that applied.
    fault: Option<usize>,
    /// The zero-based index of the rule used.
    rule: Option<usize>,
    /// The zero-based index of the answer chosen within that rule.
    answer: Option<usize>,
    /// The HTTP status sent, or none when nothing is sent.
    status: Option<u16>,
}

/// What the server is to do with one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Decision {
    /// Milliseconds to wait before replying.
    pub(crate) delay_ms: Option<u64>,
    pub(crate) reply: Reply,
}

/// The reply to one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Reply {
    /// Status 200 with a chat completion.
    Answer(Completion),
    /// An error status with the provider's error body.
    Refusal(Refusal),
    /// Status 200 with a body that is not JSON.
    MalformedBody,
    /// The request is accepted and never answered.
    Hang,
    /// The connection is closed with no response.
    CloseConnection,
}

/// A configured answer, ready to be sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Completion {
    pub(crate) model: String,
    pub(crate) content: String,
    pub(crate) usage: TokenUsage,
}

/// The token counts an answer reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TokenUsage {
    pub(crate) prompt: u64,
    pub(crate) completion: u64,
}

/// An error answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Refusal {
    pub(crate) status: u16,
    /// The error's `type`.
    pub(crate) kind: &'static str,
    pub(crate) code: Option<&'static str>,
    pub(crate) message: String,
    /// Seconds for the `Retry-After` header.
    pub(crate) retry_after: Option<u64>,
}

const INVALID_REQUEST: &str = "invalid_request_error";
const RATE_LIMIT: &str = "rate_limit_error";
const SERVER_ERROR: &str = "server_error";

impl TokenUsage {
    pub(crate) const fn total(self) -> u64 {
        // Declared totals were checked at load time. Computed counts are
        // bounded by the sizes of the request and answer in memory.
        self.prompt + self.completion
    }
}

impl Completion {
    /// The response body, in the chat-completion shape.
    ///
    /// `id` and `created` are fixed, so that an answer is the same on
    /// every run.
    pub(crate) fn body(&self) -> Value {
        json!({
            "id": "mock",
            "object": "chat.completion",
            "created": 0,
            "model": self.model,
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": self.content },
                "finish_reason": "stop",
            }],
            "usage": {
                "prompt_tokens": self.usage.prompt,
                "completion_tokens": self.usage.completion,
                "total_tokens": self.usage.total(),
            },
        })
    }
}

impl Refusal {
    /// A refusal of the request itself, with this 4xx status.
    pub(crate) fn invalid_request(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            kind: INVALID_REQUEST,
            code: None,
            message: message.into(),
            retry_after: None,
        }
    }

    fn bad_request(message: impl Into<String>) -> Self {
        Self::invalid_request(400, message)
    }

    fn model_not_found(model: &str) -> Self {
        Self {
            status: 404,
            kind: INVALID_REQUEST,
            code: Some("model_not_found"),
            message: format!("The model `{model}` does not exist"),
            retry_after: None,
        }
    }

    fn no_rule_matched(model: &str) -> Self {
        Self {
            status: 500,
            kind: SERVER_ERROR,
            code: None,
            message: format!("no rule of the model `{model}` matched the request"),
            retry_after: None,
        }
    }

    /// The refusal a `status:` fault sends.
    fn fault(status: u16, retry_after: Option<u64>, message: Option<&str>) -> Self {
        let kind = match status {
            429 => RATE_LIMIT,
            400..=499 => INVALID_REQUEST,
            _ => SERVER_ERROR,
        };
        Self {
            status,
            kind,
            code: None,
            message: message.map_or_else(
                || format!("The mock server answered with status {status}, as configured"),
                str::to_owned,
            ),
            retry_after,
        }
    }

    /// The response body, in the provider's error shape.
    pub(crate) fn body(&self) -> Value {
        json!({
            "error": {
                "message": self.message,
                "type": self.kind,
                "param": null,
                "code": self.code,
            }
        })
    }
}

impl Decision {
    const fn now(reply: Reply) -> Self {
        Self {
            delay_ms: None,
            reply,
        }
    }

    const fn refuse(refusal: Refusal) -> Self {
        Self::now(Reply::Refusal(refusal))
    }
}

/// What the rules and conditions read from a request.
#[derive(Debug)]
struct Request {
    /// The text of every message, in order.
    texts: Vec<String>,
    /// The index of the first message whose role is `system`.
    system: Option<usize>,
    /// The index of the last message whose role is `user`.
    last_user: Option<usize>,
    /// The `temperature` the request states, if it states a number.
    temperature: Option<f64>,
    content_key: String,
}

impl Request {
    fn read(body: &Value, messages: &[Value]) -> Self {
        let role =
            |message: &Value, role: &str| message.get("role").and_then(Value::as_str) == Some(role);
        Self {
            texts: messages.iter().map(message_text).collect(),
            system: messages.iter().position(|message| role(message, "system")),
            last_user: messages.iter().rposition(|message| role(message, "user")),
            temperature: body.get("temperature").and_then(Value::as_f64),
            content_key: choice::content_key(&body["messages"]),
        }
    }

    // Temperature selects the counter, but never enters the draw. Use the
    // same numeric value as rule matching, with one representation of zero.
    fn occurrence_key(&self) -> (String, Option<u64>) {
        let temperature = self
            .temperature
            .map(|t| if t == 0.0 { 0 } else { t.to_bits() });
        (self.content_key.clone(), temperature)
    }

    fn system_text(&self) -> Option<&str> {
        self.system.map(|index| self.texts[index].as_str())
    }

    fn last_user_text(&self) -> Option<&str> {
        self.last_user.map(|index| self.texts[index].as_str())
    }

    /// The whitespace-separated words in the text of all the messages.
    fn words(&self) -> u64 {
        self.texts
            .iter()
            .map(|text| words(text))
            .fold(0, u64::saturating_add)
    }
}

/// A message's text: its content where that is a string, and its text
/// parts joined by a newline where it is a list of parts.
fn message_text(message: &Value) -> String {
    match message.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn words(text: &str) -> u64 {
    u64::try_from(text.split_whitespace().count()).unwrap_or(u64::MAX)
}

fn holds(when: &Condition, request: &Request) -> bool {
    let matches = |pattern: Option<&Regex>, text: Option<&str>| {
        pattern.is_none_or(|pattern| text.is_some_and(|text| pattern.is_match(text)))
    };
    matches(when.system_matches.as_ref(), request.system_text())
        && matches(when.user_matches.as_ref(), request.last_user_text())
        && when
            .any_matches
            .as_ref()
            .is_none_or(|pattern| request.texts.iter().any(|text| pattern.is_match(text)))
        && when.temperature.is_none_or(|bounds| {
            request
                .temperature
                .is_some_and(|temperature| admits(bounds, temperature))
        })
}

/// Whether a temperature satisfies every bound given.
fn admits(bounds: TemperatureBounds, temperature: f64) -> bool {
    #[allow(
        clippy::float_cmp,
        reason = "`eq` asks for the stated number itself; 0 and 1 are the usual cases"
    )]
    let equal = bounds.eq.is_none_or(|bound| temperature == bound);
    equal
        && bounds.lt.is_none_or(|bound| temperature < bound)
        && bounds.le.is_none_or(|bound| temperature <= bound)
        && bounds.gt.is_none_or(|bound| temperature > bound)
        && bounds.ge.is_none_or(|bound| temperature >= bound)
}

/// One counted call to a declared model.
struct Call<'a> {
    seed: u64,
    name: &'a str,
    model: &'a Model,
    request: &'a Request,
    /// The call's number for its model, from 1.
    number: u64,
    /// Earlier calls to this model with the same content key and temperature.
    occurrence: u64,
}

impl Call<'_> {
    fn draw(&self, purpose: Purpose) -> choice::Draw {
        choice::draw(
            self.seed,
            self.name,
            purpose,
            self.occurrence,
            &self.request.content_key,
        )
    }

    /// The first fault, in declared order, that selects this call.
    fn fault(&self) -> Option<(usize, &Action)> {
        self.model
            .faults
            .iter()
            .enumerate()
            .find(|(index, fault)| match &fault.selector {
                Selector::Calls(calls) => calls.contains(&self.number),
                Selector::Probability(probability) => {
                    self.draw(Purpose::Fault(*index)).is_below(*probability)
                }
            })
            .map(|(index, fault)| (index, &fault.action))
    }

    /// The first rule, in declared order, whose condition holds, with the
    /// answer chosen within it.
    fn answer(&self) -> Option<(usize, usize, &Answer)> {
        let (index, rule) = self
            .model
            .rules
            .iter()
            .enumerate()
            .find(|(_, rule)| holds(&rule.when, self.request))?;
        Some(match &rule.answers {
            Answers::One(answer) => (index, 0, answer),
            Answers::Weighted(answers) => {
                let weights: Vec<f64> = answers.iter().map(|answer| answer.weight).collect();
                let chosen = choice::choose(&weights, self.draw(Purpose::Answer));
                (index, chosen, &answers[chosen].answer)
            }
        })
    }

    fn completion(&self, answer: &Answer) -> Completion {
        let content = match &answer.content {
            Content::Text(text) => text.clone(),
            Content::Json(value) => value.to_string(),
        };
        let usage = answer.usage.map_or_else(
            || TokenUsage {
                prompt: self.request.words(),
                completion: words(&content),
            },
            |usage| TokenUsage {
                prompt: usage.prompt,
                completion: usage.completion,
            },
        );
        Completion {
            model: self.name.to_owned(),
            content,
            usage,
        }
    }

    fn decide(&self) -> (Decision, Served) {
        let fault = self.fault();
        let index = fault.map(|(index, _)| index);
        let replaced = |reply: Reply, status: Option<u16>| {
            let served = Served {
                fault: index,
                rule: None,
                answer: None,
                status,
            };
            (Decision::now(reply), served)
        };
        let delay_ms = match fault.map(|(_, action)| action) {
            None => None,
            Some(Action::DelayMs(milliseconds)) => Some(*milliseconds),
            Some(Action::Status {
                code,
                retry_after,
                message,
            }) => {
                let refusal = Refusal::fault(*code, *retry_after, message.as_deref());
                return replaced(Reply::Refusal(refusal), Some(*code));
            }
            Some(Action::MalformedBody) => return replaced(Reply::MalformedBody, Some(200)),
            Some(Action::Hang) => return replaced(Reply::Hang, None),
            Some(Action::CloseConnection) => return replaced(Reply::CloseConnection, None),
        };
        let (reply, rule, answer, status) = match self.answer() {
            Some((rule, chosen, answer)) => (
                Reply::Answer(self.completion(answer)),
                Some(rule),
                Some(chosen),
                200,
            ),
            None => (
                Reply::Refusal(Refusal::no_rule_matched(self.name)),
                None,
                None,
                500,
            ),
        };
        let served = Served {
            fault: index,
            rule,
            answer,
            status: Some(status),
        };
        (Decision { delay_ms, reply }, served)
    }
}

impl Engine {
    pub(crate) fn new(config: Config) -> Self {
        Self {
            config,
            state: Mutex::default(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .expect("no thread panics while it holds the engine's lock")
    }

    /// Decides the reply to a chat-completion request with this body.
    ///
    /// A body that is not a chat-completion request, or asks for
    /// streaming, reaches no model: it is refused, not counted and not
    /// recorded. So is a request for a model the file does not declare.
    /// Every other request is counted as a call of its model and recorded,
    /// whatever becomes of it.
    pub(crate) fn complete(&self, body: &[u8]) -> Decision {
        let Ok(body) = serde_json::from_slice::<Value>(body) else {
            return Decision::refuse(Refusal::bad_request("The request body is not JSON"));
        };
        let Some(name) = body.get("model").and_then(Value::as_str) else {
            return Decision::refuse(Refusal::bad_request(
                "The request body has no `model`, or it is not a string",
            ));
        };
        let Some(messages) = body
            .get("messages")
            .and_then(Value::as_array)
            .filter(|messages| !messages.is_empty())
        else {
            return Decision::refuse(Refusal::bad_request(
                "The request body has no `messages`, or it is not a non-empty list",
            ));
        };
        if body.get("stream") == Some(&Value::Bool(true)) {
            return Decision::refuse(Refusal::bad_request(
                "Streaming is not supported: the mock server answers only requests without `\"stream\": true`",
            ));
        }
        let request = Request::read(&body, messages);
        self.dispatch(name.to_owned(), body, &request)
    }

    pub(crate) fn system_one(&self, wire: &[u8]) -> Decision {
        let Ok(body) = serde_json::from_slice::<Value>(wire) else {
            return Decision::refuse(Refusal::bad_request("Expected a JSON request"));
        };
        let (Some(name), Some(state), Some(questions)) = (
            body["model"].as_str(),
            body["state"].as_str(),
            body["questions"].as_object(),
        ) else {
            return Decision::refuse(Refusal::bad_request("Expected model, state and questions"));
        };
        let Some(question) = questions.values().next().filter(|_| questions.len() == 1) else {
            return Decision::refuse(Refusal::bad_request("Expected one named choice question"));
        };
        let Some(instructions) = question["instructions"].as_str().filter(|_| {
            question["type"] == "choice"
                && question["criteria"]
                    .as_object()
                    .is_some_and(|c| !c.is_empty())
        }) else {
            return Decision::refuse(Refusal::bad_request(
                "Expected choice instructions and criteria",
            ));
        };
        let request = Request {
            texts: vec![instructions.to_owned(), state.to_owned()],
            system: Some(0),
            last_user: Some(1),
            temperature: None,
            content_key: choice::content_key(&json!([state, questions])),
        };
        self.dispatch(name.to_owned(), body, &request)
    }

    fn dispatch(&self, name: String, body: Value, request: &Request) -> Decision {
        let Some(model) = self.config.models.get(&name) else {
            return Decision::refuse(Refusal::model_not_found(&name));
        };
        let mut state = self.state();
        let counters = state.counters.entry(name.clone()).or_default();
        counters.calls += 1;
        let number = counters.calls;
        let seen = counters
            .occurrences
            .entry(request.occurrence_key())
            .or_default();
        let occurrence = *seen;
        *seen += 1;
        let call = Call {
            seed: self.config.seed,
            name: &name,
            model,
            request,
            number,
            occurrence,
        };
        let (decision, served) = call.decide();
        state.record.push(Entry {
            model: name,
            call: number,
            body,
            served,
        });
        drop(state);
        decision
    }

    /// The request record as a JSON list, in the order the calls were
    /// counted; with a model name, only that model's entries, the name
    /// compared exactly.
    pub(crate) fn requests(&self, model: Option<&str>) -> Value {
        let state = self.state();
        let entries = state
            .record
            .iter()
            .filter(|entry| model.is_none_or(|model| entry.model == model))
            .map(|entry| {
                json!({
                    "model": entry.model,
                    "call": entry.call,
                    "body": entry.body,
                    "fault": entry.served.fault,
                    "rule": entry.served.rule,
                    "answer": entry.served.answer,
                    "status": entry.served.status,
                })
            })
            .collect();
        drop(state);
        Value::Array(entries)
    }

    /// Clears the record and every call and occurrence counter, so that
    /// the engine answers as it did when new.
    pub(crate) fn reset(&self) {
        *self.state() = State::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Values computed outside this crate by `tests/data/choice_vectors.py`.
    const VECTORS: &str = include_str!("../tests/data/choice_vectors.json");

    /// An engine for a file with one model, `mock/m`, whose definition is
    /// `model`, and the given seed.
    fn seeded(seed: u64, model: &str) -> Engine {
        let mut text = format!("format: mavai-mock-lm/1\nseed: {seed}\nmodels:\n  mock/m:\n");
        for line in model.lines() {
            text.push_str("    ");
            text.push_str(line);
            text.push('\n');
        }
        Engine::new(Config::from_text(&text).expect("the test's file is valid"))
    }

    fn engine(model: &str) -> Engine {
        seeded(7, model)
    }

    /// A request to `mock/m` with one user message.
    fn says(text: &str) -> Value {
        json!({ "model": "mock/m", "messages": [{ "role": "user", "content": text }] })
    }

    fn ask(engine: &Engine, body: &Value) -> Decision {
        engine.complete(body.to_string().as_bytes())
    }

    fn completion(decision: Decision) -> Completion {
        match decision.reply {
            Reply::Answer(completion) => completion,
            other => panic!("expected an answer, got {other:?}"),
        }
    }

    fn refusal(decision: Decision) -> Refusal {
        match decision.reply {
            Reply::Refusal(refusal) => refusal,
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    fn content(engine: &Engine, body: &Value) -> String {
        completion(ask(engine, body)).content
    }

    fn record(engine: &Engine) -> Vec<Value> {
        engine
            .requests(None)
            .as_array()
            .expect("the record is a list")
            .clone()
    }

    const ECHO: &str = "rules:\n  - answer: { text: \"Echo.\" }";

    #[test]
    fn the_first_rule_whose_condition_holds_answers() {
        let engine = engine(
            r#"rules:
  - when: { user-matches: "aspirin" }
    answer: { text: "first" }
  - when: { user-matches: "aspirin|ibuprofen" }
    answer: { text: "second" }
  - answer: { text: "last" }"#,
        );
        assert_eq!(content(&engine, &says("aspirin, please")), "first");
        assert_eq!(content(&engine, &says("ibuprofen, please")), "second");
        assert_eq!(content(&engine, &says("something else")), "last");
        let rules: Vec<Value> = record(&engine)
            .iter()
            .map(|entry| entry["rule"].clone())
            .collect();
        assert_eq!(rules, [json!(0), json!(1), json!(2)]);
    }

    #[test]
    fn a_request_no_rule_matches_is_answered_500_and_recorded() {
        let engine =
            engine("rules:\n  - when: { user-matches: \"aspirin\" }\n    answer: { text: \"a\" }");
        let refusal = refusal(ask(&engine, &says("ibuprofen")));
        assert_eq!(refusal.status, 500);
        assert_eq!(refusal.kind, "server_error");
        assert_eq!(refusal.code, None);
        assert!(refusal.message.contains("no rule"), "{}", refusal.message);
        assert!(refusal.message.contains("mock/m"), "{}", refusal.message);
        let record = record(&engine);
        assert_eq!(record.len(), 1);
        assert_eq!(record[0]["call"], 1);
        assert_eq!(record[0]["fault"], Value::Null);
        assert_eq!(record[0]["rule"], Value::Null);
        assert_eq!(record[0]["answer"], Value::Null);
        assert_eq!(record[0]["status"], 500);
    }

    #[test]
    fn an_undeclared_model_is_answered_404_and_not_recorded() {
        let engine = engine(ECHO);
        let body =
            json!({ "model": "mock/other", "messages": [{ "role": "user", "content": "x" }] });
        let refusal = refusal(ask(&engine, &body));
        assert_eq!(refusal.status, 404);
        assert_eq!(refusal.kind, "invalid_request_error");
        assert_eq!(refusal.code, Some("model_not_found"));
        assert_eq!(record(&engine), Vec::<Value>::new());
    }

    #[test]
    fn a_body_that_is_not_a_chat_completion_request_is_refused_400_and_reaches_no_model() {
        let engine = engine(ECHO);
        let bodies = [
            "not json".to_owned(),
            String::new(),
            "[]".to_owned(),
            json!({ "messages": [{ "role": "user", "content": "x" }] }).to_string(),
            json!({ "model": 3, "messages": [{ "role": "user", "content": "x" }] }).to_string(),
            json!({ "model": "mock/m" }).to_string(),
            json!({ "model": "mock/m", "messages": [] }).to_string(),
            json!({ "model": "mock/m", "messages": "hello" }).to_string(),
        ];
        for body in bodies {
            let refusal = refusal(engine.complete(body.as_bytes()));
            assert_eq!(refusal.status, 400, "{body}");
            assert_eq!(refusal.kind, "invalid_request_error", "{body}");
            assert_eq!(refusal.code, None, "{body}");
        }
        assert_eq!(record(&engine), Vec::<Value>::new());
        // None of them was counted: the next request is the model's call 1.
        ask(&engine, &says("x"));
        assert_eq!(record(&engine)[0]["call"], 1);
    }

    #[test]
    fn a_streaming_request_is_refused_400_with_a_message_saying_so_and_not_recorded() {
        let engine = engine(ECHO);
        let mut body = says("x");
        body["stream"] = json!(true);
        let refusal = refusal(ask(&engine, &body));
        assert_eq!(refusal.status, 400);
        assert_eq!(refusal.kind, "invalid_request_error");
        assert!(refusal.message.contains("Streaming is not supported"));
        assert_eq!(record(&engine), Vec::<Value>::new());

        body["stream"] = json!(false);
        assert_eq!(content(&engine, &body), "Echo.");
        assert_eq!(record(&engine)[0]["call"], 1);
    }

    #[test]
    fn system_matches_reads_the_system_message_and_user_matches_the_last_user_message() {
        let engine = engine(
            r#"rules:
  - when: { system-matches: "judge", user-matches: "second" }
    answer: { text: "both" }
  - when: { user-matches: "first" }
    answer: { text: "an earlier user message" }
  - when: { system-matches: "second" }
    answer: { text: "a user message as the system message" }
  - answer: { text: "neither" }"#,
        );
        let body = json!({ "model": "mock/m", "messages": [
            { "role": "system", "content": "You are a judge." },
            { "role": "user", "content": "first" },
            { "role": "assistant", "content": "an answer" },
            { "role": "user", "content": "second" },
        ] });
        assert_eq!(content(&engine, &body), "both");
        // With no system message a `system-matches` condition does not hold.
        assert_eq!(content(&engine, &says("second")), "neither");
    }

    #[test]
    fn user_matches_does_not_hold_for_a_request_with_no_user_message() {
        let engine = engine(
            "rules:\n  - when: { user-matches: \".*\" }\n    answer: { text: \"user\" }\n  - answer: { text: \"none\" }",
        );
        let body = json!({ "model": "mock/m", "messages": [{ "role": "system", "content": "x" }] });
        assert_eq!(content(&engine, &body), "none");
    }

    #[test]
    fn any_matches_reads_every_message_and_a_pattern_is_not_anchored() {
        let engine = engine(
            "rules:\n  - when: { any-matches: \"needle\" }\n    answer: { text: \"found\" }\n  - answer: { text: \"absent\" }",
        );
        for role in ["system", "user", "assistant"] {
            let body = json!({ "model": "mock/m", "messages": [
                { "role": "user", "content": "hay" },
                { "role": role, "content": "hay with a needle in it" },
                { "role": "user", "content": "hay" },
            ] });
            assert_eq!(content(&engine, &body), "found", "{role}");
        }
        assert_eq!(content(&engine, &says("hay")), "absent");
    }

    #[test]
    fn a_message_of_parts_is_matched_on_its_text_parts_joined_by_a_newline() {
        let engine = engine(
            "rules:\n  - when: { user-matches: \"^one\\\\ntwo$\" }\n    answer: { text: \"joined\" }\n  - answer: { text: \"other\" }",
        );
        let body = json!({ "model": "mock/m", "messages": [{ "role": "user", "content": [
            { "type": "text", "text": "one" },
            { "type": "image_url", "image_url": { "url": "data:," } },
            { "type": "text", "text": "two" },
        ] }] });
        let completion = completion(ask(&engine, &body));
        assert_eq!(completion.content, "joined");
        // The computed prompt count reads the same text: two words.
        assert_eq!(completion.usage.prompt, 2);
    }

    #[test]
    fn a_temperature_condition_holds_when_every_bound_given_is_satisfied() {
        let engine = engine(
            r#"rules:
  - when: { temperature: { eq: 0 } }
    answer: { text: "zero" }
  - when: { temperature: { gt: 0, lt: 0.3 } }
    answer: { text: "low" }
  - when: { temperature: { ge: 0.3, le: 1 } }
    answer: { text: "middle" }
  - when: { temperature: { gt: 1 } }
    answer: { text: "high" }
  - answer: { text: "unstated" }"#,
        );
        let at = |temperature: Value| {
            let mut body = says("x");
            body["temperature"] = temperature;
            content(&engine, &body)
        };
        assert_eq!(at(json!(0)), "zero");
        assert_eq!(at(json!(0.0)), "zero");
        assert_eq!(at(json!(0.1)), "low");
        assert_eq!(at(json!(0.3)), "middle");
        assert_eq!(at(json!(1)), "middle");
        assert_eq!(at(json!(1.5)), "high");
        // A request that states no temperature satisfies no such condition.
        assert_eq!(content(&engine, &says("x")), "unstated");
        assert_eq!(at(Value::Null), "unstated");
    }

    #[test]
    fn a_calls_fault_selects_by_the_models_call_number_whatever_became_of_earlier_calls() {
        let engine = engine(
            r#"faults:
  - { calls: [1, 3], status: 429, retry-after: 2 }
rules:
  - when: { user-matches: "known" }
    answer: { text: "ok" }"#,
        );
        let statuses: Vec<Option<u16>> = ["known", "other", "known", "known"]
            .iter()
            .map(|text| match ask(&engine, &says(text)).reply {
                Reply::Answer(_) => Some(200),
                Reply::Refusal(refusal) => Some(refusal.status),
                _ => None,
            })
            .collect();
        // Call 2 matched no rule and still counted, so the fault met call 3.
        assert_eq!(statuses, [Some(429), Some(500), Some(429), Some(200)]);
        let calls: Vec<Value> = record(&engine)
            .iter()
            .map(|entry| {
                json!([
                    entry["call"],
                    entry["fault"],
                    entry["rule"],
                    entry["status"]
                ])
            })
            .collect();
        assert_eq!(
            calls,
            [
                json!([1, 0, null, 429]),
                json!([2, null, null, 500]),
                json!([3, 0, null, 429]),
                json!([4, null, 0, 200]),
            ]
        );
    }

    #[test]
    fn each_model_counts_its_own_calls() {
        let text = "format: mavai-mock-lm/1\nmodels:\n  mock/a:\n    faults:\n      - { calls: [2], status: 503 }\n    rules:\n      - answer: { text: \"a\" }\n  mock/b:\n    rules:\n      - answer: { text: \"b\" }\n";
        let engine = Engine::new(Config::from_text(text).expect("the test's file is valid"));
        let to = |model: &str| {
            let body = json!({ "model": model, "messages": [{ "role": "user", "content": "x" }] });
            matches!(ask(&engine, &body).reply, Reply::Answer(_))
        };
        assert!(to("mock/a"));
        assert!(to("mock/b"));
        assert!(to("mock/b"));
        assert!(!to("mock/a"), "the second call to mock/a meets its fault");
    }

    #[test]
    fn the_first_fault_that_selects_a_call_applies_and_the_others_are_not_tried() {
        let engine = engine(
            r"faults:
  - { calls: [2], status: 503 }
  - { calls: [1, 2], status: 429 }
  - { probability: 1, hang: true }
rules:
  - answer: { text: 'ok' }",
        );
        assert_eq!(refusal(ask(&engine, &says("x"))).status, 429);
        assert_eq!(refusal(ask(&engine, &says("x"))).status, 503);
        assert_eq!(ask(&engine, &says("x")).reply, Reply::Hang);
        let faults: Vec<Value> = record(&engine)
            .iter()
            .map(|entry| entry["fault"].clone())
            .collect();
        assert_eq!(faults, [json!(1), json!(0), json!(2)]);
    }

    #[test]
    fn a_status_fault_has_the_error_type_of_its_status_its_retry_after_and_its_message() {
        let engine = engine(
            r#"faults:
  - { calls: [1], status: 429, retry-after: 3 }
  - { calls: [2], status: 401, message: "No such key." }
  - { calls: [3], status: 400 }
  - { calls: [4], status: 503 }
  - { calls: [5], status: 599 }
rules:
  - answer: { text: "ok" }"#,
        );
        let next = || refusal(ask(&engine, &says("x")));

        let limited = next();
        assert_eq!((limited.status, limited.kind), (429, "rate_limit_error"));
        assert_eq!(limited.retry_after, Some(3));
        assert!(limited.message.contains("429"), "{}", limited.message);

        let unauthorised = next();
        assert_eq!(
            (unauthorised.status, unauthorised.kind),
            (401, "invalid_request_error")
        );
        assert_eq!(unauthorised.message, "No such key.");
        assert_eq!(unauthorised.retry_after, None);

        let bad = next();
        assert_eq!((bad.status, bad.kind), (400, "invalid_request_error"));
        let unavailable = next();
        assert_eq!(
            (unavailable.status, unavailable.kind),
            (503, "server_error")
        );
        let last = next();
        assert_eq!(
            (last.status, last.kind, last.code),
            (599, "server_error", None)
        );
    }

    #[test]
    fn a_delay_fault_delays_and_then_the_rules_answer() {
        let engine = engine(
            "faults:\n  - { calls: [1], delay-ms: 300 }\nrules:\n  - when: { user-matches: \"known\" }\n    answer: { text: \"ok\" }",
        );
        let decision = ask(&engine, &says("known"));
        assert_eq!(decision.delay_ms, Some(300));
        assert_eq!(completion(decision).content, "ok");
        let undelayed = ask(&engine, &says("known"));
        assert_eq!(undelayed.delay_ms, None);
        let record = record(&engine);
        assert_eq!(record[0]["fault"], 0);
        assert_eq!(record[0]["rule"], 0);
        assert_eq!(record[0]["answer"], 0);
        assert_eq!(record[0]["status"], 200);
        assert_eq!(record[1]["fault"], Value::Null);
    }

    #[test]
    fn a_delayed_call_that_no_rule_matches_is_still_delayed_and_answered_500() {
        let engine = engine(
            "faults:\n  - { calls: [1], delay-ms: 5 }\nrules:\n  - when: { user-matches: \"known\" }\n    answer: { text: \"ok\" }",
        );
        let decision = ask(&engine, &says("other"));
        assert_eq!(decision.delay_ms, Some(5));
        assert_eq!(refusal(decision).status, 500);
        let record = record(&engine);
        assert_eq!(record[0]["fault"], 0);
        assert_eq!(record[0]["rule"], Value::Null);
        assert_eq!(record[0]["status"], 500);
    }

    #[test]
    fn the_faults_that_send_no_answer_replace_it_and_are_recorded_with_what_was_sent() {
        let engine = engine(
            r"faults:
  - { calls: [1], hang: true }
  - { calls: [2], close-connection: true }
  - { calls: [3], malformed-body: true }
rules:
  - answer: { text: 'ok' }",
        );
        let replies: Vec<Reply> = (0..3).map(|_| ask(&engine, &says("x")).reply).collect();
        assert_eq!(
            replies,
            [Reply::Hang, Reply::CloseConnection, Reply::MalformedBody]
        );
        let sent: Vec<Value> = record(&engine)
            .iter()
            .map(|entry| {
                json!([
                    entry["fault"],
                    entry["rule"],
                    entry["answer"],
                    entry["status"]
                ])
            })
            .collect();
        assert_eq!(
            sent,
            [
                json!([0, null, null, null]),
                json!([1, null, null, null]),
                json!([2, null, null, 200]),
            ]
        );
    }

    #[test]
    fn a_probability_fault_applies_exactly_when_its_draw_is_below_the_probability() {
        let engine = seeded(
            11,
            "faults:\n  - { calls: [1000], status: 500 }\n  - { probability: 0.3, status: 503 }\nrules:\n  - answer: { text: \"ok\" }",
        );
        let body = says("the same request every time");
        let key = choice::content_key(&body["messages"]);
        let mut applied = 0;
        for occurrence in 0..200 {
            let expected =
                choice::draw(11, "mock/m", Purpose::Fault(1), occurrence, &key).is_below(0.3);
            let faulted = matches!(ask(&engine, &body).reply, Reply::Refusal(_));
            assert_eq!(faulted, expected, "occurrence {occurrence}");
            applied += u32::from(faulted);
        }
        assert!((30..=90).contains(&applied), "{applied} of 200 at 0.3");
    }

    #[test]
    fn a_fault_of_probability_one_applies_to_every_call() {
        let always = engine(
            "faults:\n  - { probability: 1, status: 503 }\nrules:\n  - answer: { text: \"ok\" }",
        );
        for index in 0..200 {
            let body = says(&format!("request {index}"));
            assert!(matches!(ask(&always, &body).reply, Reply::Refusal(_)));
        }
    }

    /// The weighted choice, end to end, against draws computed outside the
    /// crate: for each seed, model and request the vectors hold, the answer
    /// at each occurrence is the one the vectors' integer `n` chooses. The
    /// expected index is found here in whole numbers, `n * total` against
    /// `running * 2^64`, with no use of the crate's own comparison.
    #[test]
    fn weighted_answers_follow_the_published_computation() {
        const WEIGHTS: [u128; 4] = [90, 6, 3, 1];
        let vectors: Value = serde_json::from_str(VECTORS).expect("the vectors are JSON");
        let draws: Vec<&Value> = vectors["draws"]
            .as_array()
            .expect("draws")
            .iter()
            .filter(|draw| draw["purpose"] == "answer")
            .collect();
        let expected = |n: u128| {
            let total: u128 = WEIGHTS.iter().sum();
            let mut running = 0;
            WEIGHTS
                .iter()
                .position(|weight| {
                    running += weight;
                    n * total < running << 64
                })
                .expect("the last running sum is the total")
        };
        let mut checked = 0;
        for keyed in vectors["content_keys"].as_array().expect("content keys") {
            for first in &draws {
                // One engine for each seed and model the vectors name.
                let (seed, model) = (first["seed"].as_u64().expect("a seed"), &first["model"]);
                let mine: Vec<&&Value> = draws
                    .iter()
                    .filter(|draw| {
                        draw["seed"] == seed
                            && draw["model"] == *model
                            && draw["key"] == keyed["key"]
                    })
                    .collect();
                if mine
                    .first()
                    .is_none_or(|draw| !std::ptr::eq(**draw, *first))
                {
                    continue;
                }
                let name = model.as_str().expect("a model name");
                let text = format!(
                    "format: mavai-mock-lm/1\nseed: {seed}\nmodels:\n  {name}:\n    rules:\n      - answers:\n          - {{ weight: 90, text: \"0\" }}\n          - {{ weight: 6, text: \"1\" }}\n          - {{ weight: 3, text: \"2\" }}\n          - {{ weight: 1, text: \"3\" }}\n"
                );
                let engine =
                    Engine::new(Config::from_text(&text).expect("the test's file is valid"));
                let body = json!({ "model": name, "messages": keyed["messages"] });
                let last = mine
                    .iter()
                    .map(|draw| draw["occurrence"].as_u64().expect("an occurrence"))
                    .max()
                    .expect("at least one draw");
                for occurrence in 0..=last {
                    let answered = content(&engine, &body);
                    for draw in mine.iter().filter(|draw| draw["occurrence"] == occurrence) {
                        let n: u128 = draw["n"]
                            .as_str()
                            .expect("n as text")
                            .parse()
                            .expect("n is a whole number");
                        assert_eq!(
                            answered,
                            expected(n).to_string(),
                            "seed {seed}, {name}, occurrence {occurrence}"
                        );
                        checked += 1;
                    }
                }
            }
        }
        assert_eq!(
            checked,
            draws.len(),
            "every answer draw in the vectors is checked"
        );
        assert!(checked >= 18, "only {checked} draws");
    }

    const NOISY: &str = r#"faults:
  - { probability: 0.2, status: 503 }
rules:
  - answers:
      - { weight: 5, text: "pass" }
      - { weight: 3, text: "fail" }
      - { weight: 2, json: { verdict: cannot-judge } }"#;

    /// What a decision sends, as one comparable text.
    fn sent(decision: &Decision) -> String {
        match &decision.reply {
            Reply::Answer(completion) => completion.body().to_string(),
            Reply::Refusal(refusal) => refusal.body().to_string(),
            other => format!("{other:?}"),
        }
    }

    #[test]
    fn the_same_file_seed_and_requests_give_the_same_answers_on_every_run() {
        let run = || {
            let engine = seeded(42, NOISY);
            (0..300)
                .map(|index| sent(&ask(&engine, &says(&format!("question {}", index % 40)))))
                .collect::<Vec<_>>()
        };
        let first = run();
        assert_eq!(first, run());
        let distinct: std::collections::BTreeSet<&String> = first.iter().collect();
        assert!(
            distinct.len() >= 4,
            "the mix has every outcome: {distinct:?}"
        );
    }

    #[test]
    fn an_answer_does_not_depend_on_how_requests_with_other_content_interleave() {
        // Three tests each send their own request five times. However
        // their requests interleave, each test sees the same five answers.
        let answers = |order: &[usize]| {
            let engine = seeded(42, NOISY);
            let mut seen = vec![Vec::new(); 3];
            for &test in order {
                seen[test].push(sent(&ask(&engine, &says(&format!("test {test}")))));
            }
            seen
        };
        let in_turn = answers(&[0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2]);
        let mixed = answers(&[2, 0, 1, 1, 0, 2, 2, 1, 0, 0, 1, 2, 0, 2, 1]);
        let reversed = answers(&[2, 2, 2, 2, 2, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0]);
        assert_eq!(in_turn, mixed);
        assert_eq!(in_turn, reversed);
    }

    #[test]
    fn parallel_requests_get_the_answers_a_single_thread_gets() {
        let alone = {
            let engine = seeded(42, NOISY);
            (0..8)
                .map(|test| {
                    (0..25)
                        .map(|_| sent(&ask(&engine, &says(&format!("test {test}")))))
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        };
        let engine = seeded(42, NOISY);
        let together: Vec<Vec<String>> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..8)
                .map(|test| {
                    let engine = &engine;
                    scope.spawn(move || {
                        (0..25)
                            .map(|_| sent(&ask(engine, &says(&format!("test {test}")))))
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            threads
                .into_iter()
                .map(|thread| thread.join().expect("the thread finishes"))
                .collect()
        });
        assert_eq!(alone, together);
        assert_eq!(record(&engine).len(), 200);
    }

    #[test]
    fn the_content_key_reads_the_messages_and_no_other_field() {
        let engine = seeded(42, NOISY);
        let other = seeded(42, NOISY);
        for index in 0..50 {
            let plain = says(&format!("question {index}"));
            let mut dressed = plain.clone();
            dressed["temperature"] = json!(0.7);
            dressed["response_format"] = json!({ "type": "json_object" });
            dressed["user"] = json!("someone");
            assert_eq!(sent(&ask(&engine, &plain)), sent(&ask(&other, &dressed)));
        }
    }

    #[test]
    fn a_stated_usage_is_reported_and_the_total_is_its_sum() {
        let engine = engine(
            "rules:\n  - answer: { text: \"Up to 4 g in 24 hours.\", usage: { prompt: 50, completion: 10 } }",
        );
        let completion = completion(ask(&engine, &says("one two three")));
        assert_eq!(
            completion.usage,
            TokenUsage {
                prompt: 50,
                completion: 10
            }
        );
        assert_eq!(completion.body()["usage"]["total_tokens"], 60);
    }

    #[test]
    fn an_unstated_usage_is_counted_in_whitespace_separated_words() {
        let engine = engine("rules:\n  - answer: { text: \"Up to 4 g\\n in 24 hours. \" }");
        let body = json!({ "model": "mock/m", "messages": [
            { "role": "system", "content": "You are  helpful." },
            { "role": "user", "content": "\tHow much\nparacetamol? " },
            { "role": "assistant", "content": null },
            { "role": "user", "content": [{ "type": "text", "text": "And ibuprofen?" }] },
        ] });
        let completion = completion(ask(&engine, &body));
        assert_eq!(completion.usage.prompt, 3 + 3 + 2);
        assert_eq!(completion.usage.completion, 7);
        assert_eq!(completion.usage.total(), 15);
    }

    #[test]
    fn a_json_answer_is_sent_as_its_compact_text_and_a_text_answer_as_written() {
        let engine = engine(
            r#"rules:
  - when: { user-matches: "json" }
    answer: { json: { verdict: pass, reasoning: "It is fine.", score: 1 } }
  - answer: { text: "  { not: json }\n" }"#,
        );
        let sent = content(&engine, &says("json"));
        assert_eq!(
            serde_json::from_str::<Value>(&sent).expect("the content is JSON"),
            json!({ "verdict": "pass", "reasoning": "It is fine.", "score": 1 })
        );
        assert_eq!(
            sent.len(),
            r#"{"reasoning":"It is fine.","score":1,"verdict":"pass"}"#.len()
        );
        assert_eq!(content(&engine, &says("text")), "  { not: json }\n");
    }

    #[test]
    fn a_completion_has_the_chat_completion_shape_with_fixed_id_and_created() {
        let engine = engine("rules:\n  - answer: { text: \"Hello.\" }");
        let body = completion(ask(&engine, &says("Hi there, you"))).body();
        assert_eq!(
            body,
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
    fn a_refusal_has_the_openai_error_shape() {
        let engine = engine(ECHO);
        let unknown =
            json!({ "model": "mock/x", "messages": [{ "role": "user", "content": "x" }] });
        let body = refusal(ask(&engine, &unknown)).body();
        assert_eq!(
            body,
            json!({ "error": {
                "message": "The model `mock/x` does not exist",
                "type": "invalid_request_error",
                "param": null,
                "code": "model_not_found"
            } })
        );
        let malformed = refusal(engine.complete(b"{")).body();
        assert_eq!(malformed["error"]["code"], Value::Null);
        assert_eq!(malformed["error"]["param"], Value::Null);
    }

    #[test]
    fn the_record_holds_every_call_in_order_with_its_body_as_received() {
        let engine = engine(
            "rules:\n  - answers:\n      - { weight: 1, text: \"a\" }\n      - { weight: 1, text: \"b\" }",
        );
        let first = json!({
            "model": "mock/m",
            "messages": [{ "role": "user", "content": "one" }],
            "temperature": 0,
            "response_format": { "type": "json_schema", "json_schema": { "name": "n", "schema": {} } },
            "max_tokens": 12,
            "anything": [1, 2.5, null, "x"],
        });
        let second = says("two");
        let chosen = [content(&engine, &first), content(&engine, &second)];
        let record = record(&engine);
        assert_eq!(record.len(), 2);
        assert_eq!(record[0]["body"], first);
        assert_eq!(record[1]["body"], second);
        for (index, entry) in record.iter().enumerate() {
            assert_eq!(entry["model"], "mock/m");
            assert_eq!(entry["call"], index + 1);
            assert_eq!(entry["fault"], Value::Null);
            assert_eq!(entry["rule"], 0);
            assert_eq!(entry["status"], 200);
            let answer = usize::from(chosen[index] != "a");
            assert_eq!(entry["answer"], answer);
            let keys: Vec<&String> = entry.as_object().expect("an entry").keys().collect();
            assert_eq!(
                keys,
                ["answer", "body", "call", "fault", "model", "rule", "status"]
            );
        }
    }

    #[test]
    fn the_record_filtered_by_model_keeps_that_models_entries_and_compares_the_name_exactly() {
        let text = "format: mavai-mock-lm/1\nmodels:\n  mock/judge:\n    rules:\n      - answer: { text: \"a\" }\n  mock/judge-b:\n    rules:\n      - answer: { text: \"b\" }\n";
        let engine = Engine::new(Config::from_text(text).expect("the test's file is valid"));
        for model in [
            "mock/judge",
            "mock/judge-b",
            "mock/judge",
            "mock/judge-b",
            "mock/judge-b",
        ] {
            let body = json!({ "model": model, "messages": [{ "role": "user", "content": "x" }] });
            ask(&engine, &body);
        }
        let calls = |model: &str| -> Vec<Value> {
            engine
                .requests(Some(model))
                .as_array()
                .expect("a list")
                .iter()
                .map(|entry| {
                    assert_eq!(entry["model"], model);
                    entry["call"].clone()
                })
                .collect()
        };
        assert_eq!(calls("mock/judge"), [json!(1), json!(2)]);
        assert_eq!(calls("mock/judge-b"), [json!(1), json!(2), json!(3)]);
        assert_eq!(calls("mock/judg"), Vec::<Value>::new());
        assert_eq!(calls("MOCK/JUDGE"), Vec::<Value>::new());
        assert_eq!(calls("mock/absent"), Vec::<Value>::new());
        assert_eq!(record(&engine).len(), 5);
    }

    #[test]
    fn a_reset_clears_the_record_and_the_counters_so_the_engine_answers_as_when_new() {
        let model = r#"faults:
  - { calls: [2], status: 429 }
  - { probability: 0.3, status: 503 }
rules:
  - answers:
      - { weight: 1, text: "a" }
      - { weight: 1, text: "b" }
      - { weight: 1, text: "c" }"#;
        let engine = seeded(5, model);
        let run = |engine: &Engine| {
            (0..40)
                .map(|index| sent(&ask(engine, &says(&format!("question {}", index % 4)))))
                .collect::<Vec<_>>()
        };
        let first = run(&engine);
        let recorded = engine.requests(None);
        engine.reset();
        assert_eq!(record(&engine), Vec::<Value>::new());
        assert_eq!(run(&engine), first);
        assert_eq!(engine.requests(None), recorded);
        assert_eq!(run(&seeded(5, model)), first);
    }
}
