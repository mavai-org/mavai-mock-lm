# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/), and this project adheres to [Semantic Versioning](https://semver.org/). The configuration format has a version of its own, `mavai-mock-lm/1`: a release of the server never changes what a file of that format means.

## [0.1.0]

The first release.

### Added

- **The configuration format `mavai-mock-lm/1`**: models whose names begin `mock/`, rules with conditions on the system message, the last user message, any message and the request's temperature, one answer or several weighted ones, stated or computed token usage, and a seed. See [docs/CONFIGURATION.md](docs/CONFIGURATION.md).
- **Seeded choices** computed from the seed, the model, the purpose, the request's content and how often it has occurred, so that the same file, seed and requests give the same answer bodies, byte for byte, on every run and under any interleaving of parallel requests.
- **Faults** by call number or by probability: an error status with an optional `Retry-After` and message, a delay, a request never answered, a body that is not JSON, and a connection closed without a response.
- **The server**: OpenAI-compatible chat completions without streaming at `POST /v1/chat/completions`, with errors in the OpenAI error shape; the request record at `GET /__mock/requests`, filtered by `?model=`; `POST /__mock/reset`; and `GET /health`. It listens on `127.0.0.1` only. See [docs/SERVER.md](docs/SERVER.md).
- **The binary `mavai-mock-lm`**: `--config <file>` starts the server and prints its address as the first line of standard output; `--port <n>` asks for a fixed port; `--check <file>` validates a file and opens no port. The server stops on a termination signal and when its standard input closes, unless started with `--ignore-stdin`.
- **The library**: `Config::from_path`, `Config::from_text` and `Server::start`, for a Rust test that starts the server in-process on a free port and stops it by dropping the handle.
- **Release binaries** for `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `aarch64-apple-darwin`, `x86_64-apple-darwin` and `x86_64-pc-windows-msvc`, with a `SHA256SUMS` file.

[0.1.0]: https://github.com/mavai-org/mavai-mock-lm/releases/tag/v0.1.0
