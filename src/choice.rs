//! Seeded choices: the content key, the draw and the weighted choice.
//!
//! Every random choice the server makes is one number `u` in [0, 1),
//! computed from the seed, the model name, what the choice is for, the
//! request's content key and the occurrence at its temperature. The
//! same occurrence at another temperature has the same draw.
//!
//! This computation is part of the format `mavai-mock-lm/1`. Changing it
//! changes every seeded result, so it changes only with a new format
//! identifier.

use std::cmp::Ordering;
use std::fmt::Write as _;

use serde_json::Value;
use sha2::{Digest, Sha256};

/// What a draw decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Purpose {
    /// The choice among a rule's weighted answers.
    Answer,
    /// Whether the fault at this zero-based index applies.
    Fault(usize),
}

/// The number `u`, held exactly as the integer `n` with `u = n / 2^64`.
///
/// `u` is never converted to a double: the largest values of `n` would
/// round to 1, outside [0, 1). Comparisons are made on `n` instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Draw(u64);

/// 2^64 as a double, which holds it exactly.
const TWO_POW_64: f64 = 18_446_744_073_709_551_616.0;

impl Draw {
    /// Whether `u < threshold`, for a threshold of 0 or more.
    ///
    /// Exact: `u < t` if and only if `n < t * 2^64`, the product is exact
    /// in a double (a change of exponent), and an integer is below a real
    /// number exactly when it is below that number rounded up.
    pub(crate) fn is_below(self, threshold: f64) -> bool {
        if threshold >= 1.0 {
            return true;
        }
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "the threshold is in [0, 1), so the product is in [0, 2^64)"
        )]
        let bound = (threshold * TWO_POW_64).ceil() as u128;
        u128::from(self.0) < bound
    }
}

/// The request's content key: the SHA-256 digest, in lower-case
/// hexadecimal, of the `messages` value in the canonical form of RFC 8785.
pub(crate) fn content_key(messages: &Value) -> String {
    hex(&Sha256::digest(canonical_json(messages).as_bytes()))
}

/// The draw for one choice: the first eight bytes of the SHA-256 digest of
/// `<seed>\n<model>\n<purpose>\n<occurrence>\n<content key>`, read as an
/// unsigned big-endian integer.
pub(crate) fn draw(
    seed: u64,
    model: &str,
    purpose: Purpose,
    occurrence: u64,
    content_key: &str,
) -> Draw {
    let purpose = match purpose {
        Purpose::Answer => "answer".to_owned(),
        Purpose::Fault(index) => format!("fault:{index}"),
    };
    let text = format!("{seed}\n{model}\n{purpose}\n{occurrence}\n{content_key}");
    let digest = Sha256::digest(text.as_bytes());
    let mut first = [0_u8; 8];
    first.copy_from_slice(&digest[..8]);
    Draw(u64::from_be_bytes(first))
}

/// The index of the answer a draw chooses among `weights`: the weights are
/// summed in declared order, and the answer chosen is the first whose
/// running sum, divided by the total, exceeds `u`.
///
/// # Panics
///
/// Panics if `weights` is empty; a rule's `answers:` has at least two.
pub(crate) fn choose(weights: &[f64], draw: Draw) -> usize {
    assert!(!weights.is_empty(), "a weighted choice needs weights");
    // All weights are positive. The first share can round to zero when
    // weights differ greatly, but a zero draw always selects it.
    if draw.0 == 0 {
        return 0;
    }
    let mut total: f64 = weights.iter().sum();
    // Keep the original arithmetic whenever the sum fits. Otherwise each
    // rescaled weight is at most one and at least one is exactly one.
    let scaled;
    let weights = if total.is_infinite() {
        let largest = weights.iter().copied().fold(0.0, f64::max);
        scaled = weights
            .iter()
            .map(|weight| weight / largest)
            .collect::<Vec<_>>();
        total = scaled.iter().sum();
        scaled.as_slice()
    } else {
        weights
    };
    let mut running = 0.0;
    for (index, weight) in weights.iter().enumerate() {
        running += weight;
        if draw.is_below(running / total) {
            return index;
        }
    }
    unreachable!("the final running sum equals the positive finite total")
}

fn hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(text, "{byte:02x}").expect("writing to a string cannot fail");
    }
    text
}

/// The canonical JSON text of a value (RFC 8785): no whitespace, object
/// members sorted by their names as UTF-16 code units, numbers as
/// ECMAScript writes them, strings with the shortest escapes.
pub(crate) fn canonical_json(value: &Value) -> String {
    let mut text = String::new();
    write_canonical(value, &mut text);
    text
}

fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(number) => write_number(number, out),
        Value::String(text) => write_string(text, out),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        Value::Object(members) => {
            let mut sorted: Vec<(&String, &Value)> = members.iter().collect();
            sorted.sort_by(|left, right| by_utf16(left.0, right.0));
            out.push('{');
            for (index, (name, member)) in sorted.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_string(name, out);
                out.push(':');
                write_canonical(member, out);
            }
            out.push('}');
        }
    }
}

fn by_utf16(left: &str, right: &str) -> Ordering {
    left.encode_utf16().cmp(right.encode_utf16())
}

/// A number as ECMAScript's `Number::toString` writes the double nearest
/// to it. RFC 8785 treats every JSON number as a double.
fn write_number(number: &serde_json::Number, out: &mut String) {
    let double = number
        .as_f64()
        .expect("a JSON number read without arbitrary precision is a double");
    out.push_str(ryu_js::Buffer::new().format_finite(double));
}

fn write_string(text: &str, out: &mut String) {
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{09}' => out.push_str("\\t"),
            '\u{0a}' => out.push_str("\\n"),
            '\u{0c}' => out.push_str("\\f"),
            '\u{0d}' => out.push_str("\\r"),
            control if control < '\u{20}' => {
                write!(out, "\\u{:04x}", u32::from(control))
                    .expect("writing to a string cannot fail");
            }
            other => out.push(other),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Values computed outside this crate by `tests/data/choice_vectors.py`.
    const VECTORS: &str = include_str!("../tests/data/choice_vectors.json");

    fn vectors() -> Value {
        serde_json::from_str(VECTORS).unwrap()
    }

    fn purpose(text: &str) -> Purpose {
        text.strip_prefix("fault:")
            .map_or(Purpose::Answer, |index| {
                Purpose::Fault(index.parse().unwrap())
            })
    }

    #[test]
    fn content_keys_match_the_independent_computation() {
        let vectors = vectors();
        let cases = vectors["content_keys"].as_array().unwrap();
        assert!(cases.len() >= 5);
        for case in cases {
            assert_eq!(
                content_key(&case["messages"]),
                case["key"].as_str().unwrap(),
                "{}",
                case["messages"]
            );
        }
    }

    #[test]
    fn draws_match_the_independent_computation() {
        let vectors = vectors();
        let cases = vectors["draws"].as_array().unwrap();
        assert!(cases.len() >= 20);
        for case in cases {
            let drawn = draw(
                case["seed"].as_u64().unwrap(),
                case["model"].as_str().unwrap(),
                purpose(case["purpose"].as_str().unwrap()),
                case["occurrence"].as_u64().unwrap(),
                case["key"].as_str().unwrap(),
            );
            // The integer is written as text: it does not fit a double.
            assert_eq!(drawn.0.to_string(), case["n"].as_str().unwrap(), "{case}");
        }
    }

    #[test]
    fn weighted_choices_match_the_independent_computation() {
        let vectors = vectors();
        let cases = vectors["choices"].as_array().unwrap();
        assert!(cases.len() >= 20);
        let mut chosen = std::collections::BTreeSet::new();
        for case in cases {
            let weights: Vec<f64> = case["weights"]
                .as_array()
                .unwrap()
                .iter()
                .map(|weight| weight.as_f64().unwrap())
                .collect();
            let drawn = Draw(case["n"].as_str().unwrap().parse().unwrap());
            let index = choose(&weights, drawn);
            assert_eq!(index as u64, case["index"].as_u64().unwrap(), "{case}");
            chosen.insert(index);
        }
        assert!(
            chosen.len() > 1,
            "the vectors should reach more than one answer"
        );
    }

    #[test]
    fn fault_probabilities_match_the_independent_computation() {
        let vectors = vectors();
        let cases = vectors["probabilities"].as_array().unwrap();
        assert!(cases.len() >= 20);
        let mut outcomes = std::collections::BTreeSet::new();
        for case in cases {
            let drawn = Draw(case["n"].as_str().unwrap().parse().unwrap());
            let applies = drawn.is_below(case["p"].as_f64().unwrap());
            assert_eq!(applies, case["applies"].as_bool().unwrap(), "{case}");
            outcomes.insert(applies);
        }
        assert_eq!(outcomes.len(), 2, "the vectors should reach both outcomes");
    }

    #[test]
    fn a_draw_is_always_below_one_and_never_below_zero() {
        for n in [0, 1, u64::MAX / 2, u64::MAX - 1, u64::MAX] {
            assert!(Draw(n).is_below(1.0));
            assert!(!Draw(n).is_below(0.0));
        }
    }

    #[test]
    fn a_draw_is_compared_exactly_at_the_boundary() {
        // u = 1/2 exactly: not below 0.5, below anything greater.
        let half = Draw(1 << 63);
        assert!(!half.is_below(0.5));
        assert!(half.is_below(0.500_000_000_000_000_1));
        assert!(Draw((1 << 63) - 1).is_below(0.5));
        // The largest draw is below every threshold short of none.
        assert!(!Draw(u64::MAX).is_below(0.999_999_999_999_999_9));
    }

    #[test]
    fn proportional_weights_agree_even_when_the_total_overflows() {
        for n in [0, 1, 1 << 62, (1 << 63) - 1, 1 << 63, 3 << 62, u64::MAX] {
            let draw = Draw(n);
            let equal = choose(&[1.0, 1.0], draw);
            assert_eq!(choose(&[1e308, 1e308], draw), equal);
            assert_eq!(choose(&[f64::from_bits(1); 2], draw), equal);
            assert_eq!(
                choose(&[f64::MAX / 2.0, f64::MAX, f64::MAX / 2.0], draw),
                choose(&[1.0, 2.0, 1.0], draw)
            );
        }
        // A zero draw still chooses the first positive weight even when
        // the ratio of the smallest to the largest rounds to zero.
        assert_eq!(choose(&[f64::from_bits(1), f64::MAX, f64::MAX], Draw(0)), 0);
    }

    #[test]
    fn the_largest_draw_chooses_the_last_answer() {
        assert_eq!(choose(&[99.0, 1.0], Draw(u64::MAX)), 1);
        assert_eq!(choose(&[1.0, 1.0, 1.0], Draw(u64::MAX)), 2);
    }

    #[test]
    fn the_smallest_draw_chooses_the_first_answer() {
        assert_eq!(choose(&[0.001, 1000.0], Draw(0)), 0);
    }

    #[test]
    fn a_draw_depends_on_each_of_its_five_inputs() {
        let base = draw(1, "mock/a", Purpose::Answer, 0, "k");
        assert_ne!(base, draw(2, "mock/a", Purpose::Answer, 0, "k"));
        assert_ne!(base, draw(1, "mock/b", Purpose::Answer, 0, "k"));
        assert_ne!(base, draw(1, "mock/a", Purpose::Fault(0), 0, "k"));
        assert_ne!(base, draw(1, "mock/a", Purpose::Answer, 1, "k"));
        assert_ne!(base, draw(1, "mock/a", Purpose::Answer, 0, "l"));
        assert_eq!(base, draw(1, "mock/a", Purpose::Answer, 0, "k"));
    }

    #[test]
    fn the_content_key_ignores_member_order_and_whitespace() {
        let left: Value = serde_json::from_str(r#"[{"role":"user","content":"hi"}]"#).unwrap();
        let right: Value =
            serde_json::from_str("[ { \"content\" : \"hi\",\n \"role\" : \"user\" } ]").unwrap();
        assert_eq!(content_key(&left), content_key(&right));
    }

    /// RFC 8785, section 3.2.3: members are sorted by UTF-16 code units,
    /// which puts U+1F600 (a surrogate pair) before U+FB33.
    #[test]
    fn sorts_members_as_rfc_8785_section_3_2_3_does() {
        let value: Value = serde_json::from_str(
            r#"{
                "\u20ac": "Euro Sign",
                "\r": "Carriage Return",
                "\ufb33": "Hebrew Letter Dalet With Dagesh",
                "1": "One",
                "\ud83d\ude00": "Emoji: Grinning Face",
                "\u0080": "Control",
                "\u00f6": "Latin Small Letter O With Diaeresis"
            }"#,
        )
        .unwrap();
        let canonical = canonical_json(&value);
        let order: Vec<usize> = [
            "Carriage Return",
            "One",
            "Control",
            "Latin Small Letter O With Diaeresis",
            "Euro Sign",
            "Emoji: Grinning Face",
            "Hebrew Letter Dalet With Dagesh",
        ]
        .iter()
        .map(|name| canonical.find(name).unwrap())
        .collect();
        assert!(
            order.windows(2).all(|pair| pair[0] < pair[1]),
            "{canonical}"
        );
    }

    /// RFC 8785, section 3.2.2: the example's serialisation.
    #[test]
    fn serialises_the_example_of_rfc_8785_section_3_2_2() {
        let value: Value = serde_json::from_str(
            r#"{
                "numbers": [333333333.33333329, 1E30, 4.50, 2e-3, 0.000000000000000000000000001],
                "string": "\u20ac$\u000F\u000aA'\u0042\u0022\u005c\\\"\/",
                "literals": [null, true, false]
            }"#,
        )
        .unwrap();
        assert_eq!(
            canonical_json(&value),
            "{\"literals\":[null,true,false],\"numbers\":[333333333.3333333,1e+30,4.5,0.002,1e-27],\"string\":\"€$\\u000f\\nA'B\\\"\\\\\\\\\\\"/\"}"
        );
    }

    /// RFC 8785, appendix B: doubles by their IEEE 754 bits and the text
    /// ECMAScript writes for them.
    #[test]
    fn serialises_the_numbers_of_rfc_8785_appendix_b() {
        let vectors = vectors();
        let cases = vectors["numbers"].as_array().unwrap();
        assert!(cases.len() >= 20);
        for case in cases {
            let bits = u64::from_str_radix(case["bits"].as_str().unwrap(), 16).unwrap();
            let number = serde_json::Number::from_f64(f64::from_bits(bits)).unwrap();
            let mut text = String::new();
            write_number(&number, &mut text);
            assert_eq!(text, case["text"].as_str().unwrap(), "{case}");
        }
    }

    #[test]
    fn writes_integers_without_a_fraction() {
        assert_eq!(
            canonical_json(&json!([0, 1, -1, 20, 1.0, 1e3])),
            "[0,1,-1,20,1,1000]"
        );
    }

    #[test]
    fn escapes_control_characters_and_nothing_else() {
        assert_eq!(
            canonical_json(&json!("a\u{1}\u{1f}\u{7f}é\u{2028}")),
            "\"a\\u0001\\u001f\u{7f}é\u{2028}\""
        );
    }
}
