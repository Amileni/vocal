# vocal (working name)

Self-hosted, low-latency voice chat with text chat and images. Rust server, Windows client.

Status: phase 1 in progress. The server accepts QUIC connections with development
authentication and relays voice within channels (T1.4). The Opus codec (T1.5) and the jitter
buffer (T1.6) are in place, and the client library connects, reconnects and exchanges voice
packets (T1.7); the audio pipeline and `vocal-cli` come next.

Running the server without Docker: [`config.example.toml`](config.example.toml) and
[`contrib/vocal-server.service`](contrib/vocal-server.service) (installation steps in the file).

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

The server runs as a standalone binary or in Docker.

## License

[AGPL-3.0](LICENSE)
