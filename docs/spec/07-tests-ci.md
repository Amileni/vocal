# Tests and CI

## Test levels

| Level | Content | Where |
| --- | --- | --- |
| Unit | protocol, jitter, permissions, codec | CI, Linux and Windows |
| Integration | real server on `127.0.0.1`, several clients, file-based audio | CI |
| Robustness | simulated loss, reordering, jitter and clock drift (fixed seed) | CI |
| Performance | relay with 10 clients of which 3 speak, then 100 streams | manual, result recorded |
| Hardware | microphone, headset, mouth-to-ear latency | manual, `docs/manual-tests.md` |

Tests depend neither on the Internet nor on an audio device. No fixed wait (`sleep`) for
synchronization: wait for an event with a timeout.

## Mouth-to-ear latency

A click played near the microphone of computer A; record on a single device both the direct
click and its output in computer B's headset; measure the gap over 10 trials; record the
median, the hardware, the profile and the audio mode.

## Workspace tooling (created by task T1.1)

- `rust-toolchain.toml`: latest stable version at the time of T1.1 (1.97 at least), with
  `rustfmt` and `clippy`. `Cargo.lock` is committed, `resolver = "3"`, edition 2024.
- Workspace lints: `unsafe_code = "deny"`, `clippy::unwrap_used` and `expect_used` as
  warnings, allowed in tests (`clippy.toml`).
- `deny.toml`: Linux and Windows targets; licenses MIT, Apache-2.0 (with or without the LLVM
  exception), BSD-2-Clause, BSD-3-Clause, ISC, Unicode-3.0, Zlib, CC0-1.0, MPL-2.0 (from T2.8,
  for Tauri's dependencies); yanked crates
  denied; sources outside crates.io denied.
- `.gitignore`: `target/`, `data/`, `.env*`, `*.pem`, `*.key`, `*.crt`, `*.db*`, `config.toml`.

## GitHub Actions

Common rules: GitHub-hosted `ubuntu-latest` and `windows-latest` runners;
`permissions: contents: read` at workflow level, widened job by job; `timeout-minutes: 30`;
Rust installed with `rustup toolchain install` (reads `rust-toolchain.toml`).

Versions checked on December 14, 2026, to pin as is (Dependabot will update them):

| Action | Version | SHA |
| --- | --- | --- |
| `actions/checkout` | v7.0.1 | `3d3c42e5aac5ba805825da76410c181273ba90b1` |
| `actions/upload-artifact` | v7.0.2 | `cf430e030ddbb5b0abf93d22962f4752f3646cd9` |
| `actions/download-artifact` | v8.0.2 | `9000827ccba6bdab643e8b6fd33ac0654aef8333` |
| `actions/setup-node` (from T2.8) | v7.2.0 | `8fccf151e3ba8038c300f83b40c8fd1e94f9c5ce` |
| `Swatinem/rust-cache` | v2.9.3 | `d1527c8f67ef9af357290475d4af4b0fab8f12e0` |
| `EmbarkStudios/cargo-deny-action` | v2.1.5 | `bb119f768ea239e765aeaef5769558d4f21213aa` |
| `docker/setup-buildx-action` | v4.4.1 | `f87e5991a6d7451dcb8d9637bfbc97413f497069` |
| `docker/login-action` | v4.8.0 | `8aa5831fb8d48d8f76594c7ddde61ae58019f550` |
| `docker/metadata-action` | v6.2.0 | `dc802804100637a589fabce1cb79ff13a1411302` |
| `docker/build-push-action` | v7.4.0 | `c3c9e263c25d99ce0380d002d59b67737d91b0dc` |

### `ci.yml`

Triggers: `pull_request`, `push` on `main`. `concurrency` per ref with cancellation.

| Job | Content | Runs if |
| --- | --- | --- |
| `changes` | lists the changed parts with `git diff --name-only` | always |
| `check` (Linux and Windows matrix, `fail-fast: false`) | `cargo fmt --all --check` (Linux), `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked` | Rust code, `proto/` |
| `deny` | `cargo-deny-action` | `Cargo.*`, `deny.toml` |
| `image` (from T1.10) | builds the image without publishing it, then `docker/smoke.sh` | server, `docker/` |
| `desktop` (from T2.8, Linux and Windows) | in `apps/desktop`: `npm ci`, lint, type check, Vitest, build; npm licenses (Linux) of the shipped packages against the `deny.toml` list without MPL-2.0 and the LLVM exception | `apps/desktop/` |
| `web` (phase 5) | `npm ci`, lint, type check, tests, build | `web/`, `proto/` |

A change under `.github/` reruns everything. Filtering is done with `if:` on the jobs, not with
`paths:` on the workflow: a skipped job does not block the PR.

Clippy also runs on Windows, otherwise `cfg(windows)` code is never analyzed. From T1.8 on, the
Windows job publishes `vocal-cli.exe` as an artifact (7 days) for manual tests.

### `release.yml` (T1.10, T2.10)

Trigger: `v*` tag, pushed by the owner. A single version for the whole repository.

1. `server`: static Linux binary (`x86_64-unknown-linux-musl`), artifact.
2. `windows`: `vocal-cli.exe` and the application installer (Tauri, NSIS, per user, without
   administrator rights, WebView2 bootstrapper), renamed `vocal-setup-x86_64-windows.exe`.
   The build never sees the signing key; a separate step signs the installer for the
   updater (`tauri signer sign`, `.sig` file) with the `TAURI_SIGNING_PRIVATE_KEY` and
   `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` secrets (provided by the owner). A missing key fails
   the release on the owner's repository; a fork publishes the installer without update files.
3. `image` (`packages: write`): image published to `ghcr.io/<owner>/<repository>` with
   `GITHUB_TOKEN`.
4. `publish` (`contents: write`, after 1 to 3): `latest.json` for the updater when the
   installer was signed, files and `SHA256SUMS`, then `gh release create` with generated
   notes. A `vX.Y.Z` tag makes a normal release (D10): the updater reads
   `releases/latest/download/latest.json`, which skips pre-releases. A tag with a
   pre-release part (`vX.Y.Z-rc.N`, the same version in `Cargo.toml`) makes a GitHub
   pre-release, for testing by hand: the updater never offers it, and its image gets only its
   full version as tag (no `latest`, no `X.Y`).

The CI `desktop` job also builds the installer on Windows, unsigned, as a 7-day artifact.

### `dependabot.yml` and PR template

Weekly grouped updates for `cargo` and `github-actions` (`npm` in phase 2). The PR template
asks for: task id, summary, checked criteria, remaining manual tests, new dependencies.

## Repository settings (done by the owner, not by the agent)

- Protect `main`: PR required, `check` and `deny` jobs required.
- Workflow token read-only by default.
- Approval required for workflows coming from a fork.
- Enable secret scanning with push protection.
