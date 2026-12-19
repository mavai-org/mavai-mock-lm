//! A mock language-model server.
//!
//! `mavai-mock-lm` stands in for a language model: a test, or a developer,
//! points a service at it in place of a real provider. It is configured by
//! one YAML file, costs nothing, needs no credentials, and gives the same
//! answers on every run.
//!
//! # In a test
//!
//! A test starts a server in-process on a free port, points the service
//! under test at its address, and stops it by dropping the handle.
//!
//! ```
//! use mavai_mock_lm::{Config, Server};
//!
//! let config = Config::from_text(
//!     "format: mavai-mock-lm/1\nmodels:\n  mock/echo:\n    rules:\n      - answer: { text: \"Hello.\" }\n",
//! )?;
//! let server = Server::start(config)?;
//! let endpoint = format!("{}/v1/chat/completions", server.url());
//! assert!(endpoint.starts_with("http://127.0.0.1:"));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! [`Config::from_path`] reads the configuration from a file instead. An
//! in-process server answers the same protocol and control calls as the
//! binary: chat completions at `POST /v1/chat/completions`, the request
//! record at `GET /__mock/requests`, `POST /__mock/reset` and
//! `GET /health`.

mod choice;
mod config;
mod engine;
mod http;
mod server;

pub use config::{Config, ConfigError, FORMAT};
pub use server::Server;
