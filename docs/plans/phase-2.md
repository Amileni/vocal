# Phase 2 plan: usable voice

**Goal:** a friend receives an invitation link, creates an account, installs the Windows
application and talks in less than 5 minutes (N5, manual test M-09); mouth-to-ear latency stays under 60 ms
(M-03, N2) with audio processing on.

**Architecture:** the server gains a SQLite database (accounts, sessions, invitations, groups,
channels) behind a dedicated thread, an HTTP listener (`axum`) for the invitation page, and
permission checks on every action. `DevAuth` and the `0x7F` sink disappear. The client gains
audio processing, push-to-talk and voice activity detection in `crates/audio` and
`crates/client-core`; the Tauri 2 application in `apps/desktop` is a thin interface over
`client-core`. Releases add a signed NSIS installer and automatic updates.

**Specs:** `docs/spec/`, `proto/vocal.proto`. Read them along with this plan.

**Starts after:** phase 1 complete (T1.9 and T1.10 merged, report read by the owner). If the
report shows voice degrading during a transfer, the transport decision comes first and this
plan is revised.

## Global constraints

- Same rules as phase 1: tests first; `fmt`, `clippy -D warnings`, `test` green on Linux and
  Windows; no real data and no secret.
- Libraries from `02-architecture.md`: `rusqlite` 0.44 (`bundled`), `argon2` 0.6, `axum` 0.8,
  `nnnoiseless` 0.5, `tauri` 2 with React + TypeScript. Any other crate or npm package is
  justified in its PR and passes `cargo deny check` (npm: license check, see T2.8).
- Protocol changes are additive only. `DevAuth` (field 11) becomes `reserved`;
  `PROTOCOL_VERSION` stays 1 (phase 1 builds are not distributed to friends).
- No password, token, invitation or first-administrator code in the logs.
- The audio callbacks stay free of allocation, locks and logging; processing runs on the
  talker and mixer threads.

## Watch points

1. Argon2id (19 MiB, 2 iterations) on the server CPU: a burst of logins must not delay the
   voice relay. Hashing runs on `spawn_blocking` with at most 2 at once (test in T2.3).
2. Push-to-talk while a game has the focus, including fullscreen: the key must be seen and,
   ideally, not taken away from the game (manual test M-06).
3. Noise suppression works on 10 ms blocks (480 samples): the 5 ms `LowLatency` profile gets
   one extra 5 ms block of delay when it is on. Measured in M-03.
4. Echo cancellation needs the played signal as a reference: the mixer must hand it to the
   talker without a lock (T2.6, T2.7).
5. Unsigned Windows executable: SmartScreen warns on first launch. The installation guide
   shows the "More info → Run anyway" step, and M-09 counts it in the 5 minutes.
6. WebView2 missing on some Windows 10 machines: the installer uses the download bootstrapper.
7. A member who loses `VIEW_CHANNEL` or `JOIN_VOICE` must leave voice at once (T2.5).

## T2.1 Database and migrations

**Depends on:** phase 1. **Files:** `crates/server/src/db/{mod,migrations,thread}.rs`,
`crates/server/migrations/0001_initial.sql`, `crates/server/tests/db.rs`.

```rust
pub struct Db { /* sender to the database thread */ }
impl Db {
    pub fn open(path: &Path) -> Result<Db, DbError>;        // WAL, foreign_keys = ON, migrations
    pub async fn call<T: Send + 'static>(
        &self, f: impl FnOnce(&mut rusqlite::Connection) -> Result<T, DbError> + Send + 'static,
    ) -> Result<T, DbError>;
}
pub const SCHEMA_VERSION: u32;                               // = number of migrations
```

Migration 0001 creates the phase 2 tables of `05-data-permissions.md` (`users`, `sessions`,
`invites`, `groups`, `user_groups`, `channels`, `channel_overrides`), the built-in groups
(Administrator 1, Everyone 2, Member 3 with bits 0 to 4) and the default channels (see
decision D5). Message, file, event and audit tables come with the phases that use them.

- [ ] `migrations_apply_on_empty_database`: version = `SCHEMA_VERSION`, built-in groups present.
- [ ] `migrations_are_idempotent`: opening twice changes nothing.
- [ ] `newer_schema_is_refused`: `user_version` above `SCHEMA_VERSION` → error, file untouched.
- [ ] `foreign_keys_are_enforced` and `journal_mode_is_wal`.
- [ ] The database lives in `data_dir/vocal.db`; nothing written elsewhere.
- [ ] `/healthz` is not here yet; `Db::ping()` exists for T2.4.

## T2.2 Permissions

**Depends on:** T2.1. **Files:** `crates/protocol/src/perm.rs`, `crates/server/src/perm.rs`,
`crates/server/tests/perm.rs`.

```rust
// vocal_protocol::perm: the bits of 05-data-permissions.md, shared with the client.
pub const VIEW_CHANNEL: u32 = 1 << 0; /* … */ pub const MANAGE_SERVER: u32 = 1 << 11;
pub const CHANNEL_SCOPE: u32 = 0b11_1111;

// server
pub struct GroupPerms { pub group_id: u64, pub permissions: u32 }
pub struct Override { pub group_id: u64, pub allow: u32, pub deny: u32 }
pub fn resolve(groups: &[GroupPerms], overrides: &[Override]) -> u32;   // pure function
```

- [ ] The five required cases of `05-data-permissions.md`, one test each.
- [ ] `everyone_is_implicit`: a user with no group gets Everyone's bits.
- [ ] `global_bits_ignore_channel_overrides`.
- [ ] Property test with a fixed seed: Administrator always gets every bit.

## T2.3 Accounts, sessions and removal of `DevAuth`

**Depends on:** T2.2. **Files:** `crates/server/src/{auth,accounts,limits}.rs`,
`proto/vocal.proto`, `crates/server/tests/{auth,accounts}.rs`, test helpers of `server`,
`client-core` and `cli`.

Protocol: `DevAuth` → `reserved 11;` and `reserved "dev_auth";`. New `Logout logout = 24`
(revokes the current session token, reply `Ok`, then close). `AuthOk.token` is only set after
`PasswordAuth`.

```rust
pub struct PasswordPolicy;                 // 3-32 chars [a-z0-9_.-]; password 10-128 chars
pub fn hash_password(password: &str) -> Result<String, AuthError>;   // Argon2id 19 MiB, t=2, p=1
pub fn verify_password(hash: &str, password: &str) -> bool;
pub struct LoginLimiter { /* 5 failures per minute per (IP, username) */ }
```

Test helper (server crate, `test-support` feature): `create_user(&Db, username, password,
groups)` so the phase 1 tests keep running with real accounts.

- [ ] `password_auth_returns_token`; `token_auth_accepts_it`; token stored as SHA-256 only.
- [ ] `token_expires_after_90_days_without_use` and `token_use_slides_expiry` (injected clock).
- [ ] `logout_revokes_token`; `disabled_user_is_refused`.
- [ ] `unknown_user_and_wrong_password_look_the_same`: same error, verification of a dummy
      hash for the unknown user.
- [ ] `sixth_failure_in_a_minute_is_refused` per (IP, username); other pairs unaffected.
- [ ] `hashing_does_not_block_relay`: 20 parallel logins while 2 clients talk; relay p99 of
      the test stays under 5 ms (`spawn_blocking`, at most 2 hashes at once).
- [ ] `dev_key` removed from the configuration (an old file with `dev_key` fails with a clear
      message); `0x7F` sink removed, `vocal-cli bench --bulk-mib` removed (decision D9).
- [ ] `vocal-cli`: `--username`, password from `VOCAL_PASSWORD` or prompted, token kept next to
      `known_servers`; `--dev-key` removed.
- [ ] Every phase 1 test passes with real accounts.

## T2.4 HTTP: invitations, first administrator, source link

**Depends on:** T2.3. **Files:** `crates/server/src/http/{mod,invite,page}.rs`,
`crates/server/assets/invite.html`, `crates/server/tests/http.rs`, `config.example.toml`.

Routes of `03-protocol.md`, plus `GET /source` redirecting to the repository at the running
version's tag (AGPL). New configuration key `trusted_proxies = []` (list of IPs or CIDRs).
New control message `CreateInvite create_invite = 40` → `InviteCreated { url, expires_at_ms }`
(`MANAGE_USERS`, decision D4).

Invitation page: one static HTML page with inline CSS, no JavaScript framework, no remote
content, strict CSP. It shows the account form, then the download button, the server address
to type in the application and, with a self-signed certificate, its fingerprint; links to the
source code.

First administrator: at the first startup with no administrator, the server writes a
single-use invitation into the Administrator group to `data_dir/first-admin.url` (mode 0600)
and logs only the path. The file is deleted once used.

- [ ] `healthz_checks_database`: `200`, then `503` once the database thread is stopped.
- [ ] `redeem_creates_member` (`201`), `redeem_twice_fails`, `expired_invite_fails` (7 days).
- [ ] `redeem_validates_username_and_password` with the limits of `06-security.md`;
      `username_is_case_insensitive_unique`.
- [ ] `forwarded_for_used_only_from_trusted_proxy`; redeem limited per client IP.
- [ ] `first_admin_file_created_once`: the URL makes an Administrator; the file is gone.
- [ ] `invite_page_has_csp_and_source_link`; no token in any log line (log capture test).
- [ ] `create_invite_requires_manage_users`.
- [ ] `download_redirects` to `download_url`; `404` if it is empty.

## T2.5 Persistent channels and enforcement

**Depends on:** T2.3. **Files:** `crates/server/src/{channels,session,router}.rs`,
`crates/server/tests/channels.rs`.

Channels come from the database; `ServerState` holds only the channels the user can see, with
`my_permissions`. `VoiceState.badges` lists the user's groups other than Everyone.
Phase 1's five fixed channels disappear.

- [ ] `state_lists_only_visible_channels` with `my_permissions` from `resolve`.
- [ ] `join_without_join_voice_is_forbidden`; `voice_without_speak_is_dropped`.
- [ ] `losing_access_leaves_voice`: a permission change in the database followed by
      `Server::reload_permissions()` moves the member out and sends the new `ServerState`.
- [ ] `badges_are_sent`; `channel_tree_keeps_parent_and_position`.
- [ ] `vocal-server channel list|add|rename|remove` (decision D5), refused while the server
      runs on the same database; tested on a temporary database.

## T2.6 Audio processing

**Depends on:** phase 1. **Files:** `crates/audio/src/{process,vad,agc,ns,aec}.rs`,
`crates/audio/tests/process.rs`.

```rust
pub struct ProcessingSettings {
    pub enabled: bool,               // the single "all off" switch
    pub noise_suppression: bool, pub gain_control: bool, pub echo_cancellation: bool,
    pub vad_threshold_db: f32,       // used in voice activity mode
}
impl Processor {
    pub fn new(profile: AudioProfile, settings: ProcessingSettings) -> Self;
    pub fn set_settings(&mut self, settings: ProcessingSettings);   // no allocation
    pub fn process(&mut self, mic: &mut [f32], played: &[f32]) -> Activity;
}
pub struct Activity { pub speaking: bool, pub level_db: f32 }      // VAD with 200 ms hold

// Extension point for future plugins (decision D13): each direction is an ordered chain.
pub trait AudioStage: Send {
    fn name(&self) -> &str;
    fn process(&mut self, frame: &mut [f32], channels: u16);   // no allocation, no lock
}
pub struct StageChain { /* ordered stages, bypassed as a whole by `enabled = false` */ }
```

The built-in noise suppression and gain control are `AudioStage`s in the capture chain; the
playback side has its own chain (empty in phase 2), applied to the mix before playback.

Noise suppression with `nnnoiseless`; automatic gain written here (target −18 dBFS, slow
attack, no gain above +20 dB); echo cancellation with the crate chosen in decision D8.

- [ ] `disabled_is_bit_exact` and `music_profile_is_never_processed`.
- [ ] `noise_suppression_lowers_noise`: white noise at −30 dBFS loses ≥ 10 dB.
- [ ] `agc_reaches_target`: speech-like signal at −40 dBFS ends within ±3 dB of −18 dBFS.
- [ ] `vad_hold_is_200_ms`: tone then silence → `speaking` stays true 200 ms (±1 frame).
- [ ] `vad_threshold_is_respected`: signal 6 dB under the threshold never opens.
- [ ] `echo_is_reduced`: `played` copied into `mic` with 30 ms delay loses ≥ 15 dB after 2 s.
- [ ] `process_does_not_allocate` (counting allocator in the test).
- [ ] Every profile frame size works (5, 10, 20 ms).
- [ ] `custom_stage_runs_in_order`: a test stage added after the built-in ones sees their output;
      a playback-chain test stage changes what the file sink records.

## T2.7 Client: transmit modes, volumes and speaking state

**Depends on:** T2.3, T2.6. **Files:** `crates/client-core/src/{connection,pipeline,
transmit,volume}.rs`, `crates/client-core/tests/{pipeline,session}.rs`.

```rust
pub enum Credentials { Password { username: String, password: String, device_name: String },
                       Token(Vec<u8>) }
pub enum TransmitMode { PushToTalk, VoiceActivity, Continuous }
impl Pipeline {
    pub fn set_transmit_mode(&self, mode: TransmitMode);
    pub fn set_ptt(&self, pressed: bool);
    pub fn set_processing(&self, settings: ProcessingSettings);
    pub fn set_user_volume(&self, user_id: u64, gain: f32);      // 0.0 = local mute, max 2.0
    pub fn switch_devices(&self, capture: Box<dyn CaptureBackend>, playback: Box<dyn PlaybackBackend>);
}
pub enum ClientEvent { /* phase 1 events, plus */ Speaking { session_id: u32, active: bool },
                       LocalActivity { speaking: bool, level_db: f32 }, TokenIssued(Vec<u8>) }
```

- [ ] `ptt_released_sends_end_of_talk`; nothing sent while released.
- [ ] `voice_activity_opens_and_closes` with the processor's VAD.
- [ ] `user_volume_scales_and_mutes` (per `user_id`, kept across reconnections).
- [ ] `speaking_events_follow_voice`: start on the first packet, stop after end of talk or
      300 ms without packets.
- [ ] `switch_devices_keeps_session`: file backends swapped during a call, no reconnection.
- [ ] `token_reused_on_reconnect`; an expired token gives a final `Disconnected(AuthFailed)`.

## T2.8 Desktop application: skeleton and CI

**Depends on:** T2.7. **Files:** `apps/desktop/` (`src-tauri/`, `src/`, `package.json`,
`package-lock.json`, `vite.config.ts`), `.github/workflows/ci.yml`, `.github/dependabot.yml`,
`deny.toml`.

Tauri 2, React + TypeScript, Vite, Vitest. `src-tauri` is a workspace member and depends on
`client-core`. The webview talks to Rust through a short list of commands (`connect`, `join`,
`leave`, `set_voice_state`, settings) and one event stream; it never opens network
connections. CSP: `default-src 'self'`, no remote content.

- [ ] Login screen (server, username, password, fingerprint under "Advanced"); token stored in
      Windows Credential Manager (`keyring`), never in a file.
- [ ] Channel tree with members, who is speaking, own mute/deafen.
- [ ] "About": version, license, link to the source code at the running version.
- [ ] CI: new `desktop` job (Windows, plus Linux for type check and tests): `npm ci`, lint,
      type check, Vitest, `cargo clippy` and `cargo test` of `src-tauri`; `actions/setup-node`
      pinned as listed in `07-tests-ci.md`; npm licenses checked with `license-checker` against
      the same list as `deny.toml`; Dependabot `npm` group.
- [ ] Rust tests of the command layer with a real local server (no webview needed).
- [ ] Vitest: channel tree built from a `ServerState`, speaking indicator from events.

## T2.9 Desktop application: push-to-talk and audio settings

**Depends on:** T2.8. **Files:** `apps/desktop/src-tauri/src/{ptt,settings}.rs`,
`apps/desktop/src/settings/`.

- [ ] Push-to-talk with a global key, mode chosen in decision D7; press and release both seen
      while another application has the focus.
- [ ] Transmit mode: push-to-talk, voice activity (threshold slider with live level meter),
      continuous.
- [ ] Audio settings: input and output devices (changed without reconnecting), WASAPI/cpal,
      exclusive mode, the three processing switches and the "all off" switch, channel profile
      shown.
- [ ] Per-person volume (0 to 200 %) and local mute from a member's context menu, remembered
      per server and user.
- [ ] Settings saved in `%APPDATA%\<app identifier>\settings.json`; test of load, save and
      unknown keys.
- [ ] `docs/manual-tests.md`: M-06 to M-09 (below) with status "to do" (M-05 was taken by the
      phase 1 `cpal` test, so the invitation test is M-09).

## T2.10 Installer, updates and release

**Depends on:** T2.9, decisions D1 to D3. **Files:** `apps/desktop/src-tauri/tauri.conf.json`,
`apps/desktop/src-tauri/icons/`, `.github/workflows/release.yml`, `docs/installation.md`.

- [ ] Application icons generated from `assets/icon/vocal-1024.png` with `tauri icon` (D2).
- [ ] NSIS installer, per-user (`currentUser`, no administrator rights), WebView2 download
      bootstrapper.
- [ ] `tauri-plugin-updater`: checks at startup, asks before installing; public key in
      `tauri.conf.json`; release job signs with `TAURI_SIGNING_PRIVATE_KEY` and
      `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` (owner's secrets) and publishes `latest.json`.
- [ ] Without the secrets (forks, PRs) the build still works, unsigned, and no updater file is
      published.
- [ ] `release.yml`: the `windows` job builds the installer instead of only `vocal-cli.exe`;
      `vocal-cli.exe` stays as an extra artifact.
- [ ] `docs/installation.md`: reverse proxy for the HTTP port, `public_url`, first
      administrator, inviting a friend, the SmartScreen step.

## T2.11 Phase report

**Depends on:** T2.10. **Files:** `docs/phase-2-report.md`.

- [x] Server relay p99 with 10 clients, 3 speaking, compared with phase 1.
- [x] Results of M-03 (processing on and off), M-06 to M-09 as reported by the owner; anything
      not run stays "to do".

## Manual tests added in this phase

- M-06: push-to-talk inside a fullscreen game; key seen, game still gets it (or not, noted).
- M-07: echo cancellation with speakers instead of a headset.
- M-08: update from version N to N+1 through the application.
- M-09: a friend goes from the invitation link to talking; time measured, goal < 5 min.

## Decisions

D1 to D3 answered by the owner on 2026-12-18; D4 to D11 approved as proposed.

| Id | Question | Proposal |
| --- | --- | --- |
| D1 | Final name of the application (window title, installer, Start menu) | **`vocal`**, same as the repository and crates |
| D2 | Icon | **drawn by the agent**: `assets/icon/vocal.svg` and `vocal-1024.png` |
| D3 | Update signing keys | **at T2.10**: owner runs `npx tauri signer generate`, keeps the private key, adds the two secrets, gives the public key |
| D4 | How to create invitations before the phase 4 administration panel | `CreateInvite` message (field 40) and an "Invite" button for those with `MANAGE_USERS` |
| D5 | How channels are created before phase 4 | migration creates "Lobby" (`Voice`), "Low latency" and "Music"; changes by `vocal-server channel add/rename/remove` with the server stopped |
| D6 | Application identifier (`%APPDATA%` folder, Credential Manager entry) | `io.github.amileni.vocal` (no domain to buy) |
| D7 | Push-to-talk mechanism | `tauri-plugin-global-shortcut` (keyboard only, the key is taken from other applications) or polling with `device_query` every 5 ms (keyboard and mouse buttons, key left to the game); proposal: `device_query` |
| D8 | Echo cancellation crate | pure Rust WebRTC AEC3 port (`aec3`), checked with `cargo deny`; otherwise echo cancellation moves to a later phase and headsets are recommended |
| D9 | Transfer test sink | removed with `DevAuth`; voice during transfers is measured again with real uploads in phase 3 |
| D10 | Update channel: GitHub's "latest release" skips pre-releases, so `v0.*` pre-releases cannot feed the updater | from phase 2, releases are normal releases (not pre-releases) |
| D11 | Authenticode code signing (removes the SmartScreen warning, costs money) | not in phase 2; SmartScreen step documented; free signing for open source projects (SignPath Foundation) to be considered once releases exist |
| D13 | Plugins (interface and audio processing, added by others later) | no plugin system in phase 2, but the audio processing is built as `AudioStage` chains and the interface keeps panels separate, so a later phase can load sandboxed (WebAssembly) plugins; phase 7 added to the roadmap |
| D12 | Personal voice isolation (keep only the user's own voice, like Teams) | not in phase 2; evaluated after phase 2 as its own study (open models, licenses, latency, CPU) |

**End of phase:** M-09 under 5 minutes and M-03 under 60 ms, as reported by the owner.
