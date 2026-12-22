//! The `mavai-mock-lm` command: start the server, or check a file.
//!
//! The first line of standard output is the server's address and nothing
//! else, written once the port is bound; build tools read it. Everything
//! else the command says goes to standard error.

use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use mavai_mock_lm::{Config, Server};

const USAGE: &str = "\
A mock language-model server.

Usage:
  mavai-mock-lm --config <file> [--port <n>] [--ignore-stdin]
  mavai-mock-lm --check <file>

Options:
  --config <file>   Start the server with this configuration file.
  --port <n>        Listen on this port (1 to 65535) and not on a free one.
  --ignore-stdin    Keep running when standard input closes.
  --check <file>    Validate a configuration file and open no port.
  --help            Print this help.
  --version         Print the version.

The server listens on 127.0.0.1 only. The first line of its standard
output is its address, http://127.0.0.1:<port>. It stops on a termination
signal and, unless --ignore-stdin is given, when its standard input
closes.

--check prints the first fault it finds, or nothing, and exits with a
non-zero or a zero status.
";

/// The exit status for a file that is refused or a server that cannot
/// start.
const FAILED: u8 = 1;
/// The exit status for a command line that cannot be understood.
const MISUSED: u8 = 2;

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
enum Command {
    Serve {
        config: PathBuf,
        port: Option<u16>,
        ignore_stdin: bool,
    },
    Check(PathBuf),
    Help,
    Version,
}

/// Reads the arguments after the program's name.
fn parse(arguments: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let arguments: Vec<OsString> = arguments.into_iter().collect();
    let asked = |option: &str| arguments.iter().any(|argument| argument == option);
    if asked("--help") {
        return Ok(Command::Help);
    }
    if asked("--version") {
        return Ok(Command::Version);
    }

    let mut config = None;
    let mut check = None;
    let mut port = None;
    let mut ignore_stdin = false;
    let mut rest = arguments.into_iter();
    while let Some(argument) = rest.next() {
        let Some(option) = argument.to_str() else {
            return Err(format!("unknown argument {}", argument.to_string_lossy()));
        };
        let mut value = |slot: &mut Option<OsString>| {
            if slot.is_some() {
                return Err(format!("{option} is given twice"));
            }
            *slot = Some(
                rest.next()
                    .ok_or_else(|| format!("{option} needs a value"))?,
            );
            Ok(())
        };
        match option {
            "--config" => value(&mut config)?,
            "--check" => value(&mut check)?,
            "--port" => value(&mut port)?,
            "--ignore-stdin" => ignore_stdin = true,
            _ => return Err(format!("unknown argument {option}")),
        }
    }

    let port = port.map(|text| port_number(&text)).transpose()?;
    match (config, check) {
        (Some(_), Some(_)) => Err("--config and --check cannot be given together".to_owned()),
        (None, None) => Err("one of --config <file> and --check <file> is needed".to_owned()),
        (None, Some(_)) if port.is_some() || ignore_stdin => {
            Err("--check takes a file and no other option".to_owned())
        }
        (None, Some(file)) => Ok(Command::Check(file.into())),
        (Some(file), None) => Ok(Command::Serve {
            config: file.into(),
            port,
            ignore_stdin,
        }),
    }
}

fn port_number(text: &OsString) -> Result<u16, String> {
    text.to_str()
        .and_then(|text| text.parse::<u16>().ok())
        .filter(|port| *port != 0)
        .ok_or_else(|| {
            format!(
                "--port needs a number from 1 to 65535, not {}",
                text.to_string_lossy()
            )
        })
}

/// Reads and validates a configuration file. The message of a fault
/// begins with the file's name, then the place in it.
fn load(file: &Path) -> Result<Config, String> {
    let text = std::fs::read_to_string(file)
        .map_err(|error| format!("cannot read {}: {error}", file.display()))?;
    Config::from_text(&text).map_err(|error| format!("{}: {error}", file.display()))
}

/// Writes a line to standard error. If that fails there is nowhere left
/// to say so.
fn complain(message: &str) {
    let _ = writeln!(io::stderr().lock(), "mavai-mock-lm: {message}");
}

fn say(text: &str) -> io::Result<()> {
    let mut output = io::stdout().lock();
    output.write_all(text.as_bytes())?;
    output.flush()
}

fn serve(file: &Path, port: Option<u16>, ignore_stdin: bool) -> Result<(), String> {
    let config = load(file)?;
    let server = Server::start_on_port(config, port.unwrap_or(0)).map_err(|error| {
        port.map_or_else(
            || format!("cannot listen on 127.0.0.1: {error}"),
            |port| format!("cannot listen on 127.0.0.1:{port}: {error}"),
        )
    })?;
    say(&format!("{}\n", server.url()))
        .map_err(|error| format!("cannot write the address to standard output: {error}"))?;
    if ignore_stdin {
        loop {
            // Until a termination signal ends the process.
            std::thread::park();
        }
    }
    wait_for_standard_input_to_close();
    drop(server);
    Ok(())
}

/// Returns when standard input is at its end or cannot be read. What
/// arrives on it meanwhile is read and dropped.
fn wait_for_standard_input_to_close() {
    let mut input = io::stdin().lock();
    let mut buffer = [0_u8; 1024];
    loop {
        match input.read(&mut buffer) {
            Ok(0) => return,
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
}

fn main() -> ExitCode {
    let command = match parse(std::env::args_os().skip(1)) {
        Ok(command) => command,
        Err(message) => {
            complain(&format!(
                "{message}\nRun `mavai-mock-lm --help` for the options."
            ));
            return ExitCode::from(MISUSED);
        }
    };
    let done = match command {
        Command::Help => say(USAGE).map_err(|error| error.to_string()),
        Command::Version => say(concat!("mavai-mock-lm ", env!("CARGO_PKG_VERSION"), "\n"))
            .map_err(|error| error.to_string()),
        Command::Check(file) => load(&file).map(drop),
        Command::Serve {
            config,
            port,
            ignore_stdin,
        } => serve(&config, port, ignore_stdin),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            complain(&message);
            ExitCode::from(FAILED)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(arguments: &[&str]) -> Result<Command, String> {
        parse(arguments.iter().map(OsString::from))
    }

    fn refused(arguments: &[&str]) -> String {
        parsed(arguments).expect_err("the command line is refused")
    }

    #[test]
    fn config_starts_the_server_on_a_free_port_watching_standard_input() {
        assert_eq!(
            parsed(&["--config", "mock.yaml"]),
            Ok(Command::Serve {
                config: PathBuf::from("mock.yaml"),
                port: None,
                ignore_stdin: false,
            })
        );
    }

    #[test]
    fn port_and_ignore_stdin_are_read_in_any_order() {
        let expected = Ok(Command::Serve {
            config: PathBuf::from("dir/mock.yaml"),
            port: Some(8089),
            ignore_stdin: true,
        });
        assert_eq!(
            parsed(&[
                "--config",
                "dir/mock.yaml",
                "--port",
                "8089",
                "--ignore-stdin"
            ]),
            expected
        );
        assert_eq!(
            parsed(&[
                "--ignore-stdin",
                "--port",
                "8089",
                "--config",
                "dir/mock.yaml"
            ]),
            expected
        );
    }

    #[test]
    fn check_takes_the_file_itself() {
        assert_eq!(
            parsed(&["--check", "mock.yaml"]),
            Ok(Command::Check(PathBuf::from("mock.yaml")))
        );
        // A file may be named like an option.
        assert_eq!(
            parsed(&["--check", "--config"]),
            Ok(Command::Check(PathBuf::from("--config")))
        );
    }

    #[test]
    fn help_and_version_win_over_everything_else() {
        assert_eq!(parsed(&["--help"]), Ok(Command::Help));
        assert_eq!(parsed(&["--version"]), Ok(Command::Version));
        assert_eq!(
            parsed(&["--config", "x", "--nonsense", "--help"]),
            Ok(Command::Help)
        );
        assert_eq!(parsed(&["--version", "--help"]), Ok(Command::Help));
    }

    #[test]
    fn a_command_line_with_neither_config_nor_check_is_refused() {
        assert!(refused(&[]).contains("--config <file>"));
        assert!(refused(&["--port", "8089"]).contains("--check <file>"));
        assert!(refused(&["--ignore-stdin"]).contains("is needed"));
    }

    #[test]
    fn config_and_check_together_are_refused_and_check_takes_no_other_option() {
        assert!(refused(&["--config", "a", "--check", "b"]).contains("together"));
        assert!(refused(&["--check", "b", "--port", "8089"]).contains("no other option"));
        assert!(refused(&["--check", "b", "--ignore-stdin"]).contains("no other option"));
    }

    #[test]
    fn an_option_without_its_value_or_given_twice_is_refused() {
        assert_eq!(refused(&["--config"]), "--config needs a value");
        assert_eq!(refused(&["--check"]), "--check needs a value");
        assert_eq!(
            refused(&["--config", "a", "--port"]),
            "--port needs a value"
        );
        assert_eq!(
            refused(&["--config", "a", "--config", "b"]),
            "--config is given twice"
        );
        assert_eq!(
            refused(&["--config", "a", "--port", "1", "--port", "2"]),
            "--port is given twice"
        );
    }

    #[test]
    fn a_port_is_a_number_from_1_to_65535() {
        let port = |text: &str| parsed(&["--config", "a", "--port", text]);
        assert!(matches!(
            port("1"),
            Ok(Command::Serve { port: Some(1), .. })
        ));
        assert!(matches!(
            port("65535"),
            Ok(Command::Serve {
                port: Some(65535),
                ..
            })
        ));
        for text in ["0", "65536", "-1", "http", "80.0", "", " 80"] {
            let message = port(text).expect_err("not a port");
            assert!(message.contains("1 to 65535"), "{text}: {message}");
        }
    }

    #[test]
    fn an_unknown_argument_is_refused_by_name() {
        assert_eq!(refused(&["--host", "0.0.0.0"]), "unknown argument --host");
        assert_eq!(
            refused(&["--config", "a", "extra"]),
            "unknown argument extra"
        );
        assert_eq!(refused(&["-h"]), "unknown argument -h");
        assert_eq!(refused(&["--config=a"]), "unknown argument --config=a");
    }

    #[test]
    fn the_usage_names_every_option() {
        for option in [
            "--config <file>",
            "--port <n>",
            "--ignore-stdin",
            "--check <file>",
            "--help",
            "--version",
        ] {
            assert!(USAGE.contains(option), "{option}");
        }
        assert!(USAGE.contains("http://127.0.0.1:<port>"));
    }
}
