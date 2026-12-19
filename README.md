# vocal (working name)

Self-hosted, low-latency voice chat with text chat and images. Rust server, Windows client.

Status: phase 1 in progress. The server accepts QUIC connections with development
authentication and relays voice within channels (T1.4). `vocal-cli` talks through the
microphone and speakers on Windows (T1.9), and sends and records WAV files on Linux and Windows
(T1.8).

## Trying `vocal-cli`

Each pull request's CI run keeps `vocal-cli` for Linux and Windows for 7 days (Actions tab,
artifacts `vocal-cli-linux-x86_64` and `vocal-cli-windows-x86_64`). With a server running
(see below; its log shows the certificate fingerprint):

```bash
export VOCAL_DEV_KEY=the-dev-key-of-the-server
vocal-cli --server vocal.example.org:4433 --name bob --fingerprint <hex> join Voice --output received.wav
vocal-cli --server vocal.example.org:4433 --name alice join 1 --input speech.wav
```

The fingerprint is remembered after the first connection. `--input` takes a 48 kHz WAV file
(mono or stereo); `--output` writes what is heard until Ctrl-C.

On Windows, without `--input` and `--output`, `vocal-cli` uses the default microphone and
speakers. `vocal-cli --list-devices` shows the devices; `join` takes `--input-device` and
`--output-device` (a name or a unique part of it), `--exclusive` for WASAPI exclusive mode,
and `--backend cpal` to bypass WASAPI. `vocal-cli --help` lists the options.

`vocal-cli ... bench` measures the relay with simulated clients (`--help` for the options);
results are in [`docs/phase-1-report.md`](docs/phase-1-report.md).

## Running the server

The server runs as a standalone binary or in Docker (`docker/`): see
[`docs/installation.md`](docs/installation.md). Releases (static Linux binary, `vocal-cli` for
Windows, image on `ghcr.io`) are published from a `v*` tag.

## Development

Local checks (Rust installed with `rustup`; the version is read from `rust-toolchain.toml`):

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

- Instructions for the coding agent: [`AGENTS.md`](AGENTS.md)
- Specifications: [`docs/spec/`](docs/spec/)
- Plan: [`docs/plans/phase-1.md`](docs/plans/phase-1.md), then
  [`roadmap.md`](docs/plans/roadmap.md)

First message to give the agent:

> Read AGENTS.md, then carry out task T1.0 of docs/plans/phase-1.md (repository creation),
> then T1.1 in a pull request.

## License

[AGPL-3.0](LICENSE)
