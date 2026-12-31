# The server

This document states everything the configuration file does not hold: the protocol, the errors, the request record and the control calls, the command line, the library, and the releases. What the server answers is the file's business, in [CONFIGURATION.md](CONFIGURATION.md).

## Protocol

The server speaks one protocol: OpenAI-compatible chat completions, without streaming.

### The request

`POST /v1/chat/completions`, with a JSON body that has at least `model` (a string) and `messages` (a non-empty list).

- **Read by the server:** `model`, `messages`, `temperature` (for a rule's `temperature` condition) and `stream`.
- **Every other body field is kept in the request record and otherwise ignored**, `response_format` among them. The server returns the configured answer whether or not it fits a schema the request asked for, and never generates an answer from a schema.
- **No credential is needed.** An `Authorization` header is accepted and ignored.

### The answer

Status 200 and a body in the chat-completion shape:

```json
{
  "id": "mock",
  "object": "chat.completion",
  "created": 0,
  "model": "mock/echo",
  "choices": [
    {
      "index": 0,
      "message": { "role": "assistant", "content": "Hello." },
      "finish_reason": "stop"
    }
  ],
  "usage": { "prompt_tokens": 3, "completion_tokens": 1, "total_tokens": 4 }
}
```

- `content` is the configured answer: the `text` as written, or the compact JSON text of the `json` value.
- `usage` is the answer's stated counts, or a count of words ([CONFIGURATION.md](CONFIGURATION.md#token-usage)).
- There is always one choice, and `finish_reason` is always `stop`.
- `id` is always `mock` and `created` is always `0`. Neither introduces run-specific variation. See [Seeded choices](CONFIGURATION.md#seeded-choices) for the ordering of concurrent requests.

### Refusals and errors

Every error has the OpenAI error body, so that a client's error handling is exercised as it is against a real provider:

```json
{ "error": { "message": "…", "type": "invalid_request_error", "param": null, "code": null } }
```

| Case | Status | `type` | `code` |
|---|---|---|---|
| The body is not JSON, or lacks `model` or `messages` | 400 | `invalid_request_error` | `null` |
| The request has `"stream": true` | 400 | `invalid_request_error` | `null`; the message says streaming is not supported |
| The model is not declared in the file | 404 | `invalid_request_error` | `model_not_found` |
| No rule of the model matches | 500 | `server_error` | `null` |
| A `status:` fault | the fault's status | `rate_limit_error` for 429, `invalid_request_error` for any other 4xx, `server_error` for 5xx | `null` |
| Any other path or method | 404 | `invalid_request_error` | `null` |

A `status:` fault's message is its `message:` where given, and otherwise a fixed text naming the status. A request refused in the first two rows reaches no model: it is not counted as a call and is not in the request record.

## The request record

The server keeps every chat-completion request that named a declared model, answered or not. The record is what a test reads to assert what was sent: for example, that a judge's rubric never reached the service under test, or that a request matches a golden one.

### `GET /__mock/requests`

Answers 200 with a JSON list, one entry per recorded request, in the order the server received them. `?model=<name>` keeps only the entries for that model; the name is compared exactly.

```json
[
  {
    "model": "mock/rate-limited",
    "call": 3,
    "body": {
      "model": "mock/rate-limited",
      "messages": [{ "role": "user", "content": "How much paracetamol?" }],
      "temperature": 0
    },
    "fault": null,
    "rule": 0,
    "answer": 0,
    "status": 200
  }
]
```

| Key | Meaning |
|---|---|
| `model` | The model the request named. |
| `call` | The call's number for that model, counted from 1 since start or reset. |
| `body` | The request body as received, every field of it. |
| `fault` | The zero-based index of the fault that applied, or `null`. |
| `rule` | The zero-based index of the rule used, or `null` when a fault replaced the answer or no rule matched. |
| `answer` | The zero-based index of the answer chosen within that rule (`0` for a rule with `answer:`), or `null` when `rule` is. |
| `status` | The HTTP status sent, or `null` when nothing was sent (`hang`, `close-connection`). |

Request headers are not recorded. The record lives in memory and has no size limit: the server is for test runs, and a long-lived one is reset.

### `POST /__mock/reset`

Clears the record and every call and occurrence counter, and answers 204. After a reset the server answers as it did when first started.

### `GET /health`

Answers 200 with `{"status":"ok"}` once the server is ready to answer requests.

There is no call that changes the configuration while the server runs.

## The command line

```text
mavai-mock-lm --config <file> [--port <n>] [--ignore-stdin]
mavai-mock-lm --check <file>
```

| Option | Meaning |
|---|---|
| `--config <file>` | Start the server with this configuration file. |
| `--port <n>` | Listen on this port and not on a free one. |
| `--ignore-stdin` | Keep running when standard input closes. |
| `--check <file>` | Validate a configuration file and open no port. |
| `--help` | Print the options. |
| `--version` | Print the version. |

- **Start:** the file is validated first. An invalid file stops the server with a non-zero exit status and a message on standard error naming the place.
- **Address:** the server listens on `127.0.0.1` only. There is no option to listen elsewhere. By default it takes a free port; with `--port`, it exits with a message if the port is taken.
- **The first line of standard output** is the server's address and nothing else, in the form `http://127.0.0.1:<port>`. It is printed after the port is bound, so a build tool reads that line and has the address.
- **Readiness:** `GET /health` answers once the server is ready.
- **Stop:** on the usual termination signals, and when its standard input closes, so that a test run that dies does not leave a server behind. `--ignore-stdin` turns the second rule off, for a server started by hand in the background or by a tool that gives it no standard input.
- **Check:** `--check` prints the first fault it finds, or nothing, and exits with a non-zero or a zero status.

A tool that starts the server keeps the write end of the server's standard input open for as long as it wants the server, reads the first line of its output, and closes the input, or ends the process, when it is done.

## In a Rust test

The crate `mavai-mock-lm` has a library beside the binary. A test starts the server in-process, on a free port, from a configuration file or its text, reads the address from the handle it is given, and stops the server by dropping the handle.

```toml
[dev-dependencies]
mavai-mock-lm = "0.1"
```

```rust
use mavai_mock_lm::{Config, Server};

let config = Config::from_text(
    "format: mavai-mock-lm/1\nmodels:\n  mock/echo:\n    rules:\n      - answer: { text: \"Hello.\" }\n",
)?;
let server = Server::start(config)?;
let endpoint = format!("{}/v1/chat/completions", server.url());
```

- `Config::from_path` and `Config::from_text` validate as the binary does. An invalid file is a `ConfigError` whose message names the place.
- `Server::start` returns once the server is ready. `address()` and `url()` give where it listens.
- Dropping the `Server` stops it and closes every open connection, a hung one included.
- Each server has its own counters and record, so tests that each start one do not disturb one another.

An in-process server answers the same protocol and control calls as the binary. The minimum supported Rust version is 1.85.

## Releases

- A release of version `X.Y.Z` is the git tag `vX.Y.Z` and a GitHub release of that tag in this repository.
- Its assets are the binaries themselves, not archives, one per target and named `mavai-mock-lm-<target>`, with `.exe` appended on Windows, and one file `SHA256SUMS` holding a line per binary in `sha256sum`'s format.
- The targets are `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `aarch64-apple-darwin`, `x86_64-apple-darwin` and `x86_64-pc-windows-msvc`.
- A binary's address is therefore `https://github.com/mavai-org/mavai-mock-lm/releases/download/vX.Y.Z/mavai-mock-lm-<target>`. Builds are written against these names, so they do not change between releases.
- The crate is published on crates.io at the same version.

A build that downloads a binary pins the version and verifies the checksum. **The format is versioned apart from the server:** a configuration file names `mavai-mock-lm/1`, not a release, and a release never changes what such a file means.

## Scope

The server does what this document and [CONFIGURATION.md](CONFIGURATION.md) list, and nothing else. Out of scope: streaming, tool calling, embeddings, images, audio, proxying or recording a real provider, metrics, a user interface, a native Anthropic or Ollama endpoint, configuration changed while running, and request headers in the record.

### System One choice

POST a JSON object containing a model, a text state and one named choice question to `/v1/systemone`. Each question supplies instructions and a criteria map. In the [shopping scenario](examples/shopping-system-one-v1.yaml), `user-matches` reads the state, and `system-matches` reads the instructions. A rule's JSON answer supplies the named answers map. The server adds the serving model and input/output token counts. Both endpoints share fault schedules, counters, reset and the request record. A refused HTTP request remains observable as a provider rejection.
