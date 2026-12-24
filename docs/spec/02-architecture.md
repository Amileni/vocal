# Architecture

## Repository

```
proto/vocal.proto        control protocol contract
crates/protocol          generated types, frames, voice header, transfer pacing (no I/O)
crates/audio             codec, jitter buffer, capture and playback backends
crates/e2e               end-to-end encryption (phase 3): identity, chat password,
                         MLS groups, content encryption, attachment images,
                         encrypted local store (no I/O besides the local store file)
crates/client-core       QUIC connection, session, voice pipeline, chat (no UI)
crates/cli               command-line client (vocal-cli), prototype and tests
crates/server            vocal-server binary
apps/desktop             Tauri 2 application (phase 2)
web/                     Android chat (phase 5), served by the server from web_dir
docker/                  Dockerfile, compose, startup test
contrib/                 systemd service
config.example.toml
```

Dependency direction: `protocol` ← `audio` ← `client-core` ← (`cli`, `apps/desktop`), and
`protocol` ← `e2e` ← `client-core`. `server` depends on `protocol` and, for the public MLS
group state of the delivery service, on `openmls` (phase 3); never on `e2e`, which holds
client secrets (its integration tests use `e2e` as a dev-dependency, to act as clients).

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
| MLS (phase 3) | `openmls` (exact version pinned), `openmls_rust_crypto`, `openmls_traits` | 0.9 / 0.6 / 0.6 |
| Identity signatures (phase 3) | `ed25519-dalek` | 2 |
| Chat password (phase 3) | `argon2`, `zxcvbn`, `unicode-normalization` | 0.6 / 3 / 0.1 |
| Recovery phrase of older accounts (phase 3) | `bip39` | 3 |
| Content encryption (phase 3) | `aes-gcm`, `hkdf`, `zeroize` | 0.11 / 0.13 / 1 |
| File hashes (phase 3) | `blake3` | 1 |
| Images (phase 3, client) | `infer`, `img-parts`, `gif`, `image` (PNG, JPEG, GIF, WebP only) | 0.22 / 0.4 / 0.14 / 0.25 |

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
download_url = ""                    # phase 2: releases page
max_upload_mib = 25                  # phase 3
storage_quota_gib = 10               # phase 3
max_transfer_mib_per_s = 1           # phase 3: shared by every download, 0 = no limit
web_dir = ""                         # phase 5: PWA files
```

An unknown key makes startup fail.
