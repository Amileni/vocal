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
