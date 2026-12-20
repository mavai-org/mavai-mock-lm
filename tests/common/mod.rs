//! What the integration tests share: a configuration file on disk, the
//! binary as a child process, and a small HTTP client.
//!
//! Each test file is a crate of its own and uses part of this module.

#![allow(
    dead_code,
    reason = "each test file uses a different part of this module"
)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// The binary this package builds.
pub const BINARY: &str = env!("CARGO_BIN_EXE_mavai-mock-lm");

/// The path of chat completions.
pub const COMPLETIONS: &str = "/v1/chat/completions";

/// A file with one model, `mock/m`, whose definition is `model`, and the
/// given seed.
pub fn file_with_model(seed: u64, model: &str) -> String {
    let mut text = format!("format: mavai-mock-lm/1\nseed: {seed}\nmodels:\n  mock/m:\n");
    for line in model.lines() {
        text.push_str("    ");
        text.push_str(line);
        text.push('\n');
    }
    text
}

/// A configuration file in a directory of its own, removed when dropped.
pub struct ConfigFile {
    directory: PathBuf,
    path: PathBuf,
}

impl ConfigFile {
    pub fn holding(text: &str) -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let directory = std::env::temp_dir().join(format!(
            "mavai-mock-lm-test-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&directory).expect("a directory for the test's file");
        let path = directory.join("mock.yaml");
        std::fs::write(&path, text).expect("the test's file is written");
        Self { directory, path }
    }

    pub fn path(&self) -> &str {
        self.path.to_str().expect("the path is text")
    }
}

impl Drop for ConfigFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

/// Runs the binary to its end with no standard input.
pub fn run(arguments: &[&str]) -> Output {
    Command::new(BINARY)
        .args(arguments)
        .stdin(Stdio::null())
        .output()
        .expect("the binary runs")
}

pub fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).expect("the output is UTF-8")
}

/// The binary running as a server, killed when dropped if it still runs.
pub struct Running {
    pub child: Child,
    output: BufReader<ChildStdout>,
    /// The file a server from `serving` runs on, kept until it stops.
    file: Option<ConfigFile>,
}

impl Running {
    /// Starts the binary with these arguments and this standard input.
    pub fn start(arguments: &[&str], input: Stdio) -> Self {
        let mut child = Command::new(BINARY)
            .args(arguments)
            .stdin(input)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the binary starts");
        let output = BufReader::new(child.stdout.take().expect("standard output is piped"));
        Self {
            child,
            output,
            file: None,
        }
    }

    /// Starts a server for this configuration text, with no standard
    /// input to watch, and returns it with its port.
    pub fn serving(configuration: &str) -> (Self, u16) {
        let file = ConfigFile::holding(configuration);
        let mut server = Self::start(&["--config", file.path(), "--ignore-stdin"], Stdio::null());
        server.file = Some(file);
        let line = server.first_line();
        let port =
            port_of(&line.unwrap_or_else(|| {
                panic!("the server did not start: {}", server.standard_error())
            }));
        (server, port)
    }

    /// The next line of standard output without its line ending, or
    /// `None` if standard output has ended.
    pub fn first_line(&mut self) -> Option<String> {
        let mut line = String::new();
        self.output
            .read_line(&mut line)
            .expect("standard output is read");
        if line.is_empty() {
            return None;
        }
        assert!(line.ends_with('\n'), "the line is ended: {line:?}");
        Some(line.trim_end_matches(['\r', '\n']).to_owned())
    }

    /// The exit status, if the process ends within ten seconds.
    pub fn exit_status(&mut self) -> Option<ExitStatus> {
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(10) {
            if let Some(status) = self.child.try_wait().expect("the process is polled") {
                return Some(status);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }

    pub fn is_running(&mut self) -> bool {
        self.child
            .try_wait()
            .expect("the process is polled")
            .is_none()
    }

    /// Everything the process wrote to standard error; waits for it to
    /// close.
    pub fn standard_error(&mut self) -> String {
        let mut said = String::new();
        self.child
            .stderr
            .take()
            .expect("standard error is piped and not yet read")
            .read_to_string(&mut said)
            .expect("standard error is read");
        said
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The port of an address line, after checking the line's exact form.
pub fn port_of(address: &str) -> u16 {
    let port: u16 = address
        .strip_prefix("http://127.0.0.1:")
        .and_then(|port| port.parse().ok())
        .unwrap_or_else(|| panic!("not an address line: {address:?}"));
    assert_eq!(address, format!("http://127.0.0.1:{port}"));
    port
}

/// A response, read from a connection the server then closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub status: u16,
    /// Header names in lower case, with their values.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Answer {
    fn parse(raw: &[u8]) -> Self {
        let split = raw
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .unwrap_or_else(|| panic!("no response head in {:?}", text(raw)));
        let head = text(&raw[..split]);
        let mut lines = head.split("\r\n");
        let status = lines
            .next()
            .and_then(|line| line.strip_prefix("HTTP/1.1 "))
            .and_then(|line| line.get(..3))
            .and_then(|status| status.parse().ok())
            .unwrap_or_else(|| panic!("no status line in {head:?}"));
        let headers = lines
            .filter_map(|line| line.split_once(": "))
            .map(|(name, value)| (name.to_ascii_lowercase(), value.to_owned()))
            .collect();
        Self {
            status,
            headers,
            body: raw[split + 4..].to_vec(),
        }
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header == name)
            .map(|(_, value)| value.as_str())
    }

    pub fn text(&self) -> String {
        text(&self.body)
    }

    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|error| panic!("the body is not JSON ({error}): {}", self.text()))
    }

    /// The content of the answer's one choice.
    pub fn content(&self) -> String {
        assert_eq!(self.status, 200, "{}", self.text());
        self.json()["choices"][0]["message"]["content"]
            .as_str()
            .expect("the answer has content")
            .to_owned()
    }
}

/// A connection to the server on this port, with a read timeout.
pub fn connect(port: u16) -> TcpStream {
    let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).expect("the server accepts");
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .expect("a read timeout");
    stream
}

/// Writes one request. With `close` the server is asked to close the
/// connection after its response.
pub fn write_request(stream: &mut TcpStream, method: &str, target: &str, body: &str, close: bool) {
    let connection = if close { "close" } else { "keep-alive" };
    write!(
        stream,
        "{method} {target} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: {connection}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .expect("the request is written");
}

/// Everything the server sends in reply to one request before it closes
/// the connection; empty if it closes without a response.
pub fn raw(port: u16, method: &str, target: &str, body: &str) -> Vec<u8> {
    let mut stream = connect(port);
    write_request(&mut stream, method, target, body, true);
    let mut received = Vec::new();
    // A connection the server closes abruptly may be reported as reset.
    let _ = stream.read_to_end(&mut received);
    received
}

pub fn send(port: u16, method: &str, target: &str, body: &str) -> Answer {
    Answer::parse(&raw(port, method, target, body))
}

pub fn get(port: u16, target: &str) -> Answer {
    send(port, "GET", target, "")
}

/// A chat-completion request with this body.
pub fn complete(port: u16, body: &Value) -> Answer {
    send(port, "POST", COMPLETIONS, &body.to_string())
}

/// A request body for this model with one user message.
pub fn says(model: &str, text: &str) -> Value {
    json!({ "model": model, "messages": [{ "role": "user", "content": text }] })
}

/// A chat-completion request to this model with one user message.
pub fn chat(port: u16, model: &str, text: &str) -> Answer {
    complete(port, &says(model, text))
}

/// The request record, whole or as this target's query filters it.
pub fn record(port: u16, target: &str) -> Vec<Value> {
    let answer = get(port, target);
    assert_eq!(answer.status, 200, "{target}: {}", answer.text());
    answer
        .json()
        .as_array()
        .unwrap_or_else(|| panic!("the record is not a list: {}", answer.text()))
        .clone()
}
