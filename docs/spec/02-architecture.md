# Architecture

## Repository

```
proto/vocal.proto        control protocol contract
crates/protocol          generated types, frames, voice header (no I/O)
crates/audio             codec, jitter buffer, capture and playback backends
crates/client-core       QUIC connection, session, voice pipeline (no UI)
crates/cli               command-line client (vocal-cli), prototype and tests
crates/server            vocal-server binary
apps/desktop             Tauri 2 application (phase 2)
web/                     Android chat (phase 5), served by the server from web_dir
docker/                  Dockerfile, compose, startup test
contrib/                 systemd service
config.example.toml
```

Dependency direction: `protocol` ← `audio` ← `client-core` ← (`cli`, `apps/desktop`).
`server` depends only on `protocol`.

## Required libraries

| Use | Crate | Major version |
| --- | --- | --- |
| Async | `tokio` | 1 |
| QUIC | `quinn` with `rustls` | 0.11 / 0.23 |
| Protobuf | `prost`, `prost-build`, `protox` (no `protoc`) | 0.14 / 0.10 |
| Self-signed certificate | `rcgen` | 0.14 |
| Opus | `opusic-c` (compiled libopus, needs CMake) | 1.6 |
| Windows audio | `wasapi`, fallback `cpal` (`cfg(windows)` targets only) | 0.28 / 0.18 |
| Lock-free audio queue | `rtrb` | 0.4 |
| Database | `rusqlite` (`bundled` feature) | 0.44 |
| Passwords | `argon2` | 0.6 |
| HTTP (phase 2) | `axum` | 0.8 |
| Noise suppression (phase 2) | `nnnoiseless` | 0.5 |
| UI (phase 2) | `tauri` 2 (not the 3 alpha), React + TypeScript interface | 2 |
| Logs | `tracing` | 0.1 |

Changing a required library needs an entry in `docs/decisions.md` and the owner's approval.

## Server

- One tokio task per connection. Shared state (sessions, channels) sits behind a short lock,
  never held during I/O. The voice relay reads an immutable copy of the recipient list.
- SQLite in WAL mode, accessed by a dedicated thread that receives commands over a channel.
- Clean shutdown on SIGTERM.

## Running without Docker

- `vocal-server --config <path>`; `config.toml` in the current directory by default.
- Relative paths (`data_dir`, certificates, `web_dir`) start from the configuration file's
  directory. No hard-coded `/data` path.
- Linux x86_64 is supported; Windows is only used for development and tests.

## Server configuration (example used in Docker)

```toml
data_dir = "/data"
quic_listen = "0.0.0.0:4433"
http_listen = "0.0.0.0:8080"        # phase 2; port not forwarded on the router
public_url = "https://vocal.example.org"
tls_cert = ""                        # empty: self-signed certificate created in data_dir
tls_key = ""
dev_key = ""                         # phase 1 only, removed in phase 2
download_url = ""                    # phase 2: releases page
max_upload_mib = 25                  # phase 3
storage_quota_gib = 10               # phase 3
web_dir = ""                         # phase 5: PWA files
```

An unknown key makes startup fail.
