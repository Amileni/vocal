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
member of the channel who is not deafened.

Datagram send buffer: 16 KiB, oldest dropped first. Voice is never retransmitted or queued.

## Files (phase 3)

- Upload: type `0x02`, one `UploadRequest` frame, reply `UploadAccepted` or `Error`, then
  exactly `size` bytes; the server checks size and BLAKE3 and replies `UploadDone`.
- Download: type `0x03`, one `DownloadRequest` frame, reply `DownloadHeader` then the bytes.
  Permissions are checked on every request.

## Catch-up (phase 3)

Every message creation, edit or deletion adds an event with an increasing `seq` number,
global to the server. The client keeps the last applied `seq` and sends `Sync { after_seq }`
after authentication. The server replies in batches of 500 (`has_more`), filtered by current
permissions, then pushes live events.

Message events carry ciphertext only (`06-security.md`); MLS handshake messages of a channel
are events too, so a client applies them in order before the messages of the next epoch.

Newly granted access to a channel does not replay old `seq` values: the client then loads the
history with `GetHistory`. Revoked access removes the channel from the local cache.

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
case), `429` more than 10 attempts in a minute from one client IP. Every response carries a
strict `Content-Security-Policy` (no script, inline style allowed by its hash only),
`Referrer-Policy: no-referrer` and `Cache-Control: no-store`.

At startup, while no enabled account belongs to Administrator, the server keeps a single-use
invitation into Administrator in `data_dir/first-admin.url` (mode 0600) and logs only that
path; the file is deleted once used.

HTTP listens behind a reverse proxy that terminates HTTPS. Per-IP limits use
`X-Forwarded-For` only if the connection comes from a proxy listed in `trusted_proxies`
(configuration key added in phase 2).
