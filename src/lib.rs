//! A mock language-model server.
//!
//! `mavai-mock-lm` stands in for a language model: a test, or a developer,
//! points a service at it in place of a real provider. It is configured by
//! one YAML file, costs nothing, needs no credentials, and gives the same
//! answers on every run.
//!
//! The crate is being built. What is here so far reads and validates a
//! configuration file; the server arrives next.

// The modules below are built ahead of the server that uses them.
#![allow(
    dead_code,
    reason = "the engine and the server that call these modules are not written yet"
)]

mod choice;
mod config;
mod engine;
mod http;

pub use config::{Config, ConfigError, FORMAT};
