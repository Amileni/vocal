# Decisions

| Date | Question | Choice | Reason |
| --- | --- | --- | --- |
| 2026-12-14 | Repository license | AGPL-3.0-only | owner's choice |
| 2026-12-14 | Code organization | a single repository | owner's choice |
| 2026-12-14 | Running the server | standalone binary and Docker | owner's choice |
| 2026-12-14 | Repository name and location | `github.com/Amileni/vocal`, public | default name from the plan (T1.0) |
| 2026-12-14 | Rust version | `1.100.1` pinned in `rust-toolchain.toml` | latest stable at the time of T1.1; reproducible, updated through PRs |
| 2026-12-14 | Crate names | packages `vocal-<directory>` (`vocal-protocol`…), `publish = false` | unique and explicit names; nothing is published to crates.io |
| 2026-12-14 | License of the repository's own crates in `cargo deny` | private crates ignored (`[licenses.private]`) | AGPL is not in the list of licenses allowed for dependencies; our crates are not published |
| 2026-12-14 | Dependencies between empty crates | added by the task that uses them | Cargo reports unused dependencies |
| 2026-12-14 | `out` buffer of the encoders (T1.2) | `encode_frame` appends to `out`; `encode_*_voice` replace its content; on error, `out` is unchanged | several frames can share a send buffer; a datagram has its buffer to itself, reused packet after packet |
| 2026-12-14 | `FrameDecoder` errors (T1.2) | oversize length reported as soon as the prefix is read, without consuming; unreadable frame consumed, then `Decode` | the spec requires closing the connection; the decoder's state after the error does not matter |
| 2026-12-14 | Unknown flag bits (T1.2) | kept as is when decoding | "ignored" by the reader; masking them would lose information for no gain |
| 2026-12-14 | Name `FrameDecoder::next` (T1.2) | kept, `clippy::should_implement_trait` lint lifted at that spot with `#[expect]` | name fixed by the plan; the method is generic, it cannot be `Iterator::next` |
| 2026-12-14 | Project language | everything in English: code, commits, PRs, user interface, documentation; French file names renamed | owner's choice (replaces "UI text and documentation in French") |
| 2026-12-14 | TLS crypto provider (T1.3) | `aws-lc-rs` (rustls default) for rustls, quinn and rcgen | rustls 0.23.48 deprecated its `ring` provider (no post-quantum key exchange); `aws-lc-rs` licenses pass `cargo deny` and it builds without extra tools |
| 2026-12-14 | Configuration keys (T1.3) | every key optional, defaults as in the example of `02-architecture.md`; an empty path means "not set"; `tls_cert` and `tls_key` both set or both empty | the example file is accepted as is; a missing key never stops the server |
| 2026-12-14 | Self-signed certificate (T1.3) | `data_dir/tls/self-signed.crt` and `.key` (key mode 0600 on Unix), name `localhost`, recreated if either file is missing | clients pin the fingerprint, so the name does not matter; nothing is written outside `data_dir` |
| 2026-12-14 | Connection close codes (T1.3) | 0 normal, 1 protocol error, 2 authentication failed, 3 authentication timeout, 4 unsupported version, 5 shutdown | the spec defines none; a client can tell the cases apart |
| 2026-12-14 | Authentication deadline (T1.3) | `auth_timeout` covers the TLS handshake and authentication; the unauthenticated slot is freed just before `AuthOk` | a slow handshake must not hold a slot forever |
| 2026-12-14 | Refusals with an error (T1.3) | send `Error`, finish the stream, wait at most 2 s for the peer's acknowledgement, then close | closing at once would discard the `Error` message |
| 2026-12-14 | Messages not handled in phase 1 (T1.3) | `PasswordAuth`/`TokenAuth` → `AUTH_FAILED` and close; after authentication, `Ping` → `Pong`, anything else → `BAD_REQUEST` without closing; any other stream is reset | simplest behavior that keeps the order rules of `03-protocol.md` |
| 2026-12-14 | `ServerState.members` (T1.3) | every authenticated session, the new one included, with `channel_id = 0` | the client learns its own entry the same way as the others |
| 2026-12-14 | `unwrap` in integration tests (T1.3) | allowed at the top of each `tests/*.rs` file that needs it | `allow-unwrap-in-tests` only covers `#[test]` functions, not their helpers |
