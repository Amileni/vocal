# Phase 2 report

Task T2.11, written on December 20, 2026. Phase 2 had one goal: a voice application that
friends can use, with accounts, invitations, permissions, audio processing and a Windows
application that installs and updates itself (`docs/plans/phase-2.md`).

| Target | Result | Status |
| --- | --- | --- |
| N1: relaying a voice packet < 1 ms at the 99th percentile | 0.071 ms (10 clients, 3 speakers), 0.077 ms (100 streams) | met, same as phase 1 |
| No loss in the relay bench | 0 lost out of 175,500 and 650,000 packets | met |
| M-09: a friend goes from the invitation link to talking in under 5 minutes | under 5 minutes (owner) | met |
| M-03 / N2: mouth-to-ear latency < 60 ms median | 170 ms with a wireless headset behind Sonar (TeamSpeak: 260 ms, same devices); software part 50 ms | partial: not met with these devices, wired headset to measure |

The phase ends, as the plan says, once the owner reports M-09 under 5 minutes and M-03 under
60 ms. M-09 is met; M-03 gave 170 ms with a wireless headset (below).

## What phase 2 delivered

| Task | Pull request | Content |
| --- | --- | --- |
| T2.1 | #14 | SQLite database (`data_dir/vocal.db`), migrations, its own thread |
| T2.2 | #15 | Permissions: groups, channel overrides, resolution |
| T2.3 | #16 | Accounts (Argon2id), session tokens, logout; the phase 1 development key is gone |
| T2.4 | #17 | HTTP listener, invitation pages, first administrator link, `CreateInvite` |
| T2.5 | #18 | Channels in the database, access per session, `vocal-server channel ...` |
| T2.6 | #19 | Audio processing: echo cancellation (`aec3`), noise suppression, gain, voice activity |
| T2.7 | #21 | Transmit modes, per-user volume, speaking and level events, device switching |
| T2.8 | #22 | Tauri application: sign-in, channels, members, mute and deafen |
| T2.9 | #25 | Settings, push-to-talk key, per-person volumes, "Invite" button |
| T2.10 | #27 | NSIS installer per user, signed updates, release with `latest.json` |
| fixes | #28, #29 | Kept first-administrator link follows `public_url`; settings dialog width |

Every change went through a review on GitHub before merging.

## Relay measurement

Same machine type and method as phase 1 (`docs/phase-1-report.md`), so the figures compare
directly.

- **Machine:** a cloud virtual machine, 4 vCPU (Intel Xeon, 2.1 GHz), Linux. Server and
  clients on the same machine, over the loopback interface.
- **Build:** release, commit `ebd92a5` (main after T2.10 and the two fixes).
- **Setup:** a fresh `data_dir`, one account created from the first administrator link; the
  bench logs in once with its password and the other clients use the session token, then all
  join channel 1 ("Lobby").
- **Command:** `vocal-cli bench --clients 10 --speakers 3 --seconds 130`, then
  `--clients 11 --speakers 10` (100 streams). 130 s so that one whole 60 s window of the
  server's `voice relay time` log falls inside each run.

| Run | Voice packets expected | Lost | One-way p50 | One-way p99 | Max | Server relay p50 / p99 |
| --- | --- | --- | --- | --- | --- | --- |
| 10 clients, 3 speakers | 175,500 | 0 | 0.48 ms | 1.78 ms | 17.89 ms | 26 / 71 µs |
| 11 clients, 10 speakers (100 streams) | 650,000 | 0 | 0.40 ms | 1.45 ms | 16.52 ms | 23 / 77 µs |
| *Phase 1, 10 clients, 3 speakers* | *81,000* | *0* | *0.50 ms* | *0.89 ms* | *5.53 ms* | *25 / 62 µs* |
| *Phase 1, 100 streams* | *300,000* | *0* | *0.37 ms* | *0.74 ms* | *7.41 ms* | *22 / 155 µs* |

Two shorter runs of 60 s (10 clients, 3 speakers) gave the same picture: no loss, one-way p99
1.37 and 1.40 ms, server relay p99 57 to 65 µs over partial windows.

### Reading

- **The relay did not get slower.** Permissions are resolved when a member joins a channel, not
  per packet, so the hot path is unchanged: 71 µs at the 99th percentile against 62 µs in
  phase 1, within the noise of a shared virtual machine. With 100 streams the p99 is lower
  than in phase 1 (77 against 155 µs); a single phase 1 window had a slower tail, so this is
  noise too, not a gain to claim.
- **The one-way p99 seen by the clients rose from about 0.9 to 1.4–1.8 ms**, and the maximum
  from 5 to 17 ms. The server's own part did not change, so the difference is in the bench
  clients (ten client stacks in one process, on four shared cores) and the machine; it stays
  far below what anyone can hear, and N1 is met with a wide margin either way.
- **No loss** in any run.

## First real use (owner, December 20, 2026)

The owner updated the Docker server on the owner's home network to phase 2, created the administrator
account from the first administrator link, installed the application from the CI installer of
T2.10 on Windows and talked with a second account in "Low latency". Two problems came up and
were fixed the same day:

- The first administrator link kept the example address of the first start after `public_url`
  had changed (#28).
- The settings dialog was too narrow and scrolled sideways with long device names (#29).

Also worth knowing for an installation: the server's HTTP port (8080 by default) can already be
used by another service on the machine, and with the host network of `compose.yml` the server
then stops at startup with `cannot listen on 127.0.0.1:8080`; `http_listen` takes another port.

## Mouth-to-ear latency (M-03)

The owner measured it on December 20 with one Windows PC: the application sent (processing
off, shared mode, wired microphone), `vocal-cli` received on the same PC through the server on
the LAN and played on a wireless Corsair headset behind SteelSeries Sonar, and a phone recorded
each clap and its echo from the headset. The echo times come from the recordings' envelopes
(1 ms resolution), not by ear.

| Application | Claps | Median | Range |
| --- | --- | --- | --- |
| vocal | 14 | 170 ms | 167 to 190 ms |
| TeamSpeak, same devices | 13 (10 clear echoes) | 260 ms | 254 to 266 ms |

A new test, `software_latency` (`crates/client-core/tests/pipeline.rs`), sends clicks from a
real-time capture ring through a server to a real-time playback ring: **50 ms**, steady (about
20 ms of jitter buffer target and 30 ms kept ahead of the speakers, plus Opus). The rest of the
170 ms is in the devices: Windows' shared-mode buffers, Sonar and the wireless headset, which
TeamSpeak pays as well. So vocal is about 90 ms faster than TeamSpeak here, but the 60 ms
target is not met with this headset. Next: measure with a wired headset without Sonar and in
exclusive mode, and lower the 30 ms kept ahead of the speakers.

## Manual tests

| Test | Status | Note |
| --- | --- | --- |
| M-03 mouth-to-ear latency (N2) | partial | 170 ms, see above |
| M-06 push-to-talk in a fullscreen game | to do | |
| M-07 echo cancellation with loudspeakers | to do | processing was off ("All off") during the first use |
| M-08 update N to N+1 | to do | needs two releases; the release workflow has not run yet (tag by the owner) |
| M-09 friend onboarding < 5 min | done | under 5 minutes; copying the fingerprint was the awkward step (not needed with a public certificate) |

Phase 1 tests still open: M-01 (second Windows PC), M-02 partial, M-04, M-05, D-01 restart and
stop times (`docs/manual-tests.md`).

## Open points for the next phases

- **First release:** the owner pushes a `v0.2.0` tag (version in `Cargo.toml` to raise first).
  It is the first run of the release workflow with the installer, the updater signature and
  `latest.json`; M-08 needs a second one.
- **SmartScreen:** the installer is not Authenticode-signed (D11); SignPath Foundation (free for
  open source) to look at once releases exist.
- **File transfers (phase 3):** pace uploads below the link rate, as recorded in the phase 1
  report (the Wi-Fi measurement of P-01).
- **Chat (phase 3):** end-to-end encrypted with MLS, as specified in #26 and #30.
- **Dependabot #23** (TypeScript 7) stays closed to merging until `typescript-eslint` supports it.
- **Personal voice isolation** (D12) and plugins (phase 7) stay for later studies.
