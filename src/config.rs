//! The configuration file: its types, loading and validation.
//!
//! One YAML file in the format `mavai-mock-lm/1` tells the server
//! everything it answers. The file is read into a [`Config`] in one pass
//! that validates as it goes: the first fault stops the reading and is
//! reported with the place it was found, such as
//! `models["mock/echo"].rules[0].answer`.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use regex::Regex;
use serde_yaml::{Mapping, Value};

/// The identifier of the configuration format this crate reads.
pub const FORMAT: &str = "mavai-mock-lm/1";

/// A validated configuration: every model the server answers for.
#[derive(Debug, Clone)]
pub struct Config {
    pub(crate) seed: u64,
    pub(crate) models: BTreeMap<String, Model>,
}

/// A fault in a configuration file, with the place it was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    place: String,
    message: String,
}

impl ConfigError {
    fn new(place: &str, message: impl Into<String>) -> Self {
        Self {
            place: place.to_owned(),
            message: message.into(),
        }
    }

    /// Where in the file the fault is, as a path from the top of the
    /// document; empty when the fault is not at one place (a file that
    /// cannot be read, or text that is not YAML).
    #[must_use]
    pub fn place(&self) -> &str {
        &self.place
    }

    /// What is wrong there.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.place.is_empty() {
            f.write_str(&self.message)
        } else {
            write!(f, "{}: {}", self.place, self.message)
        }
    }
}

impl std::error::Error for ConfigError {}

type Parsed<T> = Result<T, ConfigError>;

fn fault<T>(place: &str, message: impl Into<String>) -> Parsed<T> {
    Err(ConfigError::new(place, message))
}

#[derive(Debug, Clone)]
pub(crate) struct Model {
    pub(crate) rules: Vec<Rule>,
    pub(crate) faults: Vec<Fault>,
}

#[derive(Debug, Clone)]
pub(crate) struct Rule {
    pub(crate) when: Condition,
    pub(crate) answers: Answers,
}

/// What a rule answers with: one answer, or a seeded choice among several.
#[derive(Debug, Clone)]
pub(crate) enum Answers {
    One(Answer),
    Weighted(Vec<WeightedAnswer>),
}

#[derive(Debug, Clone)]
pub(crate) struct WeightedAnswer {
    pub(crate) weight: f64,
    pub(crate) answer: Answer,
}

#[derive(Debug, Clone)]
pub(crate) struct Answer {
    pub(crate) content: Content,
    pub(crate) usage: Option<Usage>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Content {
    Text(String),
    Json(serde_json::Value),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Usage {
    pub(crate) prompt: u64,
    pub(crate) completion: u64,
}

/// A rule's `when:`. Every condition given must hold; one with none given
/// always holds.
#[derive(Debug, Clone, Default)]
pub(crate) struct Condition {
    pub(crate) system_matches: Option<Regex>,
    pub(crate) user_matches: Option<Regex>,
    pub(crate) any_matches: Option<Regex>,
    pub(crate) temperature: Option<TemperatureBounds>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct TemperatureBounds {
    pub(crate) lt: Option<f64>,
    pub(crate) le: Option<f64>,
    pub(crate) gt: Option<f64>,
    pub(crate) ge: Option<f64>,
    pub(crate) eq: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Fault {
    pub(crate) selector: Selector,
    pub(crate) action: Action,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Selector {
    Calls(Vec<u64>),
    Probability(f64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Action {
    Status {
        code: u16,
        retry_after: Option<u64>,
        message: Option<String>,
    },
    DelayMs(u64),
    Hang,
    MalformedBody,
    CloseConnection,
}

impl Config {
    /// Reads and validates the configuration file at `path`.
    ///
    /// # Errors
    ///
    /// Returns the first fault found: a file that cannot be read, text
    /// that is not YAML, or anything the format refuses.
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self, ConfigError> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path).map_err(|error| {
            ConfigError::new("", format!("cannot read {}: {error}", path.display()))
        })?;
        Self::from_text(&text)
    }

    /// Reads and validates a configuration from the text of a file.
    ///
    /// # Errors
    ///
    /// Returns the first fault found: text that is not YAML, or anything
    /// the format refuses.
    pub fn from_text(text: &str) -> Result<Self, ConfigError> {
        let document: Value = serde_yaml::from_str(text)
            .map_err(|error| ConfigError::new("", format!("not valid YAML: {error}")))?;
        parse_file(&document)
    }
}

// ── reading values ──────────────────────────────────────────────────────

/// The value as a mapping whose keys are all strings.
fn string_keyed<'a>(value: &'a Value, place: &str) -> Parsed<&'a Mapping> {
    let Value::Mapping(mapping) = value else {
        return fault(place, "must be a mapping");
    };
    if mapping.keys().any(|key| !key.is_string()) {
        return fault(place, "has a key that is not a string");
    }
    Ok(mapping)
}

/// The value as a mapping with no key outside `allowed`.
fn mapping_of<'a>(value: &'a Value, place: &str, allowed: &[&str]) -> Parsed<&'a Mapping> {
    let mapping = string_keyed(value, place)?;
    for key in mapping.keys().filter_map(Value::as_str) {
        if !allowed.contains(&key) {
            return fault(place, format!("unknown key `{key}`"));
        }
    }
    Ok(mapping)
}

fn sequence_of<'a>(value: &'a Value, place: &str, at_least: usize) -> Parsed<&'a [Value]> {
    let Value::Sequence(items) = value else {
        return fault(place, "must be a list");
    };
    if items.len() < at_least {
        let noun = if at_least == 1 { "entry" } else { "entries" };
        return fault(place, format!("needs at least {at_least} {noun}"));
    }
    Ok(items)
}

fn required<'a>(mapping: &'a Mapping, key: &str, place: &str) -> Parsed<&'a Value> {
    mapping
        .get(key)
        .map_or_else(|| fault(place, format!("missing required key `{key}`")), Ok)
}

fn child(place: &str, key: &str) -> String {
    if place.is_empty() {
        key.to_owned()
    } else {
        format!("{place}.{key}")
    }
}

fn item(place: &str, index: usize) -> String {
    format!("{place}[{index}]")
}

/// Whole numbers up to this bound are exact in a double, so a YAML `3.0`
/// can be read as the integer it states.
const MAX_EXACT_INTEGER: f64 = 9_007_199_254_740_992.0;

/// A non-negative integer. A number written with a zero fraction (`3.0`)
/// is the integer it states, as it is under the format's JSON Schema.
fn integer(value: &Value, place: &str) -> Parsed<u64> {
    let Value::Number(number) = value else {
        return fault(place, "must be a non-negative integer");
    };
    if let Some(whole) = number.as_u64() {
        return Ok(whole);
    }
    match number.as_f64() {
        Some(float) if float >= 0.0 && float.fract() == 0.0 && float <= MAX_EXACT_INTEGER =>
        {
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "checked: non-negative, whole, at most 2^53"
            )]
            Ok(float as u64)
        }
        _ => fault(place, "must be a non-negative integer"),
    }
}

fn integer_in(value: &Value, place: &str, low: u64, high: u64) -> Parsed<u64> {
    let whole = integer(value, place)?;
    if whole < low || whole > high {
        return fault(place, format!("must be an integer from {low} to {high}"));
    }
    Ok(whole)
}

fn number(value: &Value, place: &str) -> Parsed<f64> {
    match value.as_f64() {
        Some(float) if float.is_finite() => Ok(float),
        _ => fault(place, "must be a number"),
    }
}

fn string<'a>(value: &'a Value, place: &str) -> Parsed<&'a str> {
    value
        .as_str()
        .map_or_else(|| fault(place, "must be a string"), Ok)
}

fn non_empty_string<'a>(value: &'a Value, place: &str) -> Parsed<&'a str> {
    let text = string(value, place)?;
    if text.is_empty() {
        return fault(place, "must not be empty");
    }
    Ok(text)
}

/// The JSON value a YAML value states. JSON has no tags, no keys that are
/// not strings and no numbers that are not finite, so a `json:` answer
/// holding any of those is refused.
pub(crate) fn yaml_to_json(value: &Value, place: &str) -> Parsed<serde_json::Value> {
    use serde_json::Value as Json;
    Ok(match value {
        Value::Null => Json::Null,
        Value::Bool(flag) => Json::Bool(*flag),
        Value::String(text) => Json::String(text.clone()),
        Value::Number(number) => {
            if let Some(whole) = number.as_u64() {
                Json::from(whole)
            } else if let Some(whole) = number.as_i64() {
                Json::from(whole)
            } else {
                match number.as_f64().and_then(serde_json::Number::from_f64) {
                    Some(float) => Json::Number(float),
                    None => return fault(place, "is a number JSON cannot hold"),
                }
            }
        }
        Value::Sequence(items) => Json::Array(
            items
                .iter()
                .enumerate()
                .map(|(index, entry)| yaml_to_json(entry, &item(place, index)))
                .collect::<Parsed<_>>()?,
        ),
        Value::Mapping(_) => {
            let mut object = serde_json::Map::new();
            for (key, entry) in string_keyed(value, place)? {
                let key = key.as_str().unwrap_or_default();
                object.insert(key.to_owned(), yaml_to_json(entry, &child(place, key))?);
            }
            Json::Object(object)
        }
        Value::Tagged(_) => return fault(place, "uses a YAML tag, which JSON cannot hold"),
    })
}

// ── the file ────────────────────────────────────────────────────────────

fn parse_file(document: &Value) -> Parsed<Config> {
    let Value::Mapping(_) = document else {
        return fault("", "the file must be a mapping with `format` and `models`");
    };
    let file =
        mapping_of(document, "", &["format", "seed", "models"]).map_err(|error| at_top(&error))?;
    let format = required(file, "format", "").map_err(|error| at_top(&error))?;
    if format.as_str() != Some(FORMAT) {
        return fault("format", format!("must be `{FORMAT}`"));
    }
    let seed = file
        .get("seed")
        .map(|seed| integer(seed, "seed"))
        .transpose()?
        .unwrap_or(0);
    let declared = string_keyed(
        required(file, "models", "").map_err(|error| at_top(&error))?,
        "models",
    )?;
    if declared.is_empty() {
        return fault("models", "needs at least one model");
    }
    let mut models = BTreeMap::new();
    for (name, definition) in declared {
        let name = name.as_str().unwrap_or_default();
        let place = format!("models[\"{name}\"]");
        if name.strip_prefix("mock/").is_none_or(str::is_empty) {
            return fault(&place, "a model name must begin `mock/`");
        }
        models.insert(name.to_owned(), parse_model(definition, &place)?);
    }
    Ok(Config { seed, models })
}

/// A fault at the top of the document has no path; say where it is.
fn at_top(error: &ConfigError) -> ConfigError {
    ConfigError::new("", format!("at the top of the file: {}", error.message))
}

fn parse_model(value: &Value, place: &str) -> Parsed<Model> {
    let model = mapping_of(value, place, &["rules", "faults"])?;
    let rules_place = child(place, "rules");
    let rules = sequence_of(required(model, "rules", place)?, &rules_place, 1)?
        .iter()
        .enumerate()
        .map(|(index, rule)| parse_rule(rule, &item(&rules_place, index)))
        .collect::<Parsed<_>>()?;
    let faults = match model.get("faults") {
        None => Vec::new(),
        Some(faults) => {
            let faults_place = child(place, "faults");
            sequence_of(faults, &faults_place, 1)?
                .iter()
                .enumerate()
                .map(|(index, entry)| parse_fault(entry, &item(&faults_place, index)))
                .collect::<Parsed<_>>()?
        }
    };
    Ok(Model { rules, faults })
}

fn parse_rule(value: &Value, place: &str) -> Parsed<Rule> {
    let rule = mapping_of(value, place, &["when", "answer", "answers"])?;
    let when = rule
        .get("when")
        .map(|when| parse_condition(when, &child(place, "when")))
        .transpose()?
        .unwrap_or_default();
    let answers = match (rule.get("answer"), rule.get("answers")) {
        (Some(answer), None) => {
            Answers::One(parse_answer(answer, &child(place, "answer"), &ANSWER_KEYS)?)
        }
        (None, Some(answers)) => {
            let answers_place = child(place, "answers");
            let weighted = sequence_of(answers, &answers_place, 2)?
                .iter()
                .enumerate()
                .map(|(index, entry)| parse_weighted(entry, &item(&answers_place, index)))
                .collect::<Parsed<_>>()?;
            Answers::Weighted(weighted)
        }
        (None, None) => return fault(place, "needs one of `answer` and `answers`"),
        (Some(_), Some(_)) => return fault(place, "has both `answer` and `answers`; give one"),
    };
    Ok(Rule { when, answers })
}

const ANSWER_KEYS: [&str; 3] = ["text", "json", "usage"];
const WEIGHTED_ANSWER_KEYS: [&str; 4] = ["weight", "text", "json", "usage"];

fn parse_weighted(value: &Value, place: &str) -> Parsed<WeightedAnswer> {
    let answer = parse_answer(value, place, &WEIGHTED_ANSWER_KEYS)?;
    let weight_place = child(place, "weight");
    let entry = string_keyed(value, place)?;
    let weight = number(required(entry, "weight", place)?, &weight_place)?;
    if weight <= 0.0 {
        return fault(&weight_place, "must be a positive number");
    }
    Ok(WeightedAnswer { weight, answer })
}

fn parse_answer(value: &Value, place: &str, keys: &[&str]) -> Parsed<Answer> {
    let answer = mapping_of(value, place, keys)?;
    let content = match (answer.get("text"), answer.get("json")) {
        (Some(text), None) => Content::Text(string(text, &child(place, "text"))?.to_owned()),
        (None, Some(json)) => Content::Json(yaml_to_json(json, &child(place, "json"))?),
        (None, None) => return fault(place, "needs one of `text` and `json`"),
        (Some(_), Some(_)) => return fault(place, "has both `text` and `json`; give one"),
    };
    let usage = answer
        .get("usage")
        .map(|usage| parse_usage(usage, &child(place, "usage")))
        .transpose()?;
    Ok(Answer { content, usage })
}

fn parse_usage(value: &Value, place: &str) -> Parsed<Usage> {
    let usage = mapping_of(value, place, &["prompt", "completion"])?;
    let prompt = integer(required(usage, "prompt", place)?, &child(place, "prompt"))?;
    let completion = integer(
        required(usage, "completion", place)?,
        &child(place, "completion"),
    )?;
    if prompt.checked_add(completion).is_none() {
        return fault(
            place,
            format!(
                "the total of prompt and completion tokens exceeds {}",
                u64::MAX
            ),
        );
    }
    Ok(Usage { prompt, completion })
}

fn parse_condition(value: &Value, place: &str) -> Parsed<Condition> {
    let keys = [
        "system-matches",
        "user-matches",
        "any-matches",
        "temperature",
    ];
    let condition = mapping_of(value, place, &keys)?;
    if condition.is_empty() {
        return fault(place, "needs at least one condition");
    }
    let pattern = |key: &str| -> Parsed<Option<Regex>> {
        condition
            .get(key)
            .map(|pattern| parse_pattern(pattern, &child(place, key)))
            .transpose()
    };
    Ok(Condition {
        system_matches: pattern("system-matches")?,
        user_matches: pattern("user-matches")?,
        any_matches: pattern("any-matches")?,
        temperature: condition
            .get("temperature")
            .map(|bounds| parse_temperature(bounds, &child(place, "temperature")))
            .transpose()?,
    })
}

fn parse_pattern(value: &Value, place: &str) -> Parsed<Regex> {
    let pattern = non_empty_string(value, place)?;
    Regex::new(pattern)
        .map_err(|error| ConfigError::new(place, format!("not a regular expression: {error}")))
}

fn parse_temperature(value: &Value, place: &str) -> Parsed<TemperatureBounds> {
    let bounds = mapping_of(value, place, &["lt", "le", "gt", "ge", "eq"])?;
    if bounds.is_empty() {
        return fault(
            place,
            "needs at least one bound: `lt`, `le`, `gt`, `ge` or `eq`",
        );
    }
    let bound = |key: &str| -> Parsed<Option<f64>> {
        bounds
            .get(key)
            .map(|bound| number(bound, &child(place, key)))
            .transpose()
    };
    Ok(TemperatureBounds {
        lt: bound("lt")?,
        le: bound("le")?,
        gt: bound("gt")?,
        ge: bound("ge")?,
        eq: bound("eq")?,
    })
}

const SELECTOR_KEYS: [&str; 2] = ["calls", "probability"];
const ACTION_KEYS: [&str; 5] = [
    "status",
    "delay-ms",
    "hang",
    "malformed-body",
    "close-connection",
];
const FAULT_KEYS: [&str; 9] = [
    "calls",
    "probability",
    "status",
    "retry-after",
    "message",
    "delay-ms",
    "hang",
    "malformed-body",
    "close-connection",
];

fn parse_fault(value: &Value, place: &str) -> Parsed<Fault> {
    let entry = mapping_of(value, place, &FAULT_KEYS)?;
    let given = |keys: &[&'static str]| -> Vec<&'static str> {
        keys.iter()
            .copied()
            .filter(|key| entry.contains_key(*key))
            .collect()
    };
    let selector = match given(&SELECTOR_KEYS).as_slice() {
        ["calls"] => Selector::Calls(parse_calls(&entry["calls"], &child(place, "calls"))?),
        ["probability"] => {
            let probability_place = child(place, "probability");
            let probability = number(&entry["probability"], &probability_place)?;
            if probability <= 0.0 || probability > 1.0 {
                return fault(&probability_place, "must be greater than 0 and at most 1");
            }
            Selector::Probability(probability)
        }
        [] => return fault(place, "needs one selector: `calls` or `probability`"),
        _ => return fault(place, "has both `calls` and `probability`; give one"),
    };
    let action = match given(&ACTION_KEYS).as_slice() {
        ["status"] => parse_status(entry, place)?,
        ["delay-ms"] => Action::DelayMs(integer_in(
            &entry["delay-ms"],
            &child(place, "delay-ms"),
            1,
            u64::MAX,
        )?),
        [flag] => {
            if entry[*flag] != Value::Bool(true) {
                return fault(&child(place, flag), "must be `true`");
            }
            match *flag {
                "hang" => Action::Hang,
                "malformed-body" => Action::MalformedBody,
                _ => Action::CloseConnection,
            }
        }
        [] => {
            return fault(
                place,
                "needs one action: `status`, `delay-ms`, `hang`, `malformed-body` or `close-connection`",
            );
        }
        _ => return fault(place, "has more than one action; give one"),
    };
    if !matches!(action, Action::Status { .. }) {
        for key in ["retry-after", "message"] {
            if entry.contains_key(key) {
                return fault(place, format!("`{key}` goes with `status` only"));
            }
        }
    }
    Ok(Fault { selector, action })
}

fn parse_calls(value: &Value, place: &str) -> Parsed<Vec<u64>> {
    let mut calls = Vec::new();
    for (index, entry) in sequence_of(value, place, 1)?.iter().enumerate() {
        let entry_place = item(place, index);
        let call = integer(entry, &entry_place)?;
        if call == 0 {
            return fault(&entry_place, "calls are counted from 1");
        }
        if calls.contains(&call) {
            return fault(&entry_place, format!("call {call} is listed twice"));
        }
        calls.push(call);
    }
    Ok(calls)
}

fn parse_status(entry: &Mapping, place: &str) -> Parsed<Action> {
    let code = integer_in(&entry["status"], &child(place, "status"), 400, 599)?;
    let retry_after = entry
        .get("retry-after")
        .map(|seconds| integer(seconds, &child(place, "retry-after")))
        .transpose()?;
    let message = entry
        .get("message")
        .map(|message| non_empty_string(message, &child(place, "message")).map(str::to_owned))
        .transpose()?;
    Ok(Action::Status {
        code: u16::try_from(code).expect("a status from 400 to 599 fits in u16"),
        retry_after,
        message,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCHEMA: &str = include_str!("../vendor/mavai-R/mavai-mock-lm-1.schema.json");
    const JUDGED: &str = include_str!("../vendor/mavai-R/mock/judged.yaml");

    /// A file with one model, `mock/m`, whose definition is `model`.
    fn with_model(model: &str) -> String {
        let mut indented = String::new();
        for line in model.lines() {
            indented.push_str("    ");
            indented.push_str(line);
            indented.push('\n');
        }
        format!("format: mavai-mock-lm/1\nmodels:\n  mock/m:\n{indented}")
    }

    /// A file with one model whose only rule is `rule`.
    fn with_rule(rule: &str) -> String {
        let mut lines = rule.lines();
        let first = lines.next().unwrap_or_default();
        let mut rest = String::new();
        for line in lines {
            rest.push_str("\n  ");
            rest.push_str(line);
        }
        with_model(&format!("rules:\n- {first}{rest}"))
    }

    /// A file with one model that answers "ok" and has the one fault `entry`.
    fn with_fault(entry: &str) -> String {
        with_model(&format!(
            "faults:\n- {entry}\nrules:\n- answer: {{ text: ok }}"
        ))
    }

    fn refusal(text: &str) -> ConfigError {
        Config::from_text(text).expect_err("the file should be refused")
    }

    /// Whether the format's published JSON Schema accepts the file.
    fn schema_accepts(text: &str) -> bool {
        let schema: serde_json::Value = serde_json::from_str(SCHEMA).unwrap();
        let validator = jsonschema::validator_for(&schema).unwrap();
        let document: Value = serde_yaml::from_str(text).unwrap();
        let instance = yaml_to_json(&document, "").unwrap();
        validator.is_valid(&instance)
    }

    fn valid_files() -> Vec<(&'static str, String)> {
        vec![
            (
                "the simplest file",
                with_rule("answer: { text: \"Hello.\" }"),
            ),
            (
                "a seed",
                format!("seed: 42\n{}", with_rule("answer: { text: a }")),
            ),
            (
                "a json answer",
                with_rule("answer: { json: { a: [1, 2.5, null, true] } }"),
            ),
            (
                "a json answer that is null",
                with_rule("answer: { json: null }"),
            ),
            (
                "stated usage",
                with_rule("answer: { text: a, usage: { prompt: 3, completion: 0 } }"),
            ),
            (
                "weighted answers",
                with_rule("answers:\n- { weight: 95, text: a }\n- { weight: 0.5, json: {} }"),
            ),
            (
                "every condition",
                with_rule(
                    "when: { system-matches: a, user-matches: b, any-matches: c, temperature: { lt: 1, le: 1, gt: 0, ge: 0, eq: 0.5 } }\nanswer: { text: a }",
                ),
            ),
            (
                "calls with a status",
                with_fault("{ calls: [1, 2], status: 429, retry-after: 1, message: slow down }"),
            ),
            (
                "probability one",
                with_fault("{ probability: 1, status: 500 }"),
            ),
            (
                "a delay",
                with_fault("{ probability: 0.25, delay-ms: 300 }"),
            ),
            ("a hang", with_fault("{ calls: [2], hang: true }")),
            (
                "a malformed body",
                with_fault("{ calls: [1], malformed-body: true }"),
            ),
            (
                "a closed connection",
                with_fault("{ calls: [1], close-connection: true }"),
            ),
            (
                "an integer written with a zero fraction",
                with_fault("{ calls: [1.0], status: 503.0 }"),
            ),
        ]
    }

    /// One file per refusal, with the place the message must name.
    fn invalid_files() -> Vec<(&'static str, String, &'static str)> {
        let rule = |text: &str| with_rule(text);
        vec![
            ("no format", "models: { mock/m: { rules: [ { answer: { text: a } } ] } }".to_owned(), ""),
            ("another format", "format: mavai-mock-lm/2\nmodels: { mock/m: { rules: [ { answer: { text: a } } ] } }".to_owned(), "format"),
            ("no models", "format: mavai-mock-lm/1".to_owned(), ""),
            ("an empty models mapping", "format: mavai-mock-lm/1\nmodels: {}".to_owned(), "models"),
            ("an unknown key at the top", format!("extra: 1\n{}", rule("answer: { text: a }")), ""),
            ("a negative seed", format!("seed: -1\n{}", rule("answer: { text: a }")), "seed"),
            ("a fractional seed", format!("seed: 1.5\n{}", rule("answer: { text: a }")), "seed"),
            ("a model name without the prefix", "format: mavai-mock-lm/1\nmodels: { gpt-4: { rules: [ { answer: { text: a } } ] } }".to_owned(), "models[\"gpt-4\"]"),
            ("a model name that is the prefix alone", "format: mavai-mock-lm/1\nmodels: { mock/: { rules: [ { answer: { text: a } } ] } }".to_owned(), "models[\"mock/\"]"),
            ("a model with no rules key", with_model("faults:\n- { calls: [1], hang: true }"), "models[\"mock/m\"]"),
            ("an empty rules list", with_model("rules: []"), "models[\"mock/m\"].rules"),
            ("an unknown key in a model", with_model("rules:\n- answer: { text: a }\nextra: 1"), "models[\"mock/m\"]"),
            ("an empty faults list", with_model("faults: []\nrules:\n- answer: { text: a }"), "models[\"mock/m\"].faults"),
            ("a rule with neither answer nor answers", rule("when: { user-matches: a }"), "models[\"mock/m\"].rules[0]"),
            ("a rule with both answer and answers", rule("answer: { text: a }\nanswers:\n- { weight: 1, text: a }\n- { weight: 1, text: b }"), "models[\"mock/m\"].rules[0]"),
            ("an unknown key in a rule", rule("answer: { text: a }\nextra: 1"), "models[\"mock/m\"].rules[0]"),
            ("one weighted answer", rule("answers:\n- { weight: 1, text: a }"), "models[\"mock/m\"].rules[0].answers"),
            ("an answer with neither text nor json", rule("answer: { usage: { prompt: 1, completion: 1 } }"), "models[\"mock/m\"].rules[0].answer"),
            ("an answer with both text and json", rule("answer: { text: a, json: 1 }"), "models[\"mock/m\"].rules[0].answer"),
            ("a text that is not a string", rule("answer: { text: 5 }"), "models[\"mock/m\"].rules[0].answer.text"),
            ("an unknown key in an answer", rule("answer: { text: a, extra: 1 }"), "models[\"mock/m\"].rules[0].answer"),
            ("a weight on a single answer", rule("answer: { text: a, weight: 1 }"), "models[\"mock/m\"].rules[0].answer"),
            ("usage without completion", rule("answer: { text: a, usage: { prompt: 1 } }"), "models[\"mock/m\"].rules[0].answer.usage"),
            ("negative usage", rule("answer: { text: a, usage: { prompt: -1, completion: 1 } }"), "models[\"mock/m\"].rules[0].answer.usage.prompt"),
            ("a weighted answer with no weight", rule("answers:\n- { text: a }\n- { weight: 1, text: b }"), "models[\"mock/m\"].rules[0].answers[0]"),
            ("a zero weight", rule("answers:\n- { weight: 0, text: a }\n- { weight: 1, text: b }"), "models[\"mock/m\"].rules[0].answers[0].weight"),
            ("an empty when", rule("when: {}\nanswer: { text: a }"), "models[\"mock/m\"].rules[0].when"),
            ("an unknown condition", rule("when: { header-matches: a }\nanswer: { text: a }"), "models[\"mock/m\"].rules[0].when"),
            ("an empty pattern", rule("when: { user-matches: \"\" }\nanswer: { text: a }"), "models[\"mock/m\"].rules[0].when.user-matches"),
            ("empty temperature bounds", rule("when: { temperature: {} }\nanswer: { text: a }"), "models[\"mock/m\"].rules[0].when.temperature"),
            ("an unknown temperature bound", rule("when: { temperature: { max: 1 } }\nanswer: { text: a }"), "models[\"mock/m\"].rules[0].when.temperature"),
            ("a temperature bound that is not a number", rule("when: { temperature: { lt: low } }\nanswer: { text: a }"), "models[\"mock/m\"].rules[0].when.temperature.lt"),
            ("a fault with no selector", with_fault("{ status: 500 }"), "models[\"mock/m\"].faults[0]"),
            ("a fault with two selectors", with_fault("{ calls: [1], probability: 0.5, status: 500 }"), "models[\"mock/m\"].faults[0]"),
            ("a fault with no action", with_fault("{ calls: [1] }"), "models[\"mock/m\"].faults[0]"),
            ("a fault with two actions", with_fault("{ calls: [1], status: 500, hang: true }"), "models[\"mock/m\"].faults[0]"),
            ("an unknown key in a fault", with_fault("{ calls: [1], status: 500, extra: 1 }"), "models[\"mock/m\"].faults[0]"),
            ("an empty calls list", with_fault("{ calls: [], status: 500 }"), "models[\"mock/m\"].faults[0].calls"),
            ("call zero", with_fault("{ calls: [0], status: 500 }"), "models[\"mock/m\"].faults[0].calls[0]"),
            ("a call listed twice", with_fault("{ calls: [1, 1], status: 500 }"), "models[\"mock/m\"].faults[0].calls[1]"),
            ("probability zero", with_fault("{ probability: 0, status: 500 }"), "models[\"mock/m\"].faults[0].probability"),
            ("probability above one", with_fault("{ probability: 1.5, status: 500 }"), "models[\"mock/m\"].faults[0].probability"),
            ("a status below 400", with_fault("{ calls: [1], status: 200 }"), "models[\"mock/m\"].faults[0].status"),
            ("a status above 599", with_fault("{ calls: [1], status: 600 }"), "models[\"mock/m\"].faults[0].status"),
            ("a negative retry-after", with_fault("{ calls: [1], status: 429, retry-after: -1 }"), "models[\"mock/m\"].faults[0].retry-after"),
            ("an empty message", with_fault("{ calls: [1], status: 429, message: \"\" }"), "models[\"mock/m\"].faults[0].message"),
            ("retry-after without a status", with_fault("{ calls: [1], hang: true, retry-after: 1 }"), "models[\"mock/m\"].faults[0]"),
            ("a message without a status", with_fault("{ calls: [1], delay-ms: 5, message: late }"), "models[\"mock/m\"].faults[0]"),
            ("a zero delay", with_fault("{ calls: [1], delay-ms: 0 }"), "models[\"mock/m\"].faults[0].delay-ms"),
            ("hang that is not true", with_fault("{ calls: [1], hang: false }"), "models[\"mock/m\"].faults[0].hang"),
            ("malformed-body that is not true", with_fault("{ calls: [1], malformed-body: yes please }"), "models[\"mock/m\"].faults[0].malformed-body"),
            ("close-connection that is not true", with_fault("{ calls: [1], close-connection: 1 }"), "models[\"mock/m\"].faults[0].close-connection"),
        ]
    }

    #[test]
    fn accepts_every_valid_file_as_the_schema_does() {
        for (name, text) in valid_files() {
            if let Err(error) = Config::from_text(&text) {
                panic!("{name}: refused with `{error}`\n{text}");
            }
            assert!(
                schema_accepts(&text),
                "{name}: the schema refuses it\n{text}"
            );
        }
    }

    #[test]
    fn refuses_every_invalid_file_as_the_schema_does_and_names_the_place() {
        for (name, text, place) in invalid_files() {
            let Err(error) = Config::from_text(&text) else {
                panic!("{name}: accepted\n{text}");
            };
            assert_eq!(error.place(), place, "{name}: `{error}`\n{text}");
            assert!(
                !schema_accepts(&text),
                "{name}: the schema accepts it\n{text}"
            );
        }
    }

    #[test]
    fn refuses_a_pattern_that_does_not_compile() {
        let text = with_rule("when: { any-matches: \"(unclosed\" }\nanswer: { text: a }");
        let error = refusal(&text);
        assert_eq!(
            error.place(),
            "models[\"mock/m\"].rules[0].when.any-matches"
        );
        assert!(error.message().starts_with("not a regular expression"));
        // Whether a pattern compiles is the server's check, not the schema's.
        assert!(schema_accepts(&text));
    }

    #[test]
    fn refuses_look_around_which_the_pattern_syntax_does_not_have() {
        let text = with_rule("when: { user-matches: \"a(?=b)\" }\nanswer: { text: a }");
        assert_eq!(
            refusal(&text).place(),
            "models[\"mock/m\"].rules[0].when.user-matches"
        );
    }

    #[test]
    fn refuses_text_that_is_not_yaml() {
        let error = refusal("format: [unclosed");
        assert_eq!(error.place(), "");
        assert!(error.message().starts_with("not valid YAML"));
    }

    #[test]
    fn refuses_a_file_that_is_not_a_mapping() {
        assert_eq!(refusal("- a\n- b").place(), "");
    }

    #[test]
    fn refuses_a_json_answer_json_cannot_hold() {
        for json in ["{ 1: a }", ".nan", "!custom a"] {
            let error = refusal(&with_rule(&format!("answer: {{ json: {json} }}")));
            assert!(
                error
                    .place()
                    .starts_with("models[\"mock/m\"].rules[0].answer.json"),
                "{json}: `{error}`"
            );
        }
    }

    #[test]
    fn says_where_a_fault_is_and_what_it_is() {
        let error = refusal(&with_fault("{ calls: [1], status: 200 }"));
        assert_eq!(
            error.to_string(),
            "models[\"mock/m\"].faults[0].status: must be an integer from 400 to 599"
        );
    }

    #[test]
    fn reports_a_file_that_cannot_be_read() {
        let error = Config::from_path("no/such/file.yaml").expect_err("no such file");
        assert!(error.message().starts_with("cannot read no/such/file.yaml"));
    }

    #[test]
    fn defaults_the_seed_to_zero() {
        let config = Config::from_text(&with_rule("answer: { text: a }")).unwrap();
        assert_eq!(config.seed, 0);
    }

    #[test]
    fn reads_a_rule_with_no_condition_as_one_that_always_holds() {
        let config = Config::from_text(&with_rule("answer: { text: a }")).unwrap();
        let condition = &config.models["mock/m"].rules[0].when;
        assert!(condition.system_matches.is_none());
        assert!(condition.user_matches.is_none());
        assert!(condition.any_matches.is_none());
        assert!(condition.temperature.is_none());
    }

    #[test]
    fn reads_a_json_answer_as_the_json_value_it_states() {
        let config = Config::from_text(&with_rule(
            "answer: { json: { verdict: pass, n: [1, -2, 0.5] } }",
        ))
        .unwrap();
        let Answers::One(answer) = &config.models["mock/m"].rules[0].answers else {
            panic!("one answer was declared");
        };
        assert_eq!(
            answer.content,
            Content::Json(serde_json::json!({ "verdict": "pass", "n": [1, -2, 0.5] }))
        );
    }

    #[test]
    fn reads_a_status_fault_with_its_header_and_message() {
        let config = Config::from_text(&with_fault(
            "{ calls: [1, 3], status: 429, retry-after: 2, message: slow down }",
        ))
        .unwrap();
        assert_eq!(
            config.models["mock/m"].faults,
            vec![Fault {
                selector: Selector::Calls(vec![1, 3]),
                action: Action::Status {
                    code: 429,
                    retry_after: Some(2),
                    message: Some("slow down".to_owned()),
                },
            }]
        );
    }

    #[test]
    fn loads_the_conformance_cases_configuration() {
        let config = Config::from_text(JUDGED).unwrap();
        assert_eq!(config.seed, 20_261_202);
        assert_eq!(config.models.len(), 20);
        assert!(schema_accepts(JUDGED));
    }
}
