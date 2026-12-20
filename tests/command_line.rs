//! The command line beyond what the acceptance criteria state: help, the
//! version, a command line that cannot be read, and `--port`.

mod common;

use std::net::{Ipv4Addr, TcpListener};
use std::process::Stdio;

use common::{ConfigFile, Running, get, run, text};

const VALID: &str = "format: mavai-mock-lm/1\nmodels:\n  mock/echo:\n    rules:\n      - answer: { text: \"Hello.\" }\n";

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
        "--help",
        "--version",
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
    assert_eq!(text(&output.stderr), "");
}

#[test]
fn a_command_line_it_cannot_read_exits_2_with_a_message_on_standard_error() {
    let lines: [&[&str]; 8] = [
        &[],
        &["--nonsense"],
        &["--config"],
        &["--config", "a.yaml", "--port", "http"],
        &["--config", "a.yaml", "--port", "0"],
        &["--config", "a.yaml", "--check", "b.yaml"],
        &["--check", "b.yaml", "--ignore-stdin"],
        // There is no option to listen anywhere but on 127.0.0.1.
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
fn a_taken_port_is_an_error_with_a_message_and_no_address() {
    let file = ConfigFile::holding(VALID);
    let holder = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a free port");
    let port = holder.local_addr().expect("an address").port();

    let output = run(&["--config", file.path(), "--port", &port.to_string()]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(text(&output.stdout), "");
    let said = text(&output.stderr);
    assert!(
        said.contains(&format!("cannot listen on 127.0.0.1:{port}")),
        "{said}"
    );
}

#[test]
fn port_asks_for_a_fixed_port() {
    let file = ConfigFile::holding(VALID);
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
        let Some(line) = server.first_line() else {
            let said = server.standard_error();
            assert!(said.contains("cannot listen"), "{said}");
            continue;
        };
        assert_eq!(line, format!("http://127.0.0.1:{port}"));
        assert_eq!(get(port, "/health").status, 200);
        return;
    }
    panic!("no free port could be taken in ten attempts");
}
