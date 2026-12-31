//! The server: a listener on the loopback address, its routes, and the
//! fault actions carried out on the connection.
//!
//! One thread accepts connections and each connection has a thread of its
//! own. What to answer is the engine's decision; this module puts it on
//! the wire. A delay is waited out, and a hung request is held, with no
//! lock on the engine, so neither slows another request.
//!
//! Every open connection is known to the server, so that stopping it
//! closes them all, the hung ones included.

use std::collections::HashMap;
use std::io::{self, BufReader, Read};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::json;

use crate::config::Config;
use crate::engine::{Decision, Engine, Refusal, Reply};
use crate::http::{self, ReadError, Request, Response};

/// How long stopping waits for the accepting thread to notice, and then
/// for the open connections to end.
const STOP_PATIENCE: Duration = Duration::from_secs(5);

/// How long a connection's thread waits for bytes before it looks whether
/// the server is stopping.
///
/// Shutting a connection down from another thread ends a read that is
/// waiting on it on some systems and not on others (not on Windows), so
/// no read waits longer than this without looking.
const READ_PATIENCE: Duration = Duration::from_millis(50);

/// The body a `malformed-body` fault sends: the start of a chat
/// completion, cut off, so that it is not JSON.
const MALFORMED_BODY: &str = r#"{"id":"mock","object":"chat.completion","choices":[{"index":0,"message":{"role":"assistant","content":"#;

/// A running mock server.
///
/// The server listens on `127.0.0.1` only. It runs on threads of its own
/// from the moment it is started, and stops when this handle is dropped:
/// the port is released and every open connection is closed, a request
/// being held without an answer included.
///
/// ```
/// use mavai_mock_lm::{Config, Server};
///
/// let config = Config::from_text(
///     "format: mavai-mock-lm/1\nmodels:\n  mock/echo:\n    rules:\n      - answer: { text: \"Hello.\" }\n",
/// )?;
/// let server = Server::start(config)?;
/// // Point the service under test at this address.
/// assert!(server.url().starts_with("http://127.0.0.1:"));
/// drop(server); // stops it
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Server {
    address: SocketAddr,
    shared: Arc<Shared>,
    acceptor: Option<JoinHandle<()>>,
}

/// What the accepting thread, the connection threads and the handle share.
#[derive(Debug)]
struct Shared {
    engine: Engine,
    life: Mutex<Life>,
    /// Signalled when the server is told to stop and when a connection
    /// ends.
    changed: Condvar,
}

#[derive(Debug, Default)]
struct Life {
    stopping: bool,
    next_connection: u64,
    /// A second handle on each open connection, to close it from outside
    /// its thread.
    connections: HashMap<u64, TcpStream>,
}

impl Server {
    /// Starts a server for this configuration on a free port.
    ///
    /// # Errors
    ///
    /// Returns the operating system's error if no port can be bound or
    /// the accepting thread cannot be started.
    pub fn start(config: Config) -> io::Result<Self> {
        Self::start_on_port(config, 0)
    }

    /// Starts a server for this configuration on the given port; port 0
    /// asks for a free one.
    ///
    /// # Errors
    ///
    /// Returns the operating system's error if the port cannot be bound,
    /// as when it is taken, or the accepting thread cannot be started.
    pub fn start_on_port(config: Config, port: u16) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
        let address = listener.local_addr()?;
        let shared = Arc::new(Shared {
            engine: Engine::new(config),
            life: Mutex::default(),
            changed: Condvar::new(),
        });
        let acceptor = {
            let shared = Arc::clone(&shared);
            thread::Builder::new()
                .name("mavai-mock-lm accept".to_owned())
                .spawn(move || accept(&listener, &shared))?
        };
        Ok(Self {
            address,
            shared,
            acceptor: Some(acceptor),
        })
    }

    /// The address the server listens on: `127.0.0.1` and its port.
    #[must_use]
    pub const fn address(&self) -> SocketAddr {
        self.address
    }

    /// The server's address as a URL, `http://127.0.0.1:<port>`, with no
    /// trailing slash.
    #[must_use]
    pub fn url(&self) -> String {
        format!("http://{}", self.address)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shared.life().stopping = true;
        self.shared.changed.notify_all();
        // The accepting thread is waiting for a connection; give it one.
        // It then sees that the server is stopping and releases the port.
        if TcpStream::connect_timeout(&self.address, STOP_PATIENCE).is_ok() {
            if let Some(acceptor) = self.acceptor.take() {
                // A panic there has already been reported by the thread.
                let _ = acceptor.join();
            }
        }
        // No connection is added from here on. Close those that are open
        // and wait for their threads to end.
        let life = self.shared.life();
        for connection in life.connections.values() {
            let _ = connection.shutdown(Shutdown::Both);
        }
        let _still_open = self
            .shared
            .changed
            .wait_timeout_while(life, STOP_PATIENCE, |life| !life.connections.is_empty())
            .expect("no thread panics while it holds the server's lock");
    }
}

impl Shared {
    fn life(&self) -> MutexGuard<'_, Life> {
        self.life
            .lock()
            .expect("no thread panics while it holds the server's lock")
    }

    /// Waits this many milliseconds, or until the server is told to stop.
    /// Returns whether the server is still running.
    fn pause(&self, milliseconds: u64) -> bool {
        let (life, _) = self
            .changed
            .wait_timeout_while(self.life(), Duration::from_millis(milliseconds), |life| {
                !life.stopping
            })
            .expect("no thread panics while it holds the server's lock");
        !life.stopping
    }
}

/// A connection read in short waits, so that a read with nothing to
/// read ends soon after the server is told to stop.
struct Interruptible<'a> {
    stream: &'a TcpStream,
    shared: &'a Shared,
}

impl Read for Interruptible<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            match self.stream.read(buffer) {
                // What a read that timed out is called differs by system.
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    if self.shared.life().stopping {
                        return Err(io::ErrorKind::ConnectionAborted.into());
                    }
                }
                read => return read,
            }
        }
    }
}

/// Removes a connection from the server's list when its thread ends,
/// however it ends.
struct Registered {
    shared: Arc<Shared>,
    id: u64,
}

impl Drop for Registered {
    fn drop(&mut self) {
        // Removing the second handle closes the connection for good.
        let removed = self.shared.life().connections.remove(&self.id);
        drop(removed);
        self.shared.changed.notify_all();
    }
}

fn accept(listener: &TcpListener, shared: &Arc<Shared>) {
    for stream in listener.incoming() {
        let mut life = shared.life();
        if life.stopping {
            return;
        }
        let Ok(stream) = stream else {
            drop(life);
            // The system is short of something; do not spin on it.
            thread::sleep(Duration::from_millis(10));
            continue;
        };
        let Ok(twin) = stream.try_clone() else {
            continue;
        };
        let id = life.next_connection;
        life.next_connection += 1;
        life.connections.insert(id, twin);
        drop(life);
        let registered = Registered {
            shared: Arc::clone(shared),
            id,
        };
        // If the thread cannot be started the closure is dropped, and with
        // it the connection and its registration.
        let _ = thread::Builder::new()
            .name("mavai-mock-lm connection".to_owned())
            .spawn(move || {
                serve(&registered.shared, &stream);
                let _ = stream.shutdown(Shutdown::Both);
            });
    }
}

/// What to do with a request once it is read.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    /// Wait if asked to, then send this response.
    Send {
        delay_ms: Option<u64>,
        response: Response,
    },
    /// Hold the connection and never answer.
    Hang,
    /// Close the connection with no response.
    Close,
}

impl Step {
    const fn send(response: Response) -> Self {
        Self::Send {
            delay_ms: None,
            response,
        }
    }
}

/// Serves one connection: requests are read and answered one after
/// another until either side closes it.
fn serve(shared: &Shared, stream: &TcpStream) {
    // An answer is one small write; do not hold it back for more.
    let _ = stream.set_nodelay(true);
    if stream.set_read_timeout(Some(READ_PATIENCE)).is_err() {
        // Without it a read could outlast the server.
        return;
    }
    let mut reader = BufReader::new(Interruptible { stream, shared });
    let mut writer = stream;
    loop {
        let request = match http::read_request(&mut reader, &mut writer) {
            Ok(request) => request,
            Err(ReadError::Closed | ReadError::Io) => return,
            Err(ReadError::Malformed(why)) => {
                let refusal = Refusal::invalid_request(400, format!("Not a request: {why}"));
                let _ = http::write_response(&mut writer, &refused(&refusal), false);
                return;
            }
            Err(ReadError::TooLarge(what)) => {
                let refusal =
                    Refusal::invalid_request(413, format!("The request is too large: {what}"));
                let _ = http::write_response(&mut writer, &refused(&refusal), false);
                return;
            }
        };
        match route(&shared.engine, &request) {
            Step::Send { delay_ms, response } => {
                if delay_ms.is_some_and(|milliseconds| !shared.pause(milliseconds)) {
                    return;
                }
                let written = http::write_response(&mut writer, &response, request.keep_alive);
                if written.is_err() || !request.keep_alive {
                    return;
                }
            }
            Step::Hang => {
                // Hold the connection until the client gives up or the
                // server stops; either ends this read.
                let _ = io::copy(&mut reader, &mut io::sink());
                return;
            }
            Step::Close => return,
        }
    }
}

fn route(engine: &Engine, request: &Request) -> Step {
    match (request.method.as_str(), request.path.as_str()) {
        ("POST", "/v1/chat/completions") => carry_out(engine.complete(&request.body), false),
        ("POST", "/v1/systemone") => carry_out(engine.system_one(&request.body), true),
        ("GET", "/__mock/requests") => {
            let model = request.query.as_deref().and_then(model_parameter);
            let record = engine.requests(model.as_deref());
            Step::send(Response::json(200, record.to_string()))
        }
        ("POST", "/__mock/reset") => {
            engine.reset();
            Step::send(Response::empty(204))
        }
        ("GET", "/health") => {
            Step::send(Response::json(200, json!({ "status": "ok" }).to_string()))
        }
        (method, path) => Step::send(refused(&Refusal::invalid_request(
            404,
            format!("The mock server has nothing at {method} {path}"),
        ))),
    }
}

fn carry_out(decision: Decision, system_one: bool) -> Step {
    let response = match decision.reply {
        Reply::Answer(completion) if system_one => {
            let answers = serde_json::from_str::<serde_json::Value>(&completion.content)
                .unwrap_or(serde_json::Value::Null);
            Response::json(
                200,
                json!({"model": completion.model, "answers": answers,
                "usage": {"input_tokens": completion.usage.prompt,
                          "output_tokens": completion.usage.completion}})
                .to_string(),
            )
        }
        Reply::Answer(completion) => Response::json(200, completion.body().to_string()),
        Reply::Refusal(refusal) => refused(&refusal),
        Reply::MalformedBody => Response::json(200, MALFORMED_BODY),
        Reply::Hang => return Step::Hang,
        Reply::CloseConnection => return Step::Close,
    };
    Step::Send {
        delay_ms: decision.delay_ms,
        response,
    }
}

fn refused(refusal: &Refusal) -> Response {
    let response = Response::json(refusal.status, refusal.body().to_string());
    match refusal.retry_after {
        Some(seconds) => response.with_header("Retry-After", seconds.to_string()),
        None => response,
    }
}

/// The value of a query's first `model` parameter, decoded as a form
/// field is: `%XX` is a byte and `+` a space.
fn model_parameter(query: &str) -> Option<String> {
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(name, _)| *name == "model")
        .map(|(_, value)| form_decode(value))
}

fn form_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let escaped = (bytes[index] == b'%')
            .then(|| text.get(index + 1..index + 3))
            .flatten()
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        match (bytes[index], escaped) {
            (_, Some(byte)) => {
                decoded.push(byte);
                index += 3;
            }
            (b'+', None) => {
                decoded.push(b' ');
                index += 1;
            }
            (byte, None) => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::time::Instant;

    use serde_json::Value;

    use super::*;

    const FILE: &str = r#"format: mavai-mock-lm/1
seed: 3
models:
  mock/echo:
    rules:
      - answer: { text: "Hello." }
  mock/picky:
    rules:
      - when: { user-matches: "aspirin" }
        answer: { json: { verdict: pass } }
  mock/a+b c:
    rules:
      - answer: { text: "odd name" }
  mock/faulty:
    faults:
      - { calls: [1], status: 429, retry-after: 7 }
      - { calls: [2], status: 503, message: "Down for now." }
      - { calls: [3], malformed-body: true }
      - { calls: [4], close-connection: true }
      - { calls: [5], delay-ms: 150 }
      - { calls: [6], hang: true }
      - { calls: [7], delay-ms: 60000 }
    rules:
      - answer: { text: "ok" }
"#;

    fn start() -> Server {
        Server::start(Config::from_text(FILE).expect("the test's file is valid"))
            .expect("the server starts")
    }

    /// What came back on a connection that the server then closed.
    #[derive(Debug)]
    struct Answer {
        status: u16,
        headers: Vec<(String, String)>,
        body: String,
    }

    impl Answer {
        fn parse(raw: &[u8]) -> Self {
            let text = String::from_utf8(raw.to_vec()).expect("the response is UTF-8");
            let (head, body) = text.split_once("\r\n\r\n").expect("a head and a body");
            let mut lines = head.split("\r\n");
            let status = lines
                .next()
                .and_then(|line| line.split(' ').nth(1))
                .and_then(|status| status.parse().ok())
                .expect("a status line");
            let headers = lines
                .filter_map(|line| line.split_once(": "))
                .map(|(name, value)| (name.to_ascii_lowercase(), value.to_owned()))
                .collect();
            Self {
                status,
                headers,
                body: body.to_owned(),
            }
        }

        fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(header, _)| header == name)
                .map(|(_, value)| value.as_str())
        }

        fn json(&self) -> Value {
            serde_json::from_str(&self.body).expect("the body is JSON")
        }
    }

    fn connect(server: &Server) -> TcpStream {
        let stream = TcpStream::connect(server.address()).expect("the server accepts");
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .expect("a read timeout");
        stream
    }

    fn write_request(stream: &mut TcpStream, method: &str, target: &str, body: &str, close: bool) {
        let connection = if close { "close" } else { "keep-alive" };
        write!(
            stream,
            "{method} {target} HTTP/1.1\r\nHost: mock\r\nConnection: {connection}\r\nAuthorization: Bearer none\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .expect("the request is written");
    }

    /// Everything the server sends before it closes the connection.
    fn raw(server: &Server, method: &str, target: &str, body: &str) -> Vec<u8> {
        let mut stream = connect(server);
        write_request(&mut stream, method, target, body, true);
        let mut received = Vec::new();
        stream
            .read_to_end(&mut received)
            .expect("the server closes the connection");
        received
    }

    fn send(server: &Server, method: &str, target: &str, body: &str) -> Answer {
        Answer::parse(&raw(server, method, target, body))
    }

    fn get(server: &Server, target: &str) -> Answer {
        send(server, "GET", target, "")
    }

    fn chat(server: &Server, model: &str, text: &str) -> Answer {
        let body = json!({ "model": model, "messages": [{ "role": "user", "content": text }] });
        send(server, "POST", "/v1/chat/completions", &body.to_string())
    }

    fn error_of(answer: &Answer) -> (u16, Value, Value) {
        let error = answer.json()["error"].clone();
        assert!(error["message"].is_string(), "{error}");
        assert_eq!(error["param"], Value::Null);
        (answer.status, error["type"].clone(), error["code"].clone())
    }

    #[test]
    fn the_server_listens_on_the_loopback_address_and_says_so() {
        let server = start();
        assert_eq!(server.address().ip(), Ipv4Addr::LOCALHOST);
        assert_ne!(server.address().port(), 0);
        assert_eq!(
            server.url(),
            format!("http://127.0.0.1:{}", server.address().port())
        );
    }

    #[test]
    fn health_answers_ok_as_soon_as_the_server_is_started() {
        let server = start();
        let answer = get(&server, "/health");
        assert_eq!(answer.status, 200);
        assert_eq!(answer.header("content-type"), Some("application/json"));
        assert_eq!(answer.json(), json!({ "status": "ok" }));
    }

    #[test]
    fn a_chat_completion_is_answered_in_the_chat_completion_shape() {
        let server = start();
        let answer = chat(&server, "mock/echo", "Hi there");
        assert_eq!(answer.status, 200);
        assert_eq!(answer.header("content-type"), Some("application/json"));
        assert_eq!(
            answer.json(),
            json!({
                "id": "mock",
                "object": "chat.completion",
                "created": 0,
                "model": "mock/echo",
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": "Hello." },
                    "finish_reason": "stop"
                }],
                "usage": { "prompt_tokens": 2, "completion_tokens": 1, "total_tokens": 3 }
            })
        );
    }

    #[test]
    fn each_refusal_has_its_status_and_the_error_body() {
        let server = start();
        let completions = "/v1/chat/completions";
        let invalid = json!("invalid_request_error");

        let not_json = send(&server, "POST", completions, "not json");
        assert_eq!(error_of(&not_json), (400, invalid.clone(), Value::Null));

        let no_messages = send(&server, "POST", completions, r#"{"model":"mock/echo"}"#);
        assert_eq!(error_of(&no_messages), (400, invalid.clone(), Value::Null));

        let streaming = send(
            &server,
            "POST",
            completions,
            r#"{"model":"mock/echo","stream":true,"messages":[{"role":"user","content":"x"}]}"#,
        );
        assert_eq!(error_of(&streaming), (400, invalid.clone(), Value::Null));
        let message = streaming.json()["error"]["message"].to_string();
        assert!(message.contains("Streaming is not supported"), "{message}");

        let undeclared = chat(&server, "mock/absent", "x");
        assert_eq!(
            error_of(&undeclared),
            (404, invalid, json!("model_not_found"))
        );

        let unmatched = chat(&server, "mock/picky", "ibuprofen");
        assert_eq!(
            error_of(&unmatched),
            (500, json!("server_error"), Value::Null)
        );

        // None of the refused requests but the last reached a model.
        let record = get(&server, "/__mock/requests").json();
        assert_eq!(record.as_array().map(Vec::len), Some(1));
        assert_eq!(record[0]["model"], "mock/picky");
        assert_eq!(record[0]["status"], 500);
    }

    #[test]
    fn any_other_path_or_method_is_answered_404() {
        let server = start();
        let others = [
            ("GET", "/"),
            ("GET", "/v1/models"),
            ("GET", "/v1/chat/completions"),
            ("POST", "/v1/chat/completions/"),
            ("POST", "/v1/completions"),
            ("POST", "/health"),
            ("GET", "/__mock/reset"),
            ("POST", "/__mock/requests"),
            ("DELETE", "/__mock/requests"),
            ("PUT", "/__mock/config"),
        ];
        for (method, path) in others {
            let answer = send(&server, method, path, "");
            assert_eq!(
                error_of(&answer),
                (404, json!("invalid_request_error"), Value::Null),
                "{method} {path}"
            );
        }
    }

    #[test]
    fn what_is_not_http_is_answered_400_and_the_connection_closed() {
        let server = start();
        let mut stream = connect(&server);
        stream
            .write_all(b"this is not a request\r\n\r\n")
            .expect("written");
        let mut received = Vec::new();
        stream.read_to_end(&mut received).expect("closed");
        let answer = Answer::parse(&received);
        assert_eq!(
            error_of(&answer),
            (400, json!("invalid_request_error"), Value::Null)
        );
        assert_eq!(answer.header("connection"), Some("close"));
    }

    #[test]
    fn each_fault_action_is_carried_out_on_the_connection() {
        let server = start();
        let call = || chat(&server, "mock/faulty", "x");

        // 1: a status with its Retry-After.
        let limited = call();
        assert_eq!(
            error_of(&limited),
            (429, json!("rate_limit_error"), Value::Null)
        );
        assert_eq!(limited.header("retry-after"), Some("7"));

        // 2: a status with its message and no Retry-After.
        let down = call();
        assert_eq!(error_of(&down), (503, json!("server_error"), Value::Null));
        assert_eq!(down.json()["error"]["message"], "Down for now.");
        assert_eq!(down.header("retry-after"), None);

        // 3: status 200 with a body that is not JSON.
        let malformed = call();
        assert_eq!(malformed.status, 200);
        assert_eq!(malformed.header("content-type"), Some("application/json"));
        assert_ne!(malformed.body, "");
        assert!(serde_json::from_str::<Value>(&malformed.body).is_err());
        assert_eq!(
            malformed.header("content-length"),
            Some(malformed.body.len().to_string().as_str())
        );

        // 4: the connection closed with no response at all.
        let body =
            json!({ "model": "mock/faulty", "messages": [{ "role": "user", "content": "x" }] });
        let closed = raw(&server, "POST", "/v1/chat/completions", &body.to_string());
        assert_eq!(closed, b"");

        // 5: a delay, then the answer the rules give.
        let before = Instant::now();
        let delayed = call();
        assert!(before.elapsed() >= Duration::from_millis(150));
        assert_eq!(delayed.status, 200);
        assert_eq!(delayed.json()["choices"][0]["message"]["content"], "ok");

        // 6: a request accepted and never answered.
        let mut hung = connect(&server);
        write_request(
            &mut hung,
            "POST",
            "/v1/chat/completions",
            &body.to_string(),
            true,
        );
        hung.set_read_timeout(Some(Duration::from_millis(300)))
            .expect("a read timeout");
        let mut byte = [0_u8; 1];
        let nothing = hung.read(&mut byte).expect_err("nothing arrives");
        assert!(
            matches!(
                nothing.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            ),
            "{nothing}"
        );
        // The server goes on answering others meanwhile.
        assert_eq!(get(&server, "/health").status, 200);

        let sent: Vec<Value> = get(&server, "/__mock/requests?model=mock%2Ffaulty")
            .json()
            .as_array()
            .expect("a list")
            .iter()
            .map(|entry| json!([entry["call"], entry["fault"], entry["status"]]))
            .collect();
        assert_eq!(
            sent,
            [
                json!([1, 0, 429]),
                json!([2, 1, 503]),
                json!([3, 2, 200]),
                json!([4, 3, null]),
                json!([5, 4, 200]),
                json!([6, 5, null]),
            ]
        );
    }

    #[test]
    fn a_delayed_request_does_not_hold_up_another() {
        let server = start();
        for _ in 0..6 {
            // Calls 1 to 6 of mock/faulty; the seventh waits a minute.
            let mut stream = connect(&server);
            let body =
                json!({ "model": "mock/faulty", "messages": [{ "role": "user", "content": "x" }] });
            write_request(
                &mut stream,
                "POST",
                "/v1/chat/completions",
                &body.to_string(),
                true,
            );
            stream
                .set_read_timeout(Some(Duration::from_millis(400)))
                .expect("a read timeout");
            let _ = stream.read_to_end(&mut Vec::new());
        }
        let mut waiting = connect(&server);
        let body =
            json!({ "model": "mock/faulty", "messages": [{ "role": "user", "content": "x" }] });
        write_request(
            &mut waiting,
            "POST",
            "/v1/chat/completions",
            &body.to_string(),
            true,
        );
        // The record shows the seventh call has been decided…
        let before = Instant::now();
        loop {
            let record = get(&server, "/__mock/requests?model=mock/faulty").json();
            if record.as_array().is_some_and(|entries| entries.len() == 7) {
                break;
            }
            assert!(
                before.elapsed() < Duration::from_secs(10),
                "the call never arrived"
            );
            thread::sleep(Duration::from_millis(10));
        }
        // …and others are answered at once while it waits.
        let before = Instant::now();
        assert_eq!(chat(&server, "mock/echo", "x").status, 200);
        assert!(before.elapsed() < Duration::from_secs(5));
        // Stopping does not wait the minute out either.
        let before = Instant::now();
        drop(server);
        assert!(before.elapsed() < Duration::from_secs(5));
        let mut received = Vec::new();
        let _ = waiting.read_to_end(&mut received);
        assert_eq!(
            received, b"",
            "a delayed answer is not sent once the server stops"
        );
    }

    #[test]
    fn the_record_is_read_whole_or_for_one_model_named_exactly() {
        let server = start();
        chat(&server, "mock/echo", "one");
        chat(&server, "mock/picky", "aspirin");
        chat(&server, "mock/echo", "two");
        chat(&server, "mock/a+b c", "three");

        let models = |target: &str| -> Vec<Value> {
            let answer = get(&server, target);
            assert_eq!(answer.status, 200, "{target}");
            answer
                .json()
                .as_array()
                .expect("a list")
                .iter()
                .map(|entry| json!([entry["model"], entry["call"]]))
                .collect()
        };
        assert_eq!(
            models("/__mock/requests"),
            [
                json!(["mock/echo", 1]),
                json!(["mock/picky", 1]),
                json!(["mock/echo", 2]),
                json!(["mock/a+b c", 1]),
            ]
        );
        let echo = [json!(["mock/echo", 1]), json!(["mock/echo", 2])];
        assert_eq!(models("/__mock/requests?model=mock/echo"), echo);
        assert_eq!(models("/__mock/requests?model=mock%2Fecho"), echo);
        assert_eq!(models("/__mock/requests?other=1&model=mock%2fecho"), echo);
        // A form-encoded name: `+` is a space and `%2B` a plus sign.
        assert_eq!(
            models("/__mock/requests?model=mock%2Fa%2Bb+c"),
            [json!(["mock/a+b c", 1])]
        );
        assert_eq!(
            models("/__mock/requests?model=mock/ech"),
            Vec::<Value>::new()
        );
        assert_eq!(
            models("/__mock/requests?model=mock/absent"),
            Vec::<Value>::new()
        );
        assert_eq!(models("/__mock/requests?model="), Vec::<Value>::new());

        let entry = &get(&server, "/__mock/requests?model=mock/picky").json()[0];
        assert_eq!(
            *entry,
            json!({
                "model": "mock/picky",
                "call": 1,
                "body": { "model": "mock/picky", "messages": [{ "role": "user", "content": "aspirin" }] },
                "fault": null,
                "rule": 0,
                "answer": 0,
                "status": 200
            })
        );
    }

    #[test]
    fn a_reset_answers_204_with_no_body_and_clears_the_record_and_the_counters() {
        let server = start();
        assert_eq!(chat(&server, "mock/faulty", "x").status, 429);
        assert_eq!(chat(&server, "mock/faulty", "x").status, 503);

        let reset = send(&server, "POST", "/__mock/reset", "");
        assert_eq!(reset.status, 204);
        assert_eq!(reset.body, "");
        assert_eq!(reset.header("content-length"), None);

        assert_eq!(get(&server, "/__mock/requests").json(), json!([]));
        assert_eq!(chat(&server, "mock/faulty", "x").status, 429);
    }

    #[test]
    fn a_connection_kept_alive_serves_one_request_after_another() {
        let server = start();
        let mut stream = connect(&server);
        let body =
            json!({ "model": "mock/echo", "messages": [{ "role": "user", "content": "x" }] });
        write_request(
            &mut stream,
            "POST",
            "/v1/chat/completions",
            &body.to_string(),
            false,
        );
        write_request(&mut stream, "POST", "/__mock/reset", "", false);
        write_request(&mut stream, "GET", "/health", "", true);
        let mut received = String::new();
        stream
            .read_to_string(&mut received)
            .expect("closed after the third");
        let statuses: Vec<&str> = received
            .split("HTTP/1.1 ")
            .skip(1)
            .map(|response| &response[..3])
            .collect();
        assert_eq!(statuses, ["200", "204", "200"]);
        assert!(received.ends_with(r#"{"status":"ok"}"#), "{received}");
    }

    #[test]
    fn a_connection_left_idle_is_still_served_when_its_next_request_comes() {
        let server = start();
        let mut kept = connect(&server);
        for _request in 0..3 {
            // Longer than several of the server's waits for bytes.
            thread::sleep(READ_PATIENCE * 5);
            write_request(&mut kept, "POST", "/__mock/reset", "", false);
            // A 204 has no body: the answer ends with its head.
            let mut answer = Vec::new();
            let mut byte = [0_u8; 1];
            while !answer.ends_with(b"\r\n\r\n") {
                kept.read_exact(&mut byte).expect("an answer");
                answer.push(byte[0]);
            }
            assert!(answer.starts_with(b"HTTP/1.1 204"));
        }
        // A request that arrives in pieces, with waits between them.
        let request = "GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n";
        for piece in request.as_bytes().chunks(9) {
            kept.write_all(piece).expect("a piece is written");
            thread::sleep(READ_PATIENCE * 2);
        }
        let mut received = String::new();
        kept.read_to_string(&mut received).expect("the answer");
        assert!(received.starts_with("HTTP/1.1 200"), "{received}");
        assert!(received.ends_with(r#"{"status":"ok"}"#), "{received}");
    }

    #[test]
    fn dropping_the_handle_releases_the_port_and_closes_open_connections() {
        let server = start();
        let address = server.address();

        // An idle kept-alive connection and a hung request.
        let mut idle = connect(&server);
        write_request(&mut idle, "GET", "/health", "", false);
        let mut first = [0_u8; 12];
        idle.read_exact(&mut first).expect("the first answer");
        assert_eq!(&first, b"HTTP/1.1 200");
        let body =
            json!({ "model": "mock/faulty", "messages": [{ "role": "user", "content": "x" }] });
        for _ in 0..5 {
            // Calls 1 to 5 of mock/faulty; the sixth is the one that hangs.
            raw(&server, "POST", "/v1/chat/completions", &body.to_string());
        }
        let mut hung = connect(&server);
        write_request(
            &mut hung,
            "POST",
            "/v1/chat/completions",
            &body.to_string(),
            true,
        );
        assert_eq!(get(&server, "/health").status, 200);

        let before = Instant::now();
        drop(server);
        assert!(
            before.elapsed() < Duration::from_secs(4),
            "stopping took {:?}",
            before.elapsed()
        );

        // The hung request ends with no response.
        let mut received = Vec::new();
        let _ = hung.read_to_end(&mut received);
        assert_eq!(received, b"");
        // The idle connection is closed too.
        let mut rest = Vec::new();
        let _ = idle.read_to_end(&mut rest);
        assert!(
            !rest.windows(8).any(|window| window == b"HTTP/1.1"),
            "nothing more is sent"
        );
        // And the port is free again. Another test's server may be given it
        // in the meantime, so the check allows for a short-lived one.
        let before = Instant::now();
        while TcpListener::bind(address).is_err() {
            assert!(
                before.elapsed() < Duration::from_secs(10),
                "the port is not released"
            );
            thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn a_taken_port_is_an_error_and_a_free_one_is_used_as_asked() {
        let holder = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a free port");
        let port = holder.local_addr().expect("an address").port();
        let config = || Config::from_text(FILE).expect("the test's file is valid");
        let taken = Server::start_on_port(config(), port).expect_err("the port is taken");
        assert_eq!(taken.kind(), io::ErrorKind::AddrInUse);
        drop(holder);
        // A port just released can be handed to another test's server
        // before this one asks for it, so a free one is looked for more
        // than once.
        for _attempt in 0..10 {
            let free = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a free port");
            let port = free.local_addr().expect("an address").port();
            drop(free);
            if let Ok(server) = Server::start_on_port(config(), port) {
                assert_eq!(server.address().port(), port);
                assert_eq!(get(&server, "/health").status, 200);
                return;
            }
        }
        panic!("no free port could be taken in ten attempts");
    }

    #[test]
    fn two_servers_run_side_by_side_with_their_own_counters() {
        let (one, two) = (start(), start());
        assert_ne!(one.address(), two.address());
        assert_eq!(chat(&one, "mock/faulty", "x").status, 429);
        assert_eq!(chat(&two, "mock/faulty", "x").status, 429);
        assert_eq!(chat(&one, "mock/faulty", "x").status, 503);
    }

    #[test]
    fn parallel_clients_are_all_answered() {
        let server = start();
        let statuses: Vec<u16> = thread::scope(|scope| {
            #[allow(
                clippy::needless_collect,
                reason = "every client is started before the first is waited for"
            )]
            let clients: Vec<_> = (0..16)
                .map(|client| {
                    let server = &server;
                    scope.spawn(move || {
                        (0..10)
                            .map(|turn| {
                                chat(server, "mock/echo", &format!("{client} {turn}")).status
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            clients
                .into_iter()
                .flat_map(|client| client.join().expect("the client finishes"))
                .collect()
        });
        assert_eq!(statuses, vec![200; 160]);
        let record = get(&server, "/__mock/requests?model=mock/echo").json();
        let calls: Vec<u64> = record
            .as_array()
            .expect("a list")
            .iter()
            .map(|entry| entry["call"].as_u64().expect("a call number"))
            .collect();
        assert_eq!(calls, (1..=160).collect::<Vec<u64>>());
    }

    #[test]
    fn a_model_parameter_is_decoded_as_a_form_field() {
        assert_eq!(model_parameter("model=mock/a"), Some("mock/a".to_owned()));
        assert_eq!(model_parameter("model=mock%2Fa"), Some("mock/a".to_owned()));
        assert_eq!(
            model_parameter("x=1&model=a+b%2Bc&model=z"),
            Some("a b+c".to_owned())
        );
        assert_eq!(model_parameter("model=caf%C3%A9"), Some("café".to_owned()));
        assert_eq!(model_parameter("model=100%"), Some("100%".to_owned()));
        assert_eq!(model_parameter("model=%zz%4"), Some("%zz%4".to_owned()));
        assert_eq!(model_parameter("model="), Some(String::new()));
        assert_eq!(model_parameter("models=x"), None);
        assert_eq!(model_parameter("model"), None);
        assert_eq!(model_parameter(""), None);
    }
}
