# Contributing to mavai-mock-lm

Thank you for your interest in contributing. This document says how to submit a contribution, what the project will and will not take, and the legal terms that apply.

## Licence

mavai-mock-lm is licensed under the [Apache License, Version 2.0](LICENSE). All contributions are accepted under the same licence.

## Developer Certificate of Origin

All contributions are subject to the [Developer Certificate of Origin](https://developercertificate.org/). By signing off your commits, you certify that you wrote the contribution or otherwise have the right to submit it under the project's licence. No separate contributor agreement is required.

Add a `Signed-off-by` line to every commit message, most easily with the `-s` flag:

```console
$ git commit -s -m "Your commit message"
```

The name and email must match your git identity. To sign off a series of existing commits before pushing, use `git rebase --signoff <base-branch>`. A pull request with an unsigned commit fails an automated check.

## What the project takes

The server's scope is closed on purpose: a small server with few dependencies is one that stays patched and stays the same. [docs/SERVER.md](docs/SERVER.md#scope) lists what is out.

- **Welcome:** defect reports and fixes, tests, clearer documents and error messages, and examples.
- **Please open an issue first** for a new option, endpoint, condition, fault action or dependency. Most will be declined; one that is taken changes the specification before it changes the code.
- **The format does not change within a version.** What a `mavai-mock-lm/1` file means, the seeded choice included, is fixed. A change to it needs a new format identifier.
- **The files under `vendor/mavai-R/` are copies of a release** and are never edited here. A fault in the schema is reported to its own repository.

## Reporting issues

Please use [GitHub Issues](https://github.com/mavai-org/mavai-mock-lm/issues). A configuration file and the request that shows the fault are the most useful things to include.

## Pull requests

- Create a topic branch from `main`, and keep one logical change per pull request.
- Sign off every commit (see above).
- Add or change a test with every change of behaviour. Integration tests are under `tests/`; every example file under `docs/examples/`, and every complete file shown in a document, is checked by `tests/documents.rs`.
- Run the checks below before opening the pull request. Continuous integration runs them on Linux, macOS and Windows.

```console
$ cargo fmt --all -- --check
$ cargo clippy --all-targets --locked -- -D warnings
$ cargo test --locked
$ scripts/check-publication-hygiene.sh
```

The minimum supported Rust version is 1.85. `unsafe` code is forbidden, and a lint is fixed, not suppressed.
