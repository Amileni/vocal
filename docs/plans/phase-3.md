# Phase 3 plan: full chat

**Goal:** the friends switch over. Every channel has a text chat, readable without joining
voice, end-to-end encrypted: messages, edits, deletions, replies, mentions, unread counts,
images (animated GIFs included) and files, typing indicator, drafts, mention notifications
and themes; the application keeps running in the background. A member who was away gets
everything back; a new device gets the history back with the recovery phrase; the database
alone reveals no message; a backup restores.

**Architecture:** the server is the MLS delivery service. It stores ciphertext, orders
events with a global `seq`, tracks each channel's MLS group from its public handshake
messages (`openmls::PublicGroup`) and proposes removals as an external sender; it never holds
a group secret. A new crate `crates/e2e` holds everything secret on the client: identity and
recovery phrase, device certificates, MLS groups, content encryption, key backups and the
encrypted local store. `client-core` drives it over the control stream and the file streams;
the Tauri application adds the chat pane and the encryption screens. Releases gain
`vocal-server backup` and `restore`.

**Specs:** `docs/spec/`, `proto/vocal.proto`. Read them along with this plan. Where a decision
below departs from the specs, T3.1 updates the specs first, so the specs stay the reference.

**Starts after:** phase 2 complete (report merged, M-09 and M-03 reported) and this plan
approved.

## Global constraints

- Same rules as phases 1 and 2: tests first; `fmt`, `clippy -D warnings`, `test` green on
  Linux and Windows; no real data and no secret.
- New libraries (checked on 2026-12-20, all pass the `deny.toml` license list): `openmls`
  0.9 (stable line, not the 0.10 release candidates), `openmls_rust_crypto` 0.6,
  `openmls_traits` 0.6 (MIT); `ed25519-dalek` 2 (BSD-3-Clause); `bip39` 3 (CC0-1.0); `hkdf`
  0.13, `aes-gcm` 0.11 (MIT OR Apache-2.0); `blake3` 1 (CC0-1.0 OR Apache-2.0); `zeroize` 1
  (MIT OR Apache-2.0); `infer` 0.22 (MIT); `img-parts` 0.4 (MIT OR Apache-2.0); `gif` 0.14
  (MIT OR Apache-2.0); `image` 0.25 (MIT OR Apache-2.0, PNG, JPEG, GIF and WebP features
  only); `tauri-plugin-notification` 2 and `tauri-plugin-autostart` 2 (MIT OR Apache-2.0);
  npm `react-markdown` (MIT). Each is justified again in the PR that adds it.
- `openmls_sqlite_storage` is not used: it pins `rusqlite` 0.37, and two bundled SQLite
  copies cannot link beside our `rusqlite` 0.44 (decision D4).
- Protocol changes are additive; `PROTOCOL_VERSION` stays 1 (decision D1).
- No message text, file name, file content, content key, recovery phrase or identity key in
  any log, on either side. The server never receives a plaintext body.
- Every database change is a new numbered migration; phase 2 databases upgrade in place.

## Watch points

1. A removed member keeps reading until someone commits its removal. The server refuses
   application messages for a group while an uncommitted proposal is pending, so a client
   must commit before it sends (T3.5, T3.6).
2. Commit races: two clients commit on the same epoch. The server accepts the first
   (compare-and-set on the epoch) and answers `CONFLICT` to the other, which applies the
   winner's commit and tries again (T3.5).
3. A device that is offline for weeks catches up through thousands of events, handshakes
   interleaved with messages, in `seq` order, in batches of 500. Since the server only takes
   application messages at the current epoch, a client in order never needs old epoch
   secrets (T3.6).
4. Restoring a backup moves the server back in time: `seq` and epochs go back while clients
   are ahead. A restore changes the server's `history_id` and erases the MLS group state;
   clients that see a new one drop their sync position, keep their old cache apart and
   create or join new groups (decision D12, T3.11).
5. Lost recovery phrase and lost devices: the history is gone, the server cannot help. The
   application says so plainly when it shows the phrase, once, as the spec says (decision D5).
6. Voice during an upload over Wi-Fi degraded in P-01 (p99 25 → 170 ms). Transfers are paced
   (decision D9) and the measurement is repeated with real uploads (P-02).
7. Hostile files: the sender strips metadata and makes the thumbnail; the receiver checks
   the type again from the bytes and decodes images in Rust with limits (8000 × 8000, 64 MiB)
   before the webview sees them. SVG and HTML are only downloaded, never shown.
8. Windows Credential Manager holds at most 2560 bytes per entry: only the local store key
   goes there; identity, MLS state and messages live in the encrypted local store.
9. A member with access but no device in a channel's group yet cannot read what is sent
   before its device joins. Joining by external commit (decision D2) makes that window a
   few seconds after sign-in, without waiting for another member to be online.

## T3.1 Protocol contract and spec updates

**Depends on:** this plan. **Files:** `proto/vocal.proto`, `docs/spec/03-protocol.md`,
`docs/spec/05-data-permissions.md`, `docs/spec/06-security.md`,
`docs/spec/02-architecture.md`, `crates/protocol/tests/`.

Protocol: the never-used plaintext fields (`ChatMessage.body`, `.attachments`,
`SendMessage.body`, `.file_ids`, `EditMessage.body`, `Attachment`,
`DownloadRequest.thumbnail`) become `reserved`; chat messages carry an MLS application
message and a body ciphertext; server-visible metadata stays in clear (`reply_to`,
`mentions`, `file_ids`). New messages for identities, devices, group creation, commits,
group info, key backups and read state take fields 200 to 249 (decision D1). The encrypted
payload (`MessageContent`: text, attachments with their keys, names, types and sizes) is
defined in `vocal.proto` under a comment saying the server never sees it.
`Typing { channel_id }` (client, field 35) and `TypingEvent { channel_id, user_id }`
(server, field 35) carry the typing indicator (decision D17). `ErrorCode` gains
`CONFLICT = 9`. `HelloOk` gains `history_id` (decision D12).

Specs: decisions D2 to D7, D12 and D13 written into `03`, `05` and `06`; `key_packages`
dropped from the schema; `devices`, `mls_groups`, `mls_public_state`, `read_state` and
`channel_members` columns as below; new crates in `02`.

- [ ] `prost` builds; every renamed or removed field is `reserved` by number and name.
- [ ] Frame round-trip tests for one message of each new kind.
- [ ] No spec still mentions key packages, member adds or plaintext bodies.

## T3.2 Server: messages, events and catch-up

**Depends on:** T3.1. **Files:** `crates/server/migrations/0002_chat.sql`,
`crates/server/src/{chat,events}.rs`, `crates/server/tests/chat.rs`.

The server treats message payloads as opaque bytes here; the MLS checks come in T3.5.
Migration 0002 creates `messages`, `events`, `read_state(user_id, channel_id, last_read_seq)`
and `channel_members(user_id, channel_id, joined_seq)`.

```rust
pub struct ChatStore { /* over Db */ }
impl ChatStore {
    pub async fn send(&self, author: u64, msg: NewMessage) -> Result<MessageEvent, ChatError>;
    pub async fn edit(&self, author: u64, id: u64, payload: Payload) -> Result<MessageEvent, ChatError>;
    pub async fn delete(&self, actor: u64, id: u64, may_manage: bool) -> Result<MessageEvent, ChatError>;
    pub async fn events_after(&self, user: u64, after_seq: u64, visible: &ChannelSet)
        -> Result<SyncBatch, ChatError>;                       // 500 at most, has_more
    pub async fn history(&self, user: u64, channel: u64, before: u64, limit: u32)
        -> Result<History, ChatError>;
}
```

- [x] `send_requires_send_messages`; hidden channel → `NOT_FOUND`; payload over the limit
      (4000 characters of text, encrypted: 16 KiB) → `TOO_LARGE`.
- [x] `edit_only_by_author`; `delete_by_author_or_manage_messages`; a deleted row keeps its
      id and loses its payloads.
- [x] `seq_is_global_and_increasing` across channels and kinds.
- [x] `sync_returns_batches_of_500` with `has_more` and `last_seq`; `sync_filters_by_current_permissions`.
- [x] `live_events_reach_online_viewers_only`, the author's other sessions included.
- [x] `mentions_and_reply_to_are_stored_in_clear`; `reply_to` must be in the same channel.
- [x] `read_state_is_shared_between_sessions` (`MarkRead`, pushed to the user's other sessions).
- [x] `typing_reaches_other_viewers_only`: needs `SEND_MESSAGES`, relayed at once to the
      channel's other online viewers, never stored, never an event with a `seq`; more than
      one per channel every 2 s from a session is dropped.
- [x] `granted_access_does_not_replay_old_seq`; `revoked_access_stops_events`.
- [x] Control-message rate limit (30/s) covers the new messages.

## T3.3 Encryption crate: identity, phrase, certificates, content

**Depends on:** T3.1. **Files:** `crates/e2e/src/{lib,identity,phrase,cert,content,backup,safety}.rs`,
`crates/e2e/tests/`.

New workspace crate `vocal-e2e` (depends on `protocol`; `client-core` depends on it; the
server does not). No I/O.

```rust
pub struct RecoveryPhrase(Zeroizing<String>);            // 24 BIP39 English words
impl RecoveryPhrase {
    pub fn generate() -> Self;
    pub fn parse(words: &str) -> Result<Self, E2eError>;  // checksum, case and spaces tolerant
    pub fn derive(&self) -> AccountSecrets;               // Argon2id, then HKDF (decision D5)
}
pub struct AccountSecrets { pub identity: IdentityKey, pub backup_key: BackupKey }
pub struct IdentityKey;                                   // Ed25519
impl IdentityKey { pub fn certify(&self, device: &DeviceKey, user_id: u64) -> DeviceCertificate; }
pub fn verify_certificate(cert: &DeviceCertificate, identity_public: &[u8; 32]) -> Result<(), E2eError>;
pub fn encrypt_content(content: &MessageContent) -> (ContentKey, Vec<u8>);   // AES-256-GCM
pub fn decrypt_content(key: &ContentKey, ciphertext: &[u8]) -> Result<MessageContent, E2eError>;
pub fn seal_backup(key: &BackupKey, message_id: u64, content_key: &ContentKey) -> Vec<u8>;
pub fn safety_code(identity_public: &[u8; 32]) -> String; // 12 groups of 5 digits
```

- [ ] `phrase_round_trip` and `wrong_checksum_is_refused`; known-answer test: a fixed phrase
      gives a fixed identity public key and backup key (the derivation never changes silently).
- [ ] `certificate_from_other_identity_is_refused`; tampered user id refused.
- [ ] `content_round_trip`; `tampered_ciphertext_fails`; each call uses a fresh key and nonce.
- [ ] `backup_bound_to_message_id` (associated data): a backup moved to another id fails.
- [ ] `safety_code_is_stable` (known answer) and differs for another key.
- [ ] Secrets are `Zeroizing` and their `Debug` prints nothing secret.

## T3.4 Encryption crate: MLS groups and the encrypted local store

**Depends on:** T3.3. **Files:** `crates/e2e/src/{mls,store,storage_provider}.rs`,
`crates/e2e/tests/mls.rs`.

Ciphersuite `MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519`; handshakes as public messages,
application messages encrypted (decision D3); the group carries the server's external
sender credential and the ratchet tree in its group info. The local store is a `rusqlite`
0.44 file; every value is encrypted with AES-256-GCM under a 32-byte key given by the caller
(decision D14). `openmls`'s `StorageProvider` is implemented over a key/value table of that
store (decision D4).

```rust
pub struct LocalStore;                     // open(path, key), key/value + message cache tables
pub struct Device { /* signature key, certificate, groups, over a LocalStore */ }
impl Device {
    pub fn create_group(&mut self, channel_id: u64, server_sender: &[u8]) -> Result<GroupCreation, E2eError>;
    pub fn join_external(&mut self, channel_id: u64, group_info: &[u8]) -> Result<Commit, E2eError>;
    pub fn commit_pending(&mut self, channel_id: u64) -> Result<Option<Commit>, E2eError>;
    pub fn apply_handshake(&mut self, channel_id: u64, msg: &[u8], verify: &dyn IdentityBook)
        -> Result<Vec<MembershipChange>, E2eError>;          // refuses uncertified members
    pub fn encrypt(&mut self, channel_id: u64, content_key: &ContentKey, body_hash: &[u8; 32]) -> Result<Vec<u8>, E2eError>;
    pub fn decrypt(&mut self, channel_id: u64, msg: &[u8]) -> Result<(ContentKey, [u8; 32], Sender), E2eError>;
    pub fn forget_groups(&mut self);                            // after a restore (D12)
}
```

Tests use an in-memory delivery service written in the test (orders commits, keeps the
latest group info), not the real server.

- [x] `three_devices_exchange_messages`: create, two external joins, messages both ways.
- [x] `handshakes_are_public_messages`: a commit made by `Device` is parsed by an
      `openmls::PublicGroup` in the test; application messages are `PrivateMessage`.
- [x] `external_join_checks_the_pinned_identity`: the certificate is checked against the
      identity key already pinned for that account, never a key given with the join.
- [x] `removed_device_cannot_decrypt_after_commit` (external-sender removal, then a commit).
- [x] `uncertified_member_is_refused`: a join whose credential is not certified by the
      account's identity key makes `apply_handshake` fail and the channel shows a warning.
- [x] `identity_change_blocks_sending` until accepted.
- [x] `state_survives_reopen`: create, external join, removal, then close and reopen the
      store, keep decrypting.
- [x] `store_file_reveals_nothing`: known plaintext and keys absent from the file bytes;
      wrong key → error, not garbage.
- [x] `losing_a_commit_race_recovers`: apply the winner's commit, commit again.

## T3.5 Server: MLS delivery service, devices and key backups

**Depends on:** T3.2, T3.3. **Files:** `crates/server/migrations/0003_e2e.sql`,
`crates/server/src/{mls,devices,backups}.rs`, `crates/server/tests/{mls,devices}.rs`.

Migration 0003: `identity_keys`, `devices`, `mls_groups(channel_id, group_id, epoch)`,
`mls_handshakes`, `mls_public_state(group_id, key, value)`, `key_backups`; the server's own
external sender key pair is created at first start in `data_dir` (mode 0600) and kept by
backups. `openmls::PublicGroup` runs over its own `PublicStorageProvider` on
`mls_public_state` (decision D4).

- [x] `register_identity_once`: a second, different identity key needs `ResetIdentity`
      (the account's other devices are revoked and every channel is told).
- [x] `register_device_checks_certificate` against the account's identity key.
- [x] `create_group_only_once` per channel (compare-and-set at epoch 0).
- [x] `commit_with_stale_epoch_gets_conflict`; the accepted commit becomes a `seq` event and
      its group info is kept.
- [x] `external_join_requires_view_channel`, and its credential must be a registered,
      non-revoked device of the joining account.
- [x] `commit_carries_its_group_info`: every commit is sent with the group info of the epoch
      it creates, in the same message; the server checks its epoch and tree hash against its
      `PublicGroup` before accepting the commit, so the stored group info is never stale.
- [x] `commit_must_include_pending_proposals`: a commit (an empty one or an update included)
      that leaves out a pending removal proposal is refused.
- [x] `losing_view_channel_proposes_removal` as external sender, for every device of the
      account; same for a disabled account and a revoked device.
- [x] `application_message_needs_current_epoch_and_no_pending_proposal` → `CONFLICT`.
- [x] `key_backups_are_per_user`: upload, fetch with `GetHistory`, replaced on edit, never
      readable by another account.
- [x] `group_removed_with_channel`.
- [x] `member_cannot_remove_another_member` (review of T3.4): the server accepts a removal
      only as its own proposal, or a joiner's own former leaf in an external commit.
- [x] Group infos (`CreateGroup`, `Commit`) with another ciphersuite are refused, so the
      ignore of RUSTSEC-2026-0387 holds on the server too.
- [x] Review: an external commit is accepted while a removal is pending and the removal is
      proposed again; `device_rejoins_in_place_of_its_former_leaf`; an external commit that
      removes another leaf is `FORBIDDEN` (unit test: `openmls` builds no such commit);
      `group_info_must_allow_external_joins`.

## T3.6 Client: chat session and catch-up

**Depends on:** T3.4, T3.5. **Files:** `crates/client-core/src/{chat,identity,sync}.rs`,
`crates/client-core/tests/{chat,e2e}.rs`.

`client-core` owns a `vocal_e2e::Device` and a `LocalStore` (path and key given by the
application). After authentication: `Sync { after_seq }`, events applied in order, then live
events. On a channel it can see without being in its group, the client joins by external
commit, or creates the group if none exists. Before sending it commits pending proposals.

```rust
pub enum IdentityStatus { NeedsSetup, NeedsRecovery, Ready }
impl Client {
    pub fn identity_status(&self) -> IdentityStatus;
    pub async fn create_identity(&self) -> Result<RecoveryPhrase, ClientError>;   // first device
    pub async fn recover_identity(&self, phrase: &RecoveryPhrase) -> Result<(), ClientError>;
    pub async fn reset_identity(&self) -> Result<RecoveryPhrase, ClientError>;     // history lost
    pub async fn send_message(&self, channel: u64, draft: Draft) -> Result<u64, ClientError>;
    pub async fn edit_message(&self, id: u64, text: String) -> Result<(), ClientError>;
    pub async fn delete_message(&self, id: u64) -> Result<(), ClientError>;
    pub async fn load_history(&self, channel: u64, before: u64) -> Result<Vec<ChatItem>, ClientError>;
    pub async fn mark_read(&self, channel: u64, seq: u64) -> Result<(), ClientError>;
    pub async fn devices(&self) -> Result<Vec<DeviceInfo>, ClientError>;
    pub async fn revoke_device(&self, device_id: u64) -> Result<(), ClientError>;
}
// ClientEvent gains Chat(ChatItem), ChatDeleted, Unread { channel, count, mentions },
// Membership { channel, change }, IdentityChanged { user_id }, IdentityNeeded.
```

Integration tests with a real server and three clients:

- [x] `absent_member_gets_everything_back`: B offline while A sends, edits, deletes, replies
      and mentions; B reconnects and ends with the same view as A.
- [x] `new_device_recovers_history_with_phrase`: a second device of A, recovered from the
      phrase, reads every message A could read, through `GetHistory` and key backups.
- [x] `database_alone_reveals_no_message`: after the exchange, the server's database and
      files directory are scanned for the plaintexts, file names and file contents: none
      found.
- [x] `removed_member_reads_nothing_new`: after losing `VIEW_CHANNEL`, B's device gets no
      new message and could not decrypt one sent at the old epoch.
- [x] `commit_race_between_two_clients` resolves without losing a message.
- [x] `unread_and_mentions_follow_read_state` across two sessions of one account.
- [x] `granted_access_joins_and_loads_history_from_arrival`.
- [x] Voice keeps working while a catch-up of 5,000 events runs (relay p99 of the test under
      5 ms).

## T3.7 Server: file streams, quota and pacing

**Depends on:** T3.5. **Files:** `crates/server/src/{files,pacing}.rs`,
`crates/server/migrations/0004_files.sql`, `crates/server/tests/files.rs`,
`config.example.toml`.

Streams `0x02` and `0x03` of `03-protocol.md`, below the control stream in priority. Files
live in `data_dir/files/` named by BLAKE3 (hex), written to a temporary name and renamed
once checked. Keys `max_upload_mib` (25), `storage_quota_gib` (10) and
`max_transfer_mib_per_s` (decision D9). The limit is one bucket shared by every download of
the server.

- [x] `upload_checks_size_and_blake3`; a wrong hash or a short stream leaves no file.
- [x] `upload_requires_attach_files`; `download_requires_view_channel` of a message that
      references the file, checked on every request.
- [x] `quota_refuses_with_too_large` before reading the body.
- [x] `unreferenced_file_is_erased` after the last message using it is deleted, and an
      upload never sent in a message is erased after 24 hours.
- [x] `client_file_name_never_reaches_the_disk` (the server never gets one).
- [x] `transfer_is_paced`: a 4 MiB download with a 1 MiB/s limit takes 3.5 to 5 s (no fixed
      sleep, measured).
- [x] `concurrent_transfers_share_the_limit`: two downloads at once take as long together as
      their total at the limit.
- [x] `voice_relay_unaffected_by_transfer` over loopback (relay p99 under 5 ms).

## T3.8 Client: attachments and images

**Depends on:** T3.6, T3.7. **Files:** `crates/client-core/src/files.rs`,
`crates/e2e/src/media.rs`, `crates/client-core/tests/files.rs`.

The sender detects the type from the bytes (`infer`), strips metadata from JPEG, PNG and WebP
without re-encoding (`img-parts`), makes a WebP thumbnail of 800 px at most (`image`,
decision D8), encrypts file and thumbnail with fresh keys and uploads both; the message
carries the keys, name, type, size and dimensions. The receiver downloads, checks the hash
and decrypts, then checks the type again.

- [x] `jpeg_exif_is_removed` (a fixture with GPS tags, written by the test) and the pixels are
      unchanged.
- [x] `thumbnail_is_webp_800px` and keeps the aspect ratio.
- [x] `gif_stays_animated` (decision D15): a GIF is rewritten frame by frame with the `gif`
      crate (lossless, loop count kept, comments and other application extensions dropped);
      its thumbnail is the first frame; frames, delays and pixels are unchanged.
- [x] `gif_limits_hold` on the receiver: the frame headers are read with the `gif` crate
      without decoding pixels, and the walk stops as soon as a limit is passed: 8000 × 8000,
      5000 frames, frames × width × height × 4 under 256 MiB; past a limit only the
      first-frame thumbnail is shown (a file of thousands of tiny frames is in the test).
- [x] `decoding_limits_hold`: a 10000 × 10000 PNG header is refused without allocating it.
- [x] `svg_and_html_are_never_previewable`; a JPEG renamed `.png` is shown by content.
- [x] `upload_is_paced` by the client setting, one bucket for all uploads of the client;
      cancelling stops the stream.
- [x] `received_file_with_wrong_key_or_hash_fails` cleanly.

## T3.9 Desktop: chat pane

**Depends on:** T3.6 (T3.8 for attachments). **Files:** `apps/desktop/src/chat/`,
`apps/desktop/src-tauri/src/{chat,media}.rs`.

- [x] Clicking a channel opens its chat without joining voice; double-click still joins.
- [x] Message list with paging, author badges, edited marker, deleted placeholder; replies
      with a quote of the parent; mentions with `@` autocompletion of the channel's members.
- [x] Markdown without raw HTML and without images, with `react-markdown` (decision D10);
      links open in the system browser after a confirmation.
- [x] Edit and delete own messages; delete others' with `MANAGE_MESSAGES`.
- [x] Unread counts and mention counts in the channel tree; read when the chat is visible.
- [x] Typing indicator under the message list ("Alice is typing…", "Alice and Bob are
      typing…", "Several people are typing…"): sent at most every 3 s while the composer
      changes, shown for 5 s after the last one, cleared when that member's message arrives
      (decision D17).
- [x] Drafts: the composer's text and reply target are kept per channel when switching
      channels and across restarts, in the encrypted local store (never in `settings.json`),
      and erased once sent.
- [ ] Windows notification when a message mentions the user and the window is not focused
      or another channel is open. Checked first on Windows: if clicks on a toast reach the
      application, a click opens that channel; if not (the plugin reports actions on mobile
      only), a click brings vocal to the front and, when the window gains the focus within
      a minute of a notification, the channel of the latest notification opens. Setting
      "Notify on: mentions (default) / all messages / nothing"; the notification names the
      author and the channel, and shows the text only if "Show message text in
      notifications" is on (off by default, decision D18). No notification for the user's
      own messages or during catch-up of old ones.
- [x] GIFs up to 8 MiB play animated in the chat without opening them (the first-frame
      thumbnail shows while the file loads); larger ones show the thumbnail and play when
      clicked (decision D15). GIFs play only while visible (paused out of view); a setting
      "Play GIFs: always / on hover" defaults to always, and to on hover when the system asks
      for reduced motion.
- [x] Paste or drop images and files, with progress and cancel; thumbnails served by a
      `vocal-media` protocol from Rust (decision D11); CSP gains only `img-src vocal-media:`.
- [x] Every new color is a theme variable of T3.12's list (`chat` group), so
      `no_raw_colors_outside_theme` stays green.
- [x] Vitest: message list from events, unread counters, markdown refuses HTML, typing
      indicator expiry, draft kept across a channel switch.
- [x] Rust tests of the new commands against a real server.

## T3.10 Desktop: encryption screens

**Depends on:** T3.9. **Files:** `apps/desktop/src/e2e/`, `apps/desktop/src-tauri/src/{e2e,store_key}.rs`.

- [ ] First sign-in of an account: the phrase is shown once with the warning that it is the
      only way back to the history, then two words are typed back (decision D5).
- [ ] New device: enter the phrase; "I lost it" resets the identity after a confirmation
      that says what is lost and that the others will see a warning.
- [ ] Own devices list with revoke; members' safety codes from their context menu.
- [ ] Joins, removals and identity changes appear in the chat; sending is blocked in a
      channel with an unaccepted identity change until it is accepted.
- [ ] Local store key in the Credential Manager (`keyring`), never in a
      file; memory only on other systems, as for tokens.
- [ ] `docs/manual-tests.md`: M-11 to M-17 and P-02 (below) with status "to do".

## T3.11 Backup and restore

**Depends on:** T3.7. **Files:** `crates/server/src/backup.rs`, `crates/server/tests/backup.rs`,
`.github/workflows/ci.yml`, `docs/installation.md`.

- [x] `vocal-server backup <dir>` while the server runs: SQLite online backup of the database
      and a copy of the files it references, the external sender key and a manifest with the
      schema version; never the TLS key.
- [x] `vocal-server restore <dir>` with the server stopped (lock of T2.5), refuses a newer
      schema or a missing file, writes a new `history_id` and erases `mls_groups`,
      `mls_handshakes` and `mls_public_state` (decision D12).
- [x] `restore_round_trip`: messages and files come back; clients reconnecting to the
      restored server drop their sync position, the first one creates a new group per channel,
      the others join it, old messages stay readable through the key backups, and chatting
      goes on; the old local cache is kept apart under its `history_id`.
- [x] CI runs the backup and restore test on Linux (the `check` job already does with
      `cargo test`; the Docker image test also backs up and restores a container).
- [x] `docs/installation.md`: backup, restore, what a backup holds and that it reveals no
      message.

## T3.12 Desktop: themes

**Depends on:** phase 2 (independent of the chat tasks). **Files:** `apps/desktop/src/theme/`,
`apps/desktop/src/styles.css`, `apps/desktop/src-tauri/src/settings.rs`.

Every color of the interface becomes a CSS variable with a documented name (decision D16).

- [ ] Built-in themes: Dark (default), Light and High contrast.
- [ ] Simple customization: one or two accent colors on top of a built-in theme; hover,
      pressed and text-on-accent shades are derived from them.
- [ ] Full customization page: every variable with a color picker and a live preview,
      grouped (background, text, accent, status, chat), reset per color and for the whole theme.
- [ ] Export as formatted JSON (`format`, `version`, `name`, `base`, `colors`), and import
      that is checked before anything is applied: JSON of 64 KiB at most, known format and
      version, known base, known color names only, every value `#rrggbb` or `#rrggbbaa`;
      on any error nothing changes and the message names the first faulty key.
- [ ] Values are applied with `style.setProperty` only after validation, never as CSS text,
      so an imported file cannot inject CSS.
- [ ] A warning (not a refusal) when a checked pair is under 4.5:1: main text on each
      background, text on accent, status colors on the chat background. The derived
      text-on-accent color is black or white, whichever contrasts more.
- [ ] The chosen theme and the custom colors are saved in `settings.json` and go through the
      same validation when loaded; on error the base theme applies and a notice says so.
- [ ] `no_raw_colors_outside_theme`: a test fails on any hex, `rgb()` or `hsl()` color outside
      `src/theme/`, so every later interface task keeps the themes complete.
- [ ] Vitest: export then import gives the same theme; each validation rule refuses its case;
      an unknown key is refused; a missing color takes the base theme's value; a hand-edited
      `settings.json` with a bad color falls back to the base theme.

## T3.13 Desktop: running in the background

**Depends on:** phase 2 (the notification click needs T3.9). **Files:**
`apps/desktop/src-tauri/src/{tray,autostart}.rs`, `apps/desktop/src/settings/`.

Like Discord, closing the window keeps vocal running: voice, push-to-talk, chat and
notifications go on (decision D19).

- [ ] An icon in the Windows notification area (Tauri's `tray-icon`): a click shows the
      window; its menu has Open, Mute, Deafen and Quit; the icon shows a dot while a mention
      is unread.
- [ ] Closing the window hides it; setting "Close button: keep running in the background
      (default) / quit". The first time it hides, a notification says vocal is still running.
- [ ] Quit (tray menu, or the setting) leaves voice, disconnects cleanly and exits.
- [ ] Everything that must work while hidden runs in Rust, not in the webview (WebView2
      slows down or suspends the scripts of a hidden window): receiving chat events,
      deciding that a message mentions the user, showing the notification and the tray dot.
- [ ] Setting "Start with Windows" (off by default) with `tauri-plugin-autostart`; the
      entry passes `--hidden`, so only that start stays in the notification area (a normal
      launch shows the window), and it signs in with the saved token. The NSIS uninstaller
      removes the `HKCU\...\Run` entry.
- [ ] A second launch shows the running window (single instance, already in place since the
      `vocal://` links).
- [ ] Rust tests without a webview: close and quit logic (hide versus exit by setting); a
      mention event produces a notification request and the tray dot; `--hidden` keeps the
      window hidden; settings load and save of the new keys.

## T3.14 Phase report

**Depends on:** T3.10, T3.11, T3.12, T3.13. **Files:** `docs/phase-3-report.md`.

- [ ] Relay p99 with 10 clients, 3 speaking, while one uploads 25 MiB, compared with phase 2.
- [ ] Results of M-11 to M-17 and P-02 as reported; anything not run stays "to do".
- [ ] The friends' switch-over: what was missing, what they asked for.

## Manual tests added in this phase

- M-11: chat between two PCs: text, reply, mention, edit, delete, pasted image, a file.
- M-12: second device (or reinstall) recovered with the phrase; old messages readable.
- M-13: safety codes compared between two people; an identity reset shows the warning.
- M-14: backup on the real server, restore on a test machine, the application reconnects.
- M-15: a member offline for a day reconnects and gets everything back.
- M-16: an animated GIF plays in the chat on both PCs; a theme exported on one PC and
  imported on the other looks the same; a hand-broken theme file is refused.
- M-17: with the window closed (vocal in the notification area), voice and push-to-talk
  keep working; a mention from another PC shows a Windows notification and its click opens
  the channel; "Start with Windows" starts it hidden and signed in; the typing indicator appears and goes away.
- P-02: P-01 again with a real 25 MiB upload over Wi-Fi, pacing at its default, then off.

## Decisions

| Id | Question | Proposal |
| --- | --- | --- |
| D1 | Protocol version and field numbers | `PROTOCOL_VERSION` stays 1, changes additive; plaintext chat fields `reserved`; new encryption messages in 200 to 249 (30 to 39 is chat, 40 to 99 administration, 100 to 199 bots) |
| D2 | How a device enters a channel's MLS group | **by itself, with an external commit** from the group info the server keeps (the last committer uploads it). Every member's client accepts it only if the credential is certified by the account's identity key, and shows the join. Replaces "the next online member adds the user's devices" and key packages: no wait for someone to be online, no welcome routing, and the server still cannot add anyone, since it holds no identity key. Alternative: the spec's member adds with key packages |
| D3 | Can the server read handshakes? | yes: handshakes are MLS public messages, application messages are encrypted (openmls `MIXED_PLAINTEXT_WIRE_FORMAT_POLICY`: outgoing handshakes as public messages; application messages are always private in MLS). The server tracks each group with `openmls::PublicGroup`, refuses invalid commits and knows which devices to remove. It learns who is in which group, which the metadata already shows |
| D4 | MLS state storage | our own `StorageProvider` (client) and `PublicStorageProvider` (server) over a key/value table, written here (no code taken from `openmls_memory_storage`), because `openmls_sqlite_storage` pins `rusqlite` 0.37 and cannot link beside 0.44; `openmls` is pinned to an exact version, since its storage format is versioned and a change needs a migration of the stored state |
| D5 | Recovery phrase and identity | 24 BIP39 words; Argon2id (19 MiB, t = 2, fixed salt: the 256 bits of entropy are in the phrase) then HKDF give the identity key seed and the backup key, so the phrase alone restores both. Generated by the application at the account's first sign-in (the invitation page has no script), confirmed by typing two words back; shown once, as the spec says, and never kept by the application. Rejected: keeping it in the Credential Manager to show it again, since malware in the Windows session would then get the identity and the whole history |
| D6 | Second device certified by an existing device | not in phase 3: a new device is certified with the phrase. Approval from a signed-in device comes in phase 5 with phones |
| D7 | Stored message format | the row holds the MLS application message (content key and body hash) and the body ciphertext; an edit replaces both and the authors' key backups for that message id |
| D8 | Thumbnail encoder | `image` 0.25's WebP encoder (pure Rust, lossless only); if a thumbnail exceeds 300 KiB, it is stepped down to 400 px. No C `libwebp` |
| D9 | Pacing transfers (phase 1 P-01) | one token bucket per server for all downloads (server key `max_transfer_mib_per_s`, default 1, 0 = off) and one per client for all uploads (application setting, same default): 1 MiB/s (8 Mbit/s) stays under most home upload links, which carry uploads from friends and downloads from the home server; BBR in `quinn` is left aside (still experimental there); a limit that backs off when the voice round-trip time rises is a later option; P-02 measures voice with and without and settles the default |
| D10 | Markdown | `react-markdown` without raw HTML (its default) and with images disabled; links open in the system browser after a confirmation |
| D11 | Showing decrypted images in the webview | a `vocal-media://` protocol served from Rust (memory cache of decrypted thumbnails, type checked, `nosniff`); the webview never gets file keys |
| D12 | Restoring a backup while clients are ahead | the database holds a random `history_id`, sent in `HelloOk`; `restore` writes a new one and erases the MLS group state; a client that sees a change resets `after_seq` to 0, forgets its groups and keeps its old cache apart under the old `history_id` (ids and `seq` are reused after a restore); the first client creates a new group per channel (create once), the others join it; old messages stay readable through the key backups, which do not depend on the groups; messages newer than the backup stay readable in the old cache only |
| D13 | Unread counts across devices | `read_state(user_id, channel_id, last_read_seq)` on the server, set by `MarkRead`, pushed to the user's other sessions; mention counts from the clear `mentions` ids |
| D14 | Local message cache | a `rusqlite` 0.44 file in the application data folder; each value encrypted with AES-256-GCM under a 32-byte key kept in the Credential Manager |
| D15 | Animated GIFs | shown animated in the chat without opening them; GIFs are not re-encoded to WebP (`image` cannot write animated WebP), they are rewritten losslessly to drop metadata, with a first-frame WebP thumbnail for loading and for GIFs over 8 MiB |
| D16 | Themes | built-in Dark, Light and High contrast; one or two accent colors; a full page for every color; JSON import and export with strict validation before applying; themes hold colors only (no fonts, images or CSS), so a shared theme file cannot run or load anything |
| D17 | Typing indicator | an ephemeral control message relayed to the channel's online viewers, never stored; the server learns who types where and when, the same kind of metadata as message times |
| D18 | Mention notifications | `tauri-plugin-notification` 2 (MIT OR Apache-2.0); the text stays out of notifications by default, because Windows keeps notifications in its notification center outside the encrypted store; the author and channel names stay there too, the same kind of metadata the server already sees; "nothing" leaves no trace |
| D19 | Running in the background | closing the window hides it to the notification area by default, as Discord does; quitting is in the tray menu or chosen as the close button's action; "Start with Windows" is opt-in |

**End of phase:** the four checks of the roadmap pass (absent member, new device with the
phrase, database alone, restore), M-11 to M-17 and P-02 reported, and the friends use vocal
instead of TeamSpeak.
