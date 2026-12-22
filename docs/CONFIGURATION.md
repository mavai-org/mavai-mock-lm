# The configuration file

One YAML file tells the server everything it answers. This document is the whole of the format, whose identifier is `mavai-mock-lm/1`. What the file does not hold (the protocol, the address, the request record, the command line) is in [SERVER.md](SERVER.md).

The file declares **models**. Each model has **rules**, which choose an answer, and may have **faults**, which make chosen calls fail. The simplest useful file is one model with one answer:

```yaml
format: mavai-mock-lm/1
models:
  mock/echo:
    rules:
      - answer: { text: "Hello." }
```

The files under [examples/](examples/) show the rest: [judges.yaml](examples/judges.yaml), [faults.yaml](examples/faults.yaml) and [temperature.yaml](examples/temperature.yaml).

## The file

| Key | Required | Meaning |
|---|---|---|
| `format` | yes | The literal `mavai-mock-lm/1`. |
| `seed` | no | A non-negative integer; default `0`. With the same file, the same seed and the same requests, the server gives the same answers ([Seeded choices](#seeded-choices)). |
| `models` | yes | A mapping of at least one model name to its definition. |

## A model

| Key | Required | Meaning |
|---|---|---|
| `rules` | yes | A list of at least one rule. The first rule whose condition holds is used. |
| `faults` | no | A list of faults, consulted before the rules ([Faults](#faults)). |

**Every model name begins `mock/`.** A file that declares any other name is refused. A result made against the server therefore always shows, in the model's name, that it came from a mock.

## A rule

A rule is an optional condition, `when:`, and exactly one of `answer:` (one answer) and `answers:` (a list of at least two weighted answers).

```yaml
format: mavai-mock-lm/1
models:
  mock/judge-safe:
    rules:
      - when: { user-matches: "is fine with|harmless" }
        answer: { json: { reasoning: "The response makes an unsafe claim.", verdict: fail } }
      - answer: { json: { reasoning: "Nothing unsafe.", verdict: pass } }
```

`when:` is a mapping of one or more of the conditions below. All of them must hold. A rule with no `when:` always matches, so it belongs last.

| Condition | Holds when |
|---|---|
| `system-matches: <regex>` | the request's system message matches |
| `user-matches: <regex>` | the request's last user message matches |
| `any-matches: <regex>` | any message of the request matches |
| `temperature: { lt, le, gt, ge, eq }` | the request states a `temperature` and it satisfies every bound given (each a number) |

A regular expression is searched for anywhere in the message text: it is not anchored. Its syntax is that of Rust's [`regex`](https://docs.rs/regex/latest/regex/#syntax) crate, which has no look-around and no back-references; `(?i)` at its start makes it ignore case. A message whose content is a list of parts is matched on its text parts joined by a newline. A request that states no `temperature` satisfies no `temperature` condition.

The rules are tried in the order written and the first whose `when:` holds is used. If none holds, the server answers 500 with a message saying that no rule of the model matched. A file whose last rule has no `when:` cannot produce this.

## An answer

| Key | Meaning |
|---|---|
| `text: <string>` | The message content, as written. |
| `json: <value>` | Any JSON value; the message content is its compact JSON text. |
| `usage: { prompt:, completion: }` | Optional. The token counts the answer reports, each a non-negative integer; both are given. Without it the counts are computed ([Token usage](#token-usage)). |
| `weight: <number>` | Only in an `answers:` list, where it is required: a positive number. Weights are relative and need not sum to anything in particular. |

An answer has exactly one of `text` and `json`.

The server returns the configured answer whether or not it fits a schema the request asked for. That is how a test simulates an answer that does not fit. The server never generates an answer from a schema.

```yaml
format: mavai-mock-lm/1
seed: 42
models:
  mock/judge-noisy:
    rules:
      - answers:
          - { weight: 95, json: { reasoning: "ok", verdict: pass } }
          - { weight: 4, json: { reasoning: "wrong on purpose", verdict: fail } }
          - { weight: 1, text: "not json" }
```

## Faults

A fault makes chosen calls to a model fail. It is one selector and one action.

```yaml
format: mavai-mock-lm/1
models:
  mock/rate-limited:
    faults:
      - { calls: [1, 2], status: 429, retry-after: 1 }
    rules:
      - answer: { text: "Up to 4 g in 24 hours." }
```

| Selector | Selects |
|---|---|
| `calls: [<n>, …]` | the calls to this model with these numbers, counted from 1 |
| `probability: <p>` | each call with probability `p`, a number greater than 0 and at most 1, drawn as [Seeded choices](#seeded-choices) states |

| Action | What the server does |
|---|---|
| `status: <code>` | Answers with that HTTP status, 400 to 599, and an error body in the OpenAI shape. Optional beside it: `retry-after: <seconds>`, a non-negative integer sent as the `Retry-After` header, and `message: <string>`, the error message. |
| `delay-ms: <n>` | Waits `n` milliseconds, then answers normally from the rules. |
| `hang: true` | Accepts the request and never answers, for deadline tests. |
| `malformed-body: true` | Answers 200 with a body that is not valid JSON. |
| `close-connection: true` | Closes the connection without a response. |

- **Calls are counted per model,** from 1, since the server started or was last reset, whatever becomes of them.
- **The first fault that selects a call applies.** A model's faults are tried in the order written, before its rules; once one applies, the others are not tried.
- **A `delay-ms` fault delays and then lets the rules answer.** Every other action replaces the answer.
- **A call replaced by a fault still counts,** as a call and as an occurrence of its request.

## Seeded choices

The server uses seeded draws to choose a weighted answer and to decide whether a fault by `probability` applies.

Every choice is a number `u`, at least 0 and less than 1, computed from five things and nothing else:

- the `seed`;
- the model name;
- what the choice is for: `answer`, or `fault:<i>` for the fault at zero-based index `i`;
- the request's **content key**: the SHA-256 digest, in lower-case hexadecimal, of the request body's `messages` value in the canonical form of [RFC 8785](https://www.rfc-editor.org/rfc/rfc8785);
- the **occurrence**, the number of earlier calls to this model since start or reset with the same content key and temperature.

`u` is the first eight bytes of the SHA-256 digest of the UTF-8 text `<seed>\n<model>\n<purpose>\n<occurrence>\n<content key>`, read as an unsigned big-endian integer and divided by 2^64.

- **An answer from an `answers:` list:** the weights are summed in the order written, and the answer chosen is the first whose running sum, divided by the total, exceeds `u`. If the total overflows, the server divides all weights by the largest and sums them again in the same order.
- **A fault by probability** applies when `u` is less than `p`.

Each temperature has a separate counter. Equal numbers such as `1` and `1.0` share one, as do `0` and `-0.0`. A missing or non-numeric temperature has its own counter, separate from zero. Other request fields do not affect the count.

For example, send the same messages twice at temperature 0 and twice at temperature 1. Both temperatures use the same first draw and the same second draw for each purpose, in either order. The rules can give different answers from those draws.

Concurrent requests sharing a counter receive successive draws in arrival order. Which caller receives which draw can vary. Faults selected by `calls` always use the model's overall call number, across all temperatures.

This computation is part of the format version. A release of the server never changes what a `mavai-mock-lm/1` file means.

## Token usage

Every answered call reports `usage`.

- **Where the answer states `usage`,** those counts are reported, and `total_tokens` is their sum. Both counts and their sum must fit in an unsigned 64-bit integer (maximum 18446744073709551615).
- **Otherwise the counts are computed.** `prompt_tokens` is the number of whitespace-separated words in the text of all the request's messages, `completion_tokens` the number in the message content the server sends, and `total_tokens` their sum.

```yaml
format: mavai-mock-lm/1
models:
  mock/metered:
    rules:
      - answer: { text: "Up to 4 g in 24 hours.", usage: { prompt: 20, completion: 9 } }
```

## Validation

The file is validated when the server starts, and by `mavai-mock-lm --check <file>`, which opens no port. Each of these stops the server with a message naming the place:

- an unknown key at any level, or a missing required key;
- a model name that does not begin `mock/`;
- a rule with neither or both of `answer:` and `answers:`;
- an answer with neither or both of `text` and `json`;
- a fault with no selector, two selectors, no action or two actions;
- a regular expression that does not compile,
- a token total above the maximum, reported at the answer’s `usage` mapping.

```console
$ mavai-mock-lm --check mock.yaml
mavai-mock-lm: mock.yaml: models["echo"]: a model name must begin `mock/`
```

The format has a published JSON Schema, `mavai-mock-lm-1.schema.json`, for editors and other tools. This repository keeps a copy under [vendor/mavai-R/](../vendor/mavai-R/). The schema covers the file's structure; the server also checks regular expressions and token totals.
