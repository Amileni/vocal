# Protocol (version 1)

## QUIC connection

- ALPN: `vocal/1`. TLS 1.3. UDP port 4433 by default.
- Keep-alive 5 s, idle timeout 15 s.
- Client-side reconnection: 0.5 s, 1 s, 2 s, 4 s, 8 s, then every 10 s, with ±20 % jitter.
  An authentication refusal stops the attempts.

## Streams

The first byte sent on a bidirectional stream opened by the client gives its type:

| Byte | Stream | Phase |
| --- | --- | --- |
| `0x01` | control (only one per connection, high priority) | 1 |
| `0x02` | file upload (low priority) | 3 |
| `0x03` | file download (low priority) | 3 |

Unknown type: the server resets the stream.

On the control stream, each message is a big-endian `u32` (length) followed by the protobuf
`ClientMessage` or `ServerMessage`. Maximum length: 1 MiB; above that, close the connection.

Required order: `Hello`, then an authentication, then everything else. Any other message
before authentication closes the connection. Authentication timeout: 10 s.

## Compatibility

Never reuse or renumber a field of `vocal.proto`: use `reserved`.
An incompatible change increments `PROTOCOL_VERSION` and the ALPN.

## Voice: QUIC datagrams

Big-endian integers. Opus payload: 1 to 1000 bytes.

Client → server (8-byte header):

| Bytes | Field |
| --- | --- |
| 0 | version = 1 |
| 1 | flags: `0x01` end of talk spurt, `0x02` stereo; unknown bits ignored |
| 2..4 | `u16` sequence number, +1 per packet, wraps |
| 4..8 | `u32` timestamp in 48 kHz samples, wraps |

Server → client (12 bytes): the same 8 bytes, then the sender's `u32` session id (bytes
8..12). The sender is derived from the connection, never from the received packet.

## Relay rules

The server drops the packet, without closing the connection, if: version ≠ 1; payload empty
or > 1000 bytes; sender not in a channel, without the `SPEAK` permission or muted by the
server; more than 250 datagrams in the last second. Otherwise it sends it to every other
member of the channel who is not deafened. A deafened client sends no voice, muted or not.

Datagram send buffer: 16 KiB, oldest dropped first. Voice is never retransmitted or queued.

## Files (phase 3)

Files are encrypted by the sending client (`06-security.md`): the server receives neither
their name nor their type, only encrypted bytes. A thumbnail is a file of its own.

Frames on a file stream are `ClientMessage` and `ServerMessage` frames, as on the control
stream, with `request_id` 0. At most 4 file streams are open at once on a connection; more
are reset. The client runs at most 3 transfers at once and makes the others wait.

- Upload: type `0x02`, one `UploadRequest { channel_id, size, blake3 }` frame (needs
  `ATTACH_FILES` in the channel; size and quota checked before any byte is read), reply
  `UploadAccepted` or `Error`, then exactly `size` bytes and the end of the stream; the
  server checks size and BLAKE3 of the encrypted bytes and replies `UploadDone { file_id }`.
  `size` is at most `max_upload_mib` MiB plus 28 bytes (nonce and tag), else `TOO_LARGE`;
  uploads in progress count against the quota. Fewer or more bytes than `size`, or another
  hash: `BAD_REQUEST`, and nothing is kept. The same bytes again in the same channel give the
  same `file_id`; in another channel, `CONFLICT`.
- Download: type `0x03`, one `DownloadRequest { file_id }` frame, reply
  `DownloadHeader { size }` then the bytes. Needs `VIEW_CHANNEL` in the channel of a message
  that refers to the file, checked on every request; otherwise `NOT_FOUND`.
- `SendMessage.file_ids` (20 at most) must be files uploaded in the message's channel, else
  `BAD_REQUEST`.
- Transfers are below the control stream in priority and paced (decision D9 of the phase 3
  plan): one token bucket per server for all downloads, one per client for all uploads.
- An uploaded file that no message refers to after 24 hours is erased, and so is a file whose
  last message is deleted.

## Chat (phase 3)

Chat messages are end-to-end encrypted (`06-security.md`). `SendMessage` and `EditMessage`
carry an MLS application message (`mls_message`, holding a `SealedContentKey`) and the body
ciphertext (`ciphertext`, an encrypted `MessageContent`); the server never receives a
plaintext body. `reply_to` (same channel), `mentions` (user ids) and `file_ids` stay in clear.

| Request | Needs | Reply |
| --- | --- | --- |
| `SendMessage` | `SEND_MESSAGES` (and `ATTACH_FILES` with `file_ids`) | the `MessageEvent`, `request_id` echoed |
| `EditMessage` | being the author | the `MessageEvent` |
| `DeleteMessage` | being the author, or `MANAGE_MESSAGES` | the `MessageEvent` (`deleted`, payloads emptied) |
| `GetHistory` | `VIEW_CHANNEL` | `History`, messages since the user's arrival in the channel |
| `Typing` | `SEND_MESSAGES` | none: `TypingEvent` to the channel's other online viewers |
| `MarkRead` | `VIEW_CHANNEL` | `Ok`; `ReadState` pushed to the user's other sessions |
| `GetReadState` | | `ReadState` |

A hidden or unknown channel or message answers `NOT_FOUND`; a ciphertext over 16 KiB or a
text over 4000 characters (checked by clients) answers `TOO_LARGE`. An application message is
accepted only at the group's current epoch and while no proposal is pending; otherwise
`CONFLICT`, and the client commits or catches up, then sends again.

`History` messages carry, in `key_backup`, the requester's own backup of each content key, so
a new device reads them without the MLS group state.

`Typing` is never stored and never gets a `seq`; more than one per channel every 2 s from a
session is dropped. Clients send it at most every 3 s while the composer changes and show it
for 5 s after the last one.

## Catch-up (phase 3)

Every message creation, edit or deletion, every accepted MLS commit, every proposal of the
server and every identity change adds an event with an increasing `seq` number, global to
the server (`MessageEvent`, exactly one of `message`, `handshake`, `identity_change`). The
client keeps the last applied `seq` and sends `Sync { after_seq }` after authentication. The
server replies in batches of 500 (`has_more`, `last_seq`), filtered by current permissions,
then pushes live events. A session gets live chat events only once a `Sync` has answered
`has_more = false`; before that, new events reach it in its next batch, so it never sees a
`seq` ahead of a batch nor the same event twice. Identity changes are seen by every account.

Message events carry ciphertext only; MLS handshakes of a channel are events too, so a client
that applies events in `seq` order always holds the epoch of the next application message
and never needs old epoch secrets.

Newly granted access to a channel does not replay old `seq` values: the client joins the
channel's group and loads the history with `GetHistory`. Revoked access removes the channel
from the local cache.

`HelloOk.history_id` (16 random bytes) changes when a backup is restored. A client that sees
a new value resets `after_seq` to 0, forgets its MLS groups and keeps its old local cache
apart under the old value (decision D12 of the phase 3 plan).

## End-to-end encryption (phase 3)

| Request | Reply |
| --- | --- |
| `RegisterIdentity { public_key, sealed_secret }` | `Ok`; same key again: `Ok`; another key: `CONFLICT` |
| `ResetIdentity { public_key, sealed_secret }` | `Ok`; the sealed secret is replaced, the account's other devices are revoked, an `IdentityChange` event is added |
| `GetSealedSecret` | `SealedSecret`, the account's own; empty: no chat password |
| `PutSealedSecret { public_key, sealed_secret }` | `Ok`; `public_key` is not the registered identity key: `CONFLICT`; empty: `BAD_REQUEST` |
| `RegisterDevice { certificate, name }` | `DeviceRegistered`; certificate not signed by the account's identity key, or revoked: `FORBIDDEN` |
| `ListDevices` / `RevokeDevice { device_id }` | `DeviceList` / `Ok` (own devices only) |
| `GetIdentities { user_ids }` | `Identities` |
| `CreateGroup { channel_id, group_info }` | `Ok` at epoch 0; the group exists: `CONFLICT` |
| `GetGroupInfo { channel_id }` | `GroupInfo`; no group yet: `NOT_FOUND` |
| `Commit { channel_id, epoch, commit, group_info }` | `Ok`, and an `MlsHandshake` event; stale epoch, missing pending proposal or group info that does not match: `CONFLICT` |
| `PutKeyBackups { backups }` | `Ok`; a backup replaces the user's previous one for that message; a backup of a message the user cannot read is skipped; more than 500 backups or one over 1 KiB: `TOO_LARGE` |

A sealed secret is 256 bytes at most (`TOO_LARGE`). It is optional in `RegisterIdentity` and
`ResetIdentity`, for clients of 0.3.0-rc.1. A server of that version answers
`GetSealedSecret` with `BAD_REQUEST`; a client asks before it creates or resets an identity,
since that server would drop the sealed secret silently, and refuses to go on.

Every MLS request needs `VIEW_CHANNEL` in the channel and a registered, non-revoked device on
the session: after each sign-in the client sends `RegisterDevice` with its certificate, which
binds the device to that connection (a known certificate gives back its existing id; a
revoked one is refused). `PublicGroup` knows nothing
of accounts, so the server also checks credentials itself:

- `RegisterDevice`: the certificate's `user_id` is the session's account and its signature
  verifies with that account's identity key; otherwise `FORBIDDEN`.
- External commit (join): the new leaf's credential is the certificate of the session's own
  device, registered and not revoked, so a revoked device key cannot come back.
- Other commits: the sender's leaf is the session's device, with the certificate it
  registered last. After `ResetIdentity`, the device kept registers its new certificate and
  rejoins each of its groups by external commit, removing its former leaf; until then its
  member commits are `FORBIDDEN`.
- Group infos (`CreateGroup`, `Commit`) must carry the ratchet tree and the external public
  key, since members join only by external commit.
- `CreateGroup`: the group's only leaf is the session's device and the group carries the
  server's external sender, and nothing else, as its external senders. The ciphersuite must
  be `MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519`, for group infos too.
- Proposals in a commit: only removals proposed by the server, committed by reference; in
  an external commit, `ExternalInit` and the removal of the joiner's own former leaf (same
  device key). Any other removal is `FORBIDDEN`, any other proposal `BAD_REQUEST`.
- `SendMessage` and `EditMessage` need a registered device too (`FORBIDDEN` otherwise); the
  message is stored with its `author_device_id`.

Handshakes are MLS public messages and the server tracks each group with an
`openmls` `PublicGroup`; it checks that a commit applies to the current epoch, includes every
pending proposal, and that the group info sent with it matches the epoch and tree it creates.
An external commit cannot refer to proposals (RFC 9420), so it is accepted with removals
pending; the server then proposes them again on the new epoch, and the next member commit
must include them.
Two commits on one epoch: the first wins, the second gets `CONFLICT`, applies the winner's
commit from the events and tries again. `AuthOk.mls_external_sender` is the server's external
sender, put in every group, with which it proposes removals.

## Channels (phase 2)

Channels come from the database (ids 1 to 3 at creation: "Lobby" `Voice`, "Low latency",
"Music"; decision D5). `ServerState` holds only the channels the user can see
(`VIEW_CHANNEL`), in tree order (each channel followed by its sub-channels, siblings by
`position`), with `my_permissions` resolved for that user. Members are all listed; a member in
a channel the viewer cannot see appears with `channel_id = 0`, in `ServerState` and in
`VoiceState` events. `VoiceState.badges` lists the member's groups other than Everyone, by
group position; `color` is `#rrggbb` or empty.

- `JoinVoice` to an unknown or hidden channel: `Error { NOT_FOUND }`; to a visible channel
  without `JOIN_VOICE`: `Error { FORBIDDEN }`.
- Voice from a member without `SPEAK` in its channel is dropped.
- When permissions are reloaded, a member who can no longer see or join its channel leaves it
  (a `VoiceState` with `channel_id = 0`), sessions of disabled accounts and revoked tokens are
  closed (code 2), and every member gets a new `ServerState`.

## Profiles (phase 3.5)

An account shows a display name, a personal message and a picture. They are in every
`VoiceState` of its sessions (`display_name`, `personal_message`, `avatar_hash`), whatever the channel.

- `SetProfile { personal_message, avatar, display_name }`: an absent field is unchanged, an empty one
  removed; reply `Ok`, and every member gets a `VoiceState` for each session of the account.
  Everything is stored or nothing. At most 5 changes a minute per account
  (`Error { RATE_LIMITED }`); a refused request does not count, except for a name already
  taken.
  - `personal_message`: 80 characters (Unicode scalar values) at most, on one line. Spaces at
    both ends are removed. Line breaks, control characters and bidirectional controls:
    `BAD_REQUEST`.
  - `avatar`: a JPEG of 256 × 256 pixels, 64 KiB at most (`TOO_LARGE`). The server checks only
    the size and the first bytes (`BAD_REQUEST`), never the pixels: the receiving client does.
  - `display_name`: shown instead of the username, which only serves to sign in. Same rules as
    the personal message, with 32 characters at most; empty, the username is shown again. A name
    that another account shows or signs in with is refused (`BAD_REQUEST`): neither case,
    spaces, invisible characters nor the way an accent is written make a difference. A new
    account cannot take such a name as its username either. A server older than this field ignores
    it.
- `GetProfiles { user_ids }`: `Profiles`, for present and absent accounts alike; 100 ids at most
  (`BAD_REQUEST`). Unknown and disabled accounts are left out.
- `GetAvatar { hash }`: `Avatar { data }`, by the BLAKE3 of the picture; `NOT_FOUND` when no
  active account shows it any more.

- `ListMembers { channel_id }`: `Profiles` of the active accounts that may see the channel,
  connected or not, by name: who can be mentioned there. `NOT_FOUND` for a channel the requester
  cannot see.

An older server answers `BAD_REQUEST` to these requests; one from 0.3.0-rc.2 only to
`ListMembers`, and the client then offers the connected members.

## Kick

`Kick { session_id, scope }` needs `KICK_MOVE` (`Error { FORBIDDEN }` otherwise, whether or
not the session exists); only an administrator may kick an administrator. It is not a ban:
the person may join or sign in again.

- `KICK_SCOPE_CHANNEL`: the session leaves its voice channel (`VoiceState` with
  `channel_id = 0`) and gets a `Kicked { by }` event; its client stops the audio and does not
  rejoin after a reconnection. The `Ok` of a `JoinVoice` and `Kicked` arrive in the order the
  server applied them, so the last one read says whether the client is in. Outside voice, or in a channel the kicker cannot see:
  `NOT_FOUND`.
- `KICK_SCOPE_SERVER`: the connection is closed with code 7, the reason being the kicker's
  display name. The session token stays valid; the client does not reconnect by itself.
  Clients older than this close code take it for a lost connection and reconnect.
- One's own session, or no scope: `BAD_REQUEST`; unknown session: `NOT_FOUND`.

## Authentication (phase 2)

- `PasswordAuth { username, password, device_name }`: on success `AuthOk` carries a new
  32-byte session token, kept by the client; the server stores its SHA-256 only.
- `TokenAuth { token }`: `AuthOk.token` stays empty; each use pushes the expiry back to 90 days.
- Any refusal (unknown user, wrong password, disabled account, unknown or expired token) is the
  same `Error { AUTH_FAILED }`, then the connection closes. After 5 failures in a minute for
  one (IP, username) pair, the next attempts get `RATE_LIMITED`.
- `Logout` (after authentication): revokes the token of the current session, replies `Ok`,
  then the server closes the connection.
- `DevAuth` (field 11) and the `0x7F` test sink of phase 1 are removed.
- `CreateInvite` (after authentication, needs `MANAGE_USERS`): replies
  `InviteCreated { url, expires_at_ms }`, a single-use link valid 7 days that creates a Member
  account; without the permission, `Error { FORBIDDEN }`.

## Channel administration

`CreateChannel { parent_id, name, profile, bitrate_kbps }`,
`UpdateChannel { channel_id, name, profile, bitrate_kbps }` (replaces every setting) and `DeleteChannel { channel_id }` need `MANAGE_CHANNELS` and reply
`Ok`, `FORBIDDEN`, `NOT_FOUND` (unknown channel or parent) or `BAD_REQUEST` (name, profile,
bitrate or depth). Sub-channels go one level deep: a new channel is at the top or in a top
channel. Deeper ones made before this limit stay and can still be changed or deleted.
Every session then gets a new `ServerState` on the same connection: clients keep the chat they
have loaded and drop the channels that are gone. Deleting a channel deletes its sub-channels,
messages, events and encrypted group; members in voice there leave it, and the bytes of its
files go with the next hourly sweep. The ids of a deleted channel and of its messages are never
used again.

## HTTP (phase 2)

| Route | Purpose |
| --- | --- |
| `GET /healthz` | `200` if the server and the database respond |
| `GET /invite/{token}` | page: account creation and download link |
| `POST /api/v1/invites/redeem` | `{token, username, password}` → `201` |
| `GET /download` | redirects to `download_url`, `404` if it is empty |
| `GET /source` | redirects to the source code of the running version (AGPL-3.0): its release tag, or the repository for a local build |

`POST /api/v1/invites/redeem` takes JSON (`Content-Type: application/json`, answers
`201 {"user_id": n}` or `{"error": "..."}`) or the invitation page's form
(`application/x-www-form-urlencoded`, answers an HTML page). Status codes: `201` created,
`400` malformed request or username/password outside the limits of `06-security.md`, `404`
unknown, used or expired invitation (not told apart), `409` username taken (compared without
case), `429` more than 10 attempts in a minute from one client IP. When the username or the
password is refused, the page gives the form back with the message under that field and the
username kept, never the password; the invitation is not used up. Every response carries a
strict `Content-Security-Policy` (no script, inline style allowed by its hash only),
`Referrer-Policy: no-referrer` and `Cache-Control: no-store`.

At startup, while no enabled account belongs to Administrator, the server keeps a single-use
invitation into Administrator in `data_dir/first-admin.url` (mode 0600) and logs only that
path; the file is deleted once used.

HTTP listens behind a reverse proxy that terminates HTTPS. Per-IP limits use
`X-Forwarded-For` only if the connection comes from a proxy listed in `trusted_proxies`
(configuration key added in phase 2).
