//! The command line of the binary: what it prints where, its exit
//! statuses, and when it stops.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};

const BINARY: &str = env!("CARGO_BIN_EXE_mavai-mock-lm");

const VALID: &str = "format: mavai-mock-lm/1\nmodels:\n  mock/echo:\n    rules:\n      - answer: { text: \"Hello.\" }\n";
const INVALID: &str = "format: mavai-mock-lm/1\nmodels:\n  mock/echo:\n    rules:\n      - answer: { text: \"Hello.\", json: {} }\n";

/// A configuration file in a directory of its own, removed when dropped.
struct File {
    directory: PathBuf,
    path: PathBuf,
}

impl File {
    fn holding(name: &str, text: &str) -> Self {
        let directory = std::env::temp_dir().join(format!(
            "mavai-mock-lm-command-line-{}-{name}",
            std::process::id()
        ));
        std::fs::create_dir_all(&directory).expect("a directory for the test's file");
        let path = directory.join("mock.yaml");
        std::fs::write(&path, text).expect("the test's file is written");
        Self { directory, path }
    }

    fn path(&self) -> &str {
        self.path.to_str().expect("the path is text")
    }
}

impl Drop for File {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

/// Runs the binary to its end with no standard input.
fn run(arguments: &[&str]) -> Output {
    Command::new(BINARY)
        .args(arguments)
        .stdin(Stdio::null())
        .output()
        .expect("the binary runs")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).expect("the output is UTF-8")
}

/// A started server, killed when dropped if it is still running.
struct Running {
    child: Child,
    output: BufReader<ChildStdout>,
}

impl Running {
    fn start(arguments: &[&str], input: Stdio) -> Self {
        let mut child = Command::new(BINARY)
            .args(arguments)
            .stdin(input)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the binary starts");
        let output = BufReader::new(child.stdout.take().expect("standard output is piped"));
        Self { child, output }
    }

    /// The first line of standard output, without its line ending.
    fn first_line(&mut self) -> String {
        let mut line = String::new();
        self.output
            .read_line(&mut line)
            .expect("standard output is read");
        assert!(line.ends_with('\n'), "the address line is ended: {line:?}");
        line.trim_end_matches(['\r', '\n']).to_owned()
    }

    /// The exit status, if the process ends within ten seconds.
    fn exit_status(&mut self) -> Option<ExitStatus> {
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(10) {
            if let Some(status) = self.child.try_wait().expect("the process is polled") {
                return Some(status);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }

    fn is_running(&mut self) -> bool {
        self.child
            .try_wait()
            .expect("the process is polled")
            .is_none()
    }

    fn standard_error(&mut self) -> String {
        let mut said = String::new();
        self.child
            .stderr
            .take()
            .expect("standard error is piped")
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

/// The port of an address line, after checking the line's form.
fn port_of(address: &str) -> u16 {
    address
        .strip_prefix("http://127.0.0.1:")
        .and_then(|port| port.parse().ok())
        .unwrap_or_else(|| panic!("not an address line: {address:?}"))
}

/// The response to `GET /health`, whole.
fn health(port: u16) -> String {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).expect("the server accepts");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("a read timeout");
    stream
        .write_all(b"GET /health HTTP/1.1\r\nHost: mock\r\nConnection: close\r\n\r\n")
        .expect("the request is written");
    let mut response = String::new();
    stream
        .read_to_string(&mut response)
        .expect("the response is read");
    response
}

#[test]
fn help_prints_the_usage_on_standard_output_and_exits_zero() {
    let output = run(&["--help"]);
    assert!(output.status.success());
    let usage = text(&output.stdout);
    for option in [
        "--config <file>",
        "--port <n>",
        "--ignore-stdin",
        "--check <file>",
    ] {
        assert!(usage.contains(option), "{option}");
    }
    assert_eq!(text(&output.stderr), "");
}

#[test]
fn version_prints_the_name_and_the_crates_version() {
    let output = run(&["--version"]);
    assert!(output.status.success());
    assert_eq!(
        text(&output.stdout),
        format!("mavai-mock-lm {}\n", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn a_command_line_it_cannot_read_exits_2_with_a_message_on_standard_error() {
    let lines: [&[&str]; 6] = [
        &[],
        &["--nonsense"],
        &["--config"],
        &["--config", "a.yaml", "--port", "http"],
        &["--config", "a.yaml", "--check", "b.yaml"],
        &["--config", "a.yaml", "--host", "0.0.0.0"],
    ];
    for arguments in lines {
        let output = run(arguments);
        assert_eq!(output.status.code(), Some(2), "{arguments:?}");
        assert_eq!(text(&output.stdout), "", "{arguments:?}");
        let said = text(&output.stderr);
        assert!(said.starts_with("mavai-mock-lm: "), "{arguments:?}: {said}");
        assert!(said.contains("--help"), "{arguments:?}: {said}");
    }
}

#[test]
fn check_says_nothing_about_a_valid_file_and_exits_zero() {
    let file = File::holding("check-valid", VALID);
    let output = run(&["--check", file.path()]);
    assert!(output.status.success());
    assert_eq!(text(&output.stdout), "");
    assert_eq!(text(&output.stderr), "");
}

#[test]
fn check_names_the_file_and_the_place_of_the_first_fault_and_exits_1() {
    let file = File::holding("check-invalid", INVALID);
    let output = run(&["--check", file.path()]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(text(&output.stdout), "");
    let said = text(&output.stderr);
    assert!(said.contains(file.path()), "{said}");
    assert!(
        said.contains(r#"models["mock/echo"].rules[0].answer"#),
        "{said}"
    );
    assert_eq!(said.lines().count(), 1, "one fault, one line: {said}");
}

#[test]
fn a_file_that_cannot_be_read_is_reported_and_exits_1() {
    let file = File::holding("missing", VALID);
    let missing = format!("{}.absent", file.path());
    for arguments in [["--check", &missing], ["--config", &missing]] {
        let output = run(&arguments);
        assert_eq!(output.status.code(), Some(1), "{arguments:?}");
        assert_eq!(text(&output.stdout), "", "{arguments:?}");
        let said = text(&output.stderr);
        assert!(said.contains("cannot read"), "{said}");
        assert!(said.contains(&missing), "{said}");
    }
}

#[test]
fn an_invalid_file_stops_the_server_before_it_prints_an_address() {
    let file = File::holding("serve-invalid", INVALID);
    let output = run(&["--config", file.path(), "--ignore-stdin"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(text(&output.stdout), "");
    let said = text(&output.stderr);
    assert!(
        said.contains(r#"models["mock/echo"].rules[0].answer"#),
        "{said}"
    );
}

#[test]
fn the_first_line_of_standard_output_is_the_address_and_the_server_answers_there() {
    let file = File::holding("serve", VALID);
    let mut server = Running::start(&["--config", file.path()], Stdio::piped());
    let address = server.first_line();
    let port = port_of(&address);
    assert_eq!(address, format!("http://127.0.0.1:{port}"));
    let response = health(port);
    assert!(response.starts_with("HTTP/1.1 200 "), "{response}");
    assert!(response.ends_with(r#"{"status":"ok"}"#), "{response}");
}

#[test]
fn the_server_stops_with_status_zero_when_its_standard_input_closes() {
    let file = File::holding("stdin-closes", VALID);
    let mut server = Running::start(&["--config", file.path()], Stdio::piped());
    let port = port_of(&server.first_line());
    let mut input = server.child.stdin.take().expect("standard input is piped");

    // What is written to it does not stop the server; closing it does.
    input.write_all(b"still here\n").expect("written");
    input.flush().expect("flushed");
    std::thread::sleep(Duration::from_millis(200));
    assert!(server.is_running());
    assert!(health(port).starts_with("HTTP/1.1 200 "));

    drop(input);
    let status = server
        .exit_status()
        .expect("the server stops once standard input closes");
    assert!(status.success(), "{status}");
    assert_eq!(server.standard_error(), "");
    assert!(
        TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err(),
        "the port is released"
    );
}

#[test]
fn with_no_standard_input_the_server_stops_at_once_unless_told_to_ignore_it() {
    let file = File::holding("stdin-null", VALID);

    let mut stopping = Running::start(&["--config", file.path()], Stdio::null());
    port_of(&stopping.first_line());
    let status = stopping.exit_status().expect("the server stops");
    assert!(status.success(), "{status}");

    let mut staying = Running::start(&["--config", file.path(), "--ignore-stdin"], Stdio::null());
    let port = port_of(&staying.first_line());
    std::thread::sleep(Duration::from_millis(300));
    assert!(staying.is_running());
    assert!(health(port).starts_with("HTTP/1.1 200 "));
}

#[test]
fn port_asks_for_a_fixed_port_and_a_taken_one_is_an_error() {
    let file = File::holding("port", VALID);
    let holder = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a free port");
    let port = holder.local_addr().expect("an address").port();
    let asked = port.to_string();

    let output = run(&["--config", file.path(), "--port", &asked]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(text(&output.stdout), "");
    let said = text(&output.stderr);
    assert!(
        said.contains(&format!("cannot listen on 127.0.0.1:{port}")),
        "{said}"
    );

    drop(holder);

    // A port just released can be handed to another process before the
    // server asks for it, so a free one is looked for more than once.
    for _attempt in 0..10 {
        let free = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a free port");
        let port = free.local_addr().expect("an address").port();
        drop(free);
        let asked = port.to_string();
        let mut server = Running::start(
            &["--config", file.path(), "--port", &asked, "--ignore-stdin"],
            Stdio::null(),
        );
        let mut line = String::new();
        server
            .output
            .read_line(&mut line)
            .expect("standard output is read");
        if line.is_empty() {
            let said = server.standard_error();
            assert!(said.contains("cannot listen"), "{said}");
            continue;
        }
        assert_eq!(line, format!("http://127.0.0.1:{port}\n"));
        assert!(health(port).starts_with("HTTP/1.1 200 "));
        return;
    }
    panic!("no free port could be taken in ten attempts");
}
