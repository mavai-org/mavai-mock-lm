//! Criterion 2. An invalid file, under each refusal the format document
//! names, stops the server with a non-zero status and a message naming
//! the place; `--check` reports the same without opening a port.

mod common;

use common::{ConfigFile, file_with_model, run, text};

const HEAD: &str = "format: mavai-mock-lm/1\n";
const RULES: &str = "rules:\n  - answer: { text: a }";

/// One refusal: a name for the failure message, the file, the place the
/// message must name, and a word of the reason.
struct Refusal {
    name: &'static str,
    file: String,
    place: &'static str,
    reason: &'static str,
}

const fn refusal(
    name: &'static str,
    file: String,
    place: &'static str,
    reason: &'static str,
) -> Refusal {
    Refusal {
        name,
        file,
        place,
        reason,
    }
}

fn in_model(model: &str) -> String {
    file_with_model(0, model)
}

/// A file for each refusal the format document names, in its order.
#[allow(
    clippy::too_many_lines,
    reason = "one entry for each refusal, kept together as the list they are"
)]
fn refusals() -> Vec<Refusal> {
    vec![
        // An unknown key at any level.
        refusal(
            "an unknown key at the top",
            format!(
                "{HEAD}colour: red\nmodels:\n  mock/m:\n    rules:\n      - answer: {{ text: a }}\n"
            ),
            "at the top of the file",
            "unknown key `colour`",
        ),
        refusal(
            "an unknown key in a model",
            in_model(&format!("{RULES}\nextra: 1")),
            r#"models["mock/m"]"#,
            "unknown key `extra`",
        ),
        refusal(
            "an unknown key in a rule",
            in_model("rules:\n  - answer: { text: a }\n    then: 1"),
            r#"models["mock/m"].rules[0]"#,
            "unknown key `then`",
        ),
        refusal(
            "an unknown condition",
            in_model("rules:\n  - when: { assistant-matches: a }\n    answer: { text: a }"),
            r#"models["mock/m"].rules[0].when"#,
            "unknown key `assistant-matches`",
        ),
        refusal(
            "an unknown temperature bound",
            in_model("rules:\n  - when: { temperature: { below: 1 } }\n    answer: { text: a }"),
            r#"models["mock/m"].rules[0].when.temperature"#,
            "unknown key `below`",
        ),
        refusal(
            "an unknown key in an answer",
            in_model("rules:\n  - answer: { text: a, tone: kind }"),
            r#"models["mock/m"].rules[0].answer"#,
            "unknown key `tone`",
        ),
        refusal(
            "an unknown key in a weighted answer",
            in_model(
                "rules:\n  - answers:\n      - { weight: 1, text: a }\n      - { weight: 1, text: b, tone: kind }",
            ),
            r#"models["mock/m"].rules[0].answers[1]"#,
            "unknown key `tone`",
        ),
        refusal(
            "an unknown key in a usage",
            in_model(
                "rules:\n  - answer: { text: a, usage: { prompt: 1, completion: 1, total: 2 } }",
            ),
            r#"models["mock/m"].rules[0].answer.usage"#,
            "unknown key `total`",
        ),
        refusal(
            "an unknown key in a fault",
            in_model(&format!(
                "faults:\n  - {{ calls: [1], status: 500, often: true }}\n{RULES}"
            )),
            r#"models["mock/m"].faults[0]"#,
            "unknown key `often`",
        ),
        // A missing required key.
        refusal(
            "no format",
            "models:\n  mock/m:\n    rules:\n      - answer: { text: a }\n".to_owned(),
            "at the top of the file",
            "missing required key `format`",
        ),
        refusal(
            "no models",
            HEAD.to_owned(),
            "at the top of the file",
            "missing required key `models`",
        ),
        refusal(
            "a model with no rules",
            in_model("faults:\n  - { calls: [1], status: 500 }"),
            r#"models["mock/m"]"#,
            "missing required key `rules`",
        ),
        refusal(
            "a weighted answer with no weight",
            in_model("rules:\n  - answers:\n      - { text: a }\n      - { weight: 1, text: b }"),
            r#"models["mock/m"].rules[0].answers[0]"#,
            "missing required key `weight`",
        ),
        refusal(
            "a token total one above the maximum",
            in_model(
                "rules:\n  - answer: { text: a, usage: { prompt: 18446744073709551615, completion: 1 } }",
            ),
            r#"models["mock/m"].rules[0].answer.usage"#,
            "total",
        ),
        refusal(
            "an overflowing total in a weighted answer",
            in_model(
                "rules:\n  - answers:\n      - { weight: 1, text: a }\n      - { weight: 1, text: b, usage: { prompt: 1, completion: 18446744073709551615 } }",
            ),
            r#"models["mock/m"].rules[0].answers[1].usage"#,
            "total",
        ),
        refusal(
            "a usage with one count",
            in_model("rules:\n  - answer: { text: a, usage: { prompt: 1 } }"),
            r#"models["mock/m"].rules[0].answer.usage"#,
            "missing required key `completion`",
        ),
        // A model name that does not begin `mock/`.
        refusal(
            "a model name outside mock/",
            format!("{HEAD}models:\n  gpt-4o:\n    rules:\n      - answer: {{ text: a }}\n"),
            r#"models["gpt-4o"]"#,
            "must begin `mock/`",
        ),
        // A rule with neither or both of `answer:` and `answers:`.
        refusal(
            "a rule with neither answer nor answers",
            in_model("rules:\n  - when: { user-matches: a }"),
            r#"models["mock/m"].rules[0]"#,
            "needs one of `answer` and `answers`",
        ),
        refusal(
            "a rule with both answer and answers",
            in_model(
                "rules:\n  - answer: { text: a }\n    answers:\n      - { weight: 1, text: a }\n      - { weight: 1, text: b }",
            ),
            r#"models["mock/m"].rules[0]"#,
            "both `answer` and `answers`",
        ),
        // An answer with neither or both of `text` and `json`.
        refusal(
            "an answer with neither text nor json",
            in_model("rules:\n  - answer: { usage: { prompt: 1, completion: 1 } }"),
            r#"models["mock/m"].rules[0].answer"#,
            "needs one of `text` and `json`",
        ),
        refusal(
            "an answer with both text and json",
            in_model("rules:\n  - answer: { text: a, json: {} }"),
            r#"models["mock/m"].rules[0].answer"#,
            "both `text` and `json`",
        ),
        refusal(
            "a weighted answer with both text and json",
            in_model(
                "rules:\n  - answers:\n      - { weight: 1, text: a }\n      - { weight: 1, text: b, json: {} }",
            ),
            r#"models["mock/m"].rules[0].answers[1]"#,
            "both `text` and `json`",
        ),
        // A fault with no selector, two selectors, no action or two actions.
        refusal(
            "a fault with no selector",
            in_model(&format!("faults:\n  - {{ status: 500 }}\n{RULES}")),
            r#"models["mock/m"].faults[0]"#,
            "needs one selector",
        ),
        refusal(
            "a fault with two selectors",
            in_model(&format!(
                "faults:\n  - {{ calls: [1], probability: 0.5, status: 500 }}\n{RULES}"
            )),
            r#"models["mock/m"].faults[0]"#,
            "both `calls` and `probability`",
        ),
        refusal(
            "a fault with no action",
            in_model(&format!("faults:\n  - {{ calls: [1] }}\n{RULES}")),
            r#"models["mock/m"].faults[0]"#,
            "needs one action",
        ),
        refusal(
            "a fault with two actions",
            in_model(&format!(
                "faults:\n  - {{ calls: [1], status: 500 }}\n  - {{ calls: [2], status: 500, hang: true }}\n{RULES}"
            )),
            r#"models["mock/m"].faults[1]"#,
            "more than one action",
        ),
        // A regular expression that does not compile.
        refusal(
            "a regular expression that does not compile",
            in_model("rules:\n  - when: { user-matches: \"(unclosed\" }\n    answer: { text: a }"),
            r#"models["mock/m"].rules[0].when.user-matches"#,
            "not a regular expression",
        ),
        refusal(
            "a regular expression with look-around",
            in_model(
                "rules:\n  - answer: { text: a }\n  - when: { system-matches: \"(?=x)\" }\n    answer: { text: a }",
            ),
            r#"models["mock/m"].rules[1].when.system-matches"#,
            "not a regular expression",
        ),
    ]
}

#[test]
fn each_refusal_stops_the_server_with_a_non_zero_status_and_a_message_naming_the_place() {
    for refusal in refusals() {
        let name = refusal.name;
        let file = ConfigFile::holding(&refusal.file);
        // `--ignore-stdin`, so that only the file can be what stops it.
        let output = run(&["--config", file.path(), "--ignore-stdin"]);
        assert_eq!(output.status.code(), Some(1), "{name}");
        assert_eq!(text(&output.stdout), "", "{name}: no address is printed");
        let said = text(&output.stderr);
        let expected = format!("mavai-mock-lm: {}: {}: ", file.path(), refusal.place);
        assert!(said.starts_with(&expected), "{name}: {said}");
        assert!(said.contains(refusal.reason), "{name}: {said}");
    }
}

#[test]
fn check_reports_the_same_and_opens_no_port() {
    for refusal in refusals() {
        let name = refusal.name;
        let file = ConfigFile::holding(&refusal.file);
        let started = run(&["--config", file.path(), "--ignore-stdin"]);
        let checked = run(&["--check", file.path()]);
        assert_eq!(checked.status.code(), Some(1), "{name}");
        assert_eq!(
            text(&checked.stderr),
            text(&started.stderr),
            "{name}: the same message"
        );
        // An address is printed whenever a port is bound; none is.
        assert_eq!(text(&checked.stdout), "", "{name}");
    }
}

#[test]
fn check_of_a_valid_file_says_nothing_exits_zero_and_opens_no_port() {
    let file = ConfigFile::holding(&in_model(
        "faults:\n  - { probability: 0.5, delay-ms: 10 }\nrules:\n  - when: { user-matches: \"a|b\", temperature: { le: 1 } }\n    answers:\n      - { weight: 2, text: a }\n      - { weight: 1, json: { b: 1 } }\n  - answer: { text: c, usage: { prompt: 1, completion: 1 } }",
    ));
    let checked = run(&["--check", file.path()]);
    assert!(checked.status.success());
    assert_eq!(text(&checked.stdout), "");
    assert_eq!(text(&checked.stderr), "");
}

#[test]
fn a_file_that_is_not_yaml_or_cannot_be_read_is_refused_the_same_way() {
    let unreadable = ConfigFile::holding("");
    let absent = format!("{}.absent", unreadable.path());
    let not_yaml = ConfigFile::holding("format: [unclosed\n");
    let cases = [
        (absent.as_str(), "cannot read"),
        (not_yaml.path(), "not valid YAML"),
    ];
    for (path, reason) in cases {
        let started = run(&["--config", path, "--ignore-stdin"]);
        let checked = run(&["--check", path]);
        for output in [&started, &checked] {
            assert_eq!(output.status.code(), Some(1), "{reason}");
            assert_eq!(text(&output.stdout), "", "{reason}");
            let said = text(&output.stderr);
            assert!(said.contains(reason), "{said}");
            assert!(said.contains(path), "{said}");
        }
        assert_eq!(text(&started.stderr), text(&checked.stderr));
    }
}
