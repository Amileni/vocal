# Instructions for the coding agent

This repository builds a self-hosted voice chat in Rust: a Linux server, a Windows application,
then text chat on Android. Working name: `vocal`. Everything lives in this single repository. The
server runs as a standalone binary on Linux **and** in Docker.

## Read before coding

1. `docs/spec/01-product.md`: what to build, and what not to build.
2. `docs/spec/02-architecture.md`: crates, allowed dependencies, interfaces.
3. The spec of the area you touch: `03-protocol`, `04-audio`, `05-data-permissions`,
   `06-security`, `07-tests-ci`.
4. `docs/plans/`: the task to carry out.

On conflict: `proto/vocal.proto` and `docs/spec/` take precedence over the plans.

## Method

- One task = one branch `task/<id>-<topic>` = one pull request.
- Test first: write the test, watch it fail, implement, watch it pass.
- Do not start a task whose dependencies are not merged.
- Before each phase from phase 2 on, write `docs/plans/phase-N.md` in the same format as
  phase 1, open it as a PR and wait for the owner's approval.
- Ambiguity: pick the simplest option, record it in `docs/decisions.md`
  (date, question, choice, reason) and point it out in the PR.

## Before any pull request

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

Done = these three commands pass, CI is green on Linux and Windows, the task's criteria are
checked, the docs are up to date.

## Code rules

- `unsafe` is forbidden, except in the WASAPI module, with a `// SAFETY:` comment per block.
- No `unwrap`/`expect` outside tests and `main` initialization.
- Errors: `thiserror` in libraries, `anyhow` in binaries.
- No allocation, no blocking lock and no logging in audio callbacks.
- Everything is in English: code, comments, commits, pull requests, user interface text and
  documentation.
- Commits follow Conventional Commits (`feat:`, `fix:`, `test:`, `docs:`, `ci:`).
- Every new dependency is justified in the PR and passes `cargo deny check`.
- Do not copy code from another project (Mumble, Mumcord, etc.).

## License

AGPL-3.0-only. Every dependency must be compatible (list in `07-tests-ci.md`).

## Public repository: forbidden

- No secret, token, key, certificate or `.env` file in the repository or in CI logs.
- No real domain name, IP address or personal data. Use `vocal.example.org` and the
  documentation addresses (`192.0.2.0/24`).
- No self-hosted runner, no `pull_request_target`.
- Third-party actions pinned by commit SHA.
- Never publish a release, push a tag or change the repository settings: that is the owner's
  job. Only exception: creating the repository (task T1.0).

## Honesty about tests

CI has no microphone and no speakers. Anything that needs hardware goes into
`docs/manual-tests.md` with its procedure and the status "to do". Never report a test that was
not run as passed.
