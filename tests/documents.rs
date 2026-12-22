//! The documents' examples are true: every file under `docs/examples/` is
//! a valid configuration, every complete file shown in a document is one
//! too, and the README's first example does what the README says.

mod common;

use std::path::{Path, PathBuf};

use common::{chat, run, text};
use mavai_mock_lm::{Config, Server};
use serde_json::Value;

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

/// The documents a reader is sent to.
const DOCUMENTS: [&str; 4] = [
    "README.md",
    "CONTRIBUTING.md",
    "docs/CONFIGURATION.md",
    "docs/SERVER.md",
];

fn read(relative: &str) -> String {
    let path = Path::new(ROOT).join(relative);
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn example_files() -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(Path::new(ROOT).join("docs/examples"))
        .expect("the examples directory")
        .map(|entry| entry.expect("a directory entry").path())
        .collect();
    files.sort();
    files
}

/// The fenced blocks of a document in this language, each without its
/// fences.
fn blocks(document: &str, language: &str) -> Vec<String> {
    let opening = format!("```{language}");
    let mut found = Vec::new();
    let mut lines = document.lines();
    while let Some(line) = lines.next() {
        if line.trim() == opening {
            let block: Vec<&str> = lines
                .by_ref()
                .take_while(|line| line.trim() != "```")
                .collect();
            found.push(block.join("\n") + "\n");
        }
    }
    found
}

#[test]
fn every_example_file_passes_the_check() {
    let files = example_files();
    assert!(files.len() >= 4, "{files:?}");
    for file in files {
        assert_eq!(
            file.extension().and_then(|extension| extension.to_str()),
            Some("yaml"),
            "{}",
            file.display()
        );
        let path = file.to_str().expect("the path is text");
        let checked = run(&["--check", path]);
        assert!(checked.status.success(), "{}", text(&checked.stderr));
        assert_eq!(text(&checked.stdout), "", "{path}");
        assert_eq!(text(&checked.stderr), "", "{path}");
    }
}

#[test]
fn every_example_file_is_linked_from_a_document() {
    let documents: String = DOCUMENTS.iter().map(|document| read(document)).collect();
    for file in example_files() {
        let name = file
            .file_name()
            .and_then(|name| name.to_str())
            .expect("a file name");
        assert!(
            documents.contains(&format!("examples/{name}")),
            "no document links {name}"
        );
    }
}

#[test]
fn every_complete_file_shown_in_a_document_is_valid() {
    let mut checked = 0;
    for document in DOCUMENTS {
        for block in blocks(&read(document), "yaml") {
            // A block that is a whole file, not a fragment of one.
            if !block.lines().any(|line| line.starts_with("format:")) {
                continue;
            }
            if let Err(error) = Config::from_text(&block) {
                panic!("{document}: {error}\n{block}");
            }
            checked += 1;
        }
    }
    assert!(
        checked >= 6,
        "{checked} complete files found in the documents"
    );
}

#[test]
fn no_document_shows_a_fragment_that_escapes_the_check() {
    for document in DOCUMENTS {
        for block in blocks(&read(document), "yaml") {
            assert!(
                block.lines().any(|line| line.starts_with("format:")),
                "{document} shows YAML that is not a whole file:\n{block}"
            );
        }
    }
}

#[test]
fn the_readme_shows_the_first_example_and_the_answer_it_gets() {
    let readme = read("README.md");
    let shown = blocks(&readme, "yaml");
    // blocks() joins lines with LF even when Git checks files out with CRLF.
    let example = read("docs/examples/echo.yaml").replace("\r\n", "\n");
    assert_eq!(
        shown.first().map(String::as_str),
        Some(example.as_str()),
        "the README's first file is docs/examples/echo.yaml"
    );

    let config =
        Config::from_path(Path::new(ROOT).join("docs/examples/echo.yaml")).expect("a valid file");
    let server = Server::start(config).expect("the server starts");
    let answer = chat(server.address().port(), "mock/echo", "Hi there, you");

    // The answer the README and the server's document show for it.
    for document in ["README.md", "docs/SERVER.md"] {
        let expected = blocks(&read(document), "json")
            .into_iter()
            .map(|block| serde_json::from_str::<Value>(&block))
            .find_map(Result::ok)
            .unwrap_or_else(|| panic!("{document} shows no JSON answer"));
        assert_eq!(answer.json(), expected, "{document}");
    }
}

#[test]
fn the_documents_show_the_options_the_binary_has() {
    let help = text(&run(&["--help"]).stdout);
    let server = read("docs/SERVER.md");
    for option in [
        "--config",
        "--port",
        "--ignore-stdin",
        "--check",
        "--help",
        "--version",
    ] {
        assert!(help.contains(option), "the help lacks {option}");
        assert!(server.contains(option), "docs/SERVER.md lacks {option}");
    }
}
