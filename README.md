# mavai-mock-lm

A mock language-model server: one small binary, configured by one YAML file, that stands in for a language model in tests and dry runs. It speaks OpenAI-compatible chat completions, costs nothing, needs no credentials, and makes reproducible seeded choices.

Point a service, or a judge, at it in place of a real provider. The file says what each model answers, and which calls fail and how; there is no code and there are no templates.

## Two steps

Write a configuration file. This is [docs/examples/echo.yaml](docs/examples/echo.yaml):

```yaml
# The simplest useful file: one model that always gives one answer.
format: mavai-mock-lm/1
models:
  mock/echo:
    rules:
      - answer: { text: "Hello." }
```

Start the server:

```console
$ mavai-mock-lm --config docs/examples/echo.yaml
http://127.0.0.1:51509
```

The first line it prints is its address. It listens on `127.0.0.1` only, on a free port unless `--port <n>` names one. Ask it something:

```console
$ curl http://127.0.0.1:51509/v1/chat/completions \
    -H 'Content-Type: application/json' \
    -d '{"model": "mock/echo", "messages": [{"role": "user", "content": "Hi there, you"}]}'
```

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

The server stops on a termination signal, and when its standard input closes, so a test run that dies leaves no server behind. Started by hand in the background, give it `--ignore-stdin`.

## What a file can say

- **Answers that depend on the request.** A rule has a condition on the system message, the last user message, any message, or the request's temperature. The first rule whose condition holds answers.
- **Weighted answers.** A rule may hold several answers with weights: a judge that is wrong 4 times in 100, a model whose reliability falls as the temperature rises. For the same messages, each temperature advances independently through the same [sequence of draws](docs/CONFIGURATION.md#seeded-choices).
- **Faults.** Chosen calls, by number or by probability, answer with an error status and a `Retry-After`, arrive late, are never answered, carry a body that is not JSON, or have their connection closed.
- **Token counts.** An answer states the usage it reports, or the server counts words.

Every model name begins `mock/`, so a result made against the server always shows that it came from a mock.

[docs/CONFIGURATION.md](docs/CONFIGURATION.md) is the whole format, and [docs/examples/](docs/examples/) holds files to start from: [judges](docs/examples/judges.yaml), [faults](docs/examples/faults.yaml), [temperature](docs/examples/temperature.yaml).

## What the server does

- `POST /v1/chat/completions`: chat completions in the OpenAI shape, without streaming. Errors have the OpenAI error body.
- `GET /__mock/requests`: every request the server received for a model it has, with its body and what served it, so that a test can assert what was sent. `?model=<name>` keeps one model's.
- `POST /__mock/reset`: clears that record and every counter.
- `GET /health`: answers once the server is ready.
- `mavai-mock-lm --check <file>`: validates a configuration file and opens no port.

[docs/SERVER.md](docs/SERVER.md) has the protocol, the errors, the request record and the command line in full.

## Installing

Each release has a binary for Linux (x86-64 and arm64), macOS (Apple silicon and Intel) and Windows (x86-64), with a `SHA256SUMS` file, on the [releases page](https://github.com/mavai-org/mavai-mock-lm/releases). The binary is one file with no runtime to install.

With a Rust toolchain:

```console
$ cargo install mavai-mock-lm
```

## In a Rust test

The crate is also a library. A test starts the server in-process on a free port and stops it by dropping the handle:

```toml
[dev-dependencies]
mavai-mock-lm = "0.1"
```

```rust
use mavai_mock_lm::{Config, Server};

let config = Config::from_path("tests/mock.yaml")?;
let server = Server::start(config)?;
let endpoint = format!("{}/v1/chat/completions", server.url());
// Point the service under test at `endpoint`. Dropping `server` stops it.
```

An in-process server answers the same protocol and control calls as the binary.

## With the mavai frameworks

punit, baseltest and feotest read a language model's endpoint from the environment variable `MAVAI_LLM_ENDPOINT`. Set it to the address the server prints, name `mock/` models in the contract, and a run costs nothing: a dry run of a contract, a demonstration, a test of retry and budget settings.

## Scope

The server does what these documents list and nothing else. It has no streaming, tool calling, embeddings, images or audio; it does not proxy or record a real provider; it has no metrics and no user interface; its configuration does not change while it runs.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).

## Licence

Apache-2.0. See [LICENSE](LICENSE).
