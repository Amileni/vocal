# Phase 3 report

Task T3.14, written on December 21, 2026. Phase 3 had one goal: the friends switch over to a
text chat in every channel, end-to-end encrypted, with images, files, mentions, themes and an
application that keeps running in the background (`docs/plans/phase-3.md`).

| Target | Result | Status |
| --- | --- | --- |
| N1: relaying a voice packet < 1 ms at the 99th percentile, with chat and files in the server | 0.068 to 0.191 ms over 60 s windows (10 clients, 3 speakers), with or without an upload | met |
| No loss in the relay bench, during an upload too | 0 lost out of 526,500 packets (3 runs) | met |
| Voice during a 25 MiB upload (loopback) | one-way p99 1.81 ms at 1 MiB/s, 2.56 ms without limit (0.15 s upload), against 1.43 to 2.11 ms outside | no effect measurable here; the Wi-Fi case is P-02 |
| M-11 to M-17, P-02 | not run yet | to do |
| The friends switch over | not yet | to do |

All the code of the phase is merged. What remains are the manual tests and the switch-over
itself, both on real machines.

## What phase 3 delivered

| Task | Pull request | Content |
| --- | --- | --- |
| T3.1 | #37 | Protocol contract and spec updates: encrypted chat messages, MLS delivery, devices, key backups, files |
| T3.2 | #41 | Server: messages, edits, deletions, global `seq`, catch-up in batches, read state, typing |
| T3.3 | #40 | `vocal-e2e`: identity, recovery phrase, device certificates, content encryption, safety codes |
| T3.4 | #42 | `vocal-e2e`: MLS groups (openmls, external joins) and the encrypted local store |
| T3.5 | #44 | Server: MLS delivery service (`PublicGroup`), devices, key backups |
| T3.6 | #46 | Client: chat session, catch-up, group joins and commits, local cache |
| T3.7 | #47 | Server: file storage, upload and download streams, transfer pacing |
| T3.8 | #48 | Client: attachments (metadata stripped, thumbnails, type checked again on arrival) |
| T3.9 | #50, #51 | Chat pane: messages, replies, mentions, edit, delete, images and GIFs, files, drafts, unread counts, notifications; saved files carry the Mark of the Web |
| T3.10 | #52 | Encryption screens: recovery phrase, recovery, reset, devices, safety codes, identity change warning |
| T3.11 | #49 | `vocal-server backup` and `restore` |
| T3.12 | #38 | Themes: built-in themes, accent colors, full editor, checked JSON import and export |
| T3.13 | #39 | Background: notification area icon, start with Windows, hidden start |
| fix | #45 | Server stopped by SIGTERM before it had started |

Every change went through a review on GitHub before merging.

## Relay measurement

Same machine type and method as phases 1 and 2 (`docs/phase-2-report.md`), so the figures
compare directly.

- **Machine:** a cloud virtual machine, 4 vCPU (Intel Xeon, 2.1 GHz), Linux. Server and
  clients on the same machine, over the loopback interface.
- **Build:** release, main at `f45b907` (all of phase 3) plus the bench option of this task.
- **Setup:** a fresh `data_dir`, one account created from the first administrator link; the
  bench logs in once with its password and the other clients use the session token, then all
  join channel 1 ("Lobby").
- **Command:** `vocal-cli bench --clients 10 --speakers 3 --seconds 130`, then the same with
  `--upload-mib 25 --upload-pace 0` (no limit) and `--upload-mib 25 --upload-pace 1` (the
  default of decision D9). The last client uploads 25 MiB as one file through the
  application's upload path from 32.5 s on (decision of December 21 in `docs/decisions.md`).

| Run | Voice packets expected | Lost | One-way p50 | One-way p99 | Max |
| --- | --- | --- | --- | --- | --- |
| No upload | 175,500 | 0 | 0.45 ms | 1.95 ms | 6.43 ms |
| 25 MiB, no limit: whole run | 175,500 | 0 | 0.40 ms | 1.43 ms | 5.08 ms |
| 25 MiB, no limit: during the upload (0.15 s) | 207 | 0 | 0.36 ms | 2.56 ms | 3.24 ms |
| 25 MiB at 1 MiB/s: whole run | 175,500 | 0 | 0.46 ms | 2.07 ms | 15.74 ms |
| 25 MiB at 1 MiB/s: during the upload (24.8 s) | 33,471 | 0 | 0.43 ms | 1.81 ms | 4.60 ms |
| *Phase 2, no upload* | *175,500* | *0* | *0.48 ms* | *1.78 ms* | *17.89 ms* |

The paced upload ran at 1.01 MiB/s (24.79 s for 25 MiB); without a limit it ran at 164 MiB/s
over the loopback.

The server's own relay time (`voice relay time` log, 60 s windows, 9,000 packets each when
full): p50 21 to 24 µs, p99 68 to 191 µs. The window that holds the whole paced upload gave
131 µs; the windows of the run without upload gave 182 and 191 µs. Phase 2 gave 71 µs at the
99th percentile over one window.

### Reading

- **The relay is as fast as before.** The chat, the MLS delivery service and the file streams
  run beside the voice path without touching it. The server's p99 moves between 68 and 191 µs
  from one minute to the next, with or without an upload, on a shared virtual machine: noise,
  five times below the 1 ms of N1 at worst.
- **No loss** in any run, upload or not.
- **An upload does not delay voice here,** paced or not: the p99 during the upload (1.81 and
  2.56 ms) stays within the spread of the runs without upload (1.43 to 2.11 ms). This is
  expected on a loopback: it has no narrow link where a queue could form. In P-01 the delay
  came from the queue in the Wi-Fi link, so what pacing is worth only shows on real Wi-Fi:
  that is P-02.

## Manual tests

| Test | Status | Note |
| --- | --- | --- |
| M-11 chat between two PCs, notifications | to do | the click on a Windows notification (opens the channel, or brings vocal to the front) is to be checked here |
| M-12 second device recovered with the phrase | to do | |
| M-13 safety codes, identity reset warning | to do | |
| M-14 backup on the real server, restore elsewhere | to do | the Docker smoke test of CI runs `backup` and `restore` in the image |
| M-15 a day offline, then catch-up | to do | |
| M-16 animated GIF, theme export and import | to do | |
| M-17 background, start with Windows, typing indicator | to do | |
| P-02 voice during a real 25 MiB upload over Wi-Fi | to do | to settle the default upload limit (1 MiB/s) |

Tests from earlier phases still open: M-01 (second Windows PC), M-02 partial, M-03 partial,
M-04 to M-08, D-01 restart and stop times (`docs/manual-tests.md`). M-08 (update N to N+1)
can run with the next release.

## The friends' switch-over

To fill in once the friends use the chat: what was missing, what they asked for.
