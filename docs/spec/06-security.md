# Security

The server is exposed to the Internet. Every input is hostile.

## Transport

- TLS everywhere. There is no "accept any certificate" option.
- With a public certificate: standard name verification.
- With the self-signed certificate: the server logs its SHA-256 fingerprint and the client
  requires it (`--fingerprint`, then remembered).
- `tls_cert` and `tls_key` are reloaded when the file changes (checked every 60 s).

## Accounts (phase 2)

- Username: 3 to 32 characters `[a-z0-9_.-]`. Password: 10 to 128 characters.
- Argon2id: 19 MiB memory, 2 iterations, parallelism 1.
- Session token: 32 random bytes, stored hashed (SHA-256), 90 days sliding, revocable.
  On Windows: Credential Manager.
- Invitation: 32 bytes, single use, 7 days.
- 5 failures per minute per (IP, username) pair, then temporary refusal. Same message and
  same response time for an unknown account.
- First administrator: single-use code shown at first startup.

## Limits

| Item | Limit |
| --- | --- |
| Concurrent unauthenticated connections | 20 |
| Control messages | 30 per second per session |
| Message text | 4000 characters |
| File | 25 MiB (configurable) |
| Profile picture | 64 KiB |
| Profile changes | 5 per minute per account |
| Decoded image | 8000 × 8000 pixels, 64 MiB of memory |

## End-to-end chat encryption (phase 3)

Goal: someone who controls the server (its administrator, or an attacker with the database or
a backup) cannot read messages or files, and cannot silently add a reader to a channel.

- Protocol: MLS (RFC 9420) with the `openmls` crate (MIT), ciphersuite
  `MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519`. One MLS group per text channel. The server is
  only the delivery service: it orders handshake messages per group, stores ciphertext and
  keeps each group's latest group info. It is never a member of a group.
- Handshakes (commits, proposals) are MLS public messages; application messages are always
  encrypted. The server tracks each group with an `openmls` `PublicGroup`, refuses invalid
  commits and knows which devices are in which group, which the metadata already shows.
- Identity: each account has an Ed25519 identity key, derived from its account secret (below). Each
  device has its own MLS signature key, certified by the identity key: the certificate
  (`DeviceCertificate` in `vocal.proto`) is the identity of the device's MLS basic credential.
  In phase 3 a new device is certified with the chat password; approval from a signed-in
  device comes in phase 5. A client refuses a member whose credential the identity key did not
  certify, and checks it against the identity key it has already pinned for that account,
  never against a key given with the join.
- Verification: the application shows a short safety code for each account (12 groups of 5
  digits, from its identity key) that two people can compare. A change of identity key
  (`ResetIdentity`) revokes the account's other devices and is shown in every channel as a
  warning; the client does not send in a channel with an unaccepted change until the user
  accepts it.
- Membership follows `VIEW_CHANNEL`. A device that can see a channel enters its group by
  itself, with an MLS external commit from the group info the server keeps (the last
  committer uploads it with its commit); if the channel has no group yet, the device creates
  it. Every member's client checks the joiner's certificate and shows the join. The server
  cannot add anyone, since it holds no identity key. When access is revoked, an account
  disabled or a device revoked, the server proposes the removal of each device concerned as an
  MLS external sender; while a proposal is pending the server refuses application messages,
  so the next client that sends commits it first. Every join and removal is shown in the
  channel.
- Each message body is encrypted with a random 256-bit content key (AES-256-GCM, fresh key and
  nonce); the MLS application message carries the content key and the ciphertext's BLAKE3
  hash. The stored row holds both; an edit replaces both, and the key backups of that message.
  A deletion empties the stored row as before.
- Byte layouts, every AES-256-GCM ciphertext (message body, key backup, file, thumbnail):
  `nonce (12 random bytes) || ciphertext || tag (16 bytes)`. Associated data: none for a
  message body or a file (each key encrypts one plaintext only), the message id then the
  channel id (two big-endian `u64`) for a key backup.
- Account secret: 32 random bytes made by the application at the account's first sign-in. It
  derives, with Argon2id (19 MiB, 2 iterations, parallelism 1, fixed salt: the entropy is in
  the secret) then HKDF, the identity key and a backup key. It never changes while the
  identity lasts. Each unlocked device keeps it in its encrypted local store.
- Chat password: chosen by the user at the first sign-in, it seals the account secret, and the
  server keeps the sealed secret for new devices (see "Chat password" below).
- History: a member reads the messages sent after its arrival in the channel. Each client
  uploads, for every message it decrypts, a `KeyBackupPayload` (the content key, the body hash,
  and the author's user id and device key as MLS authenticated them) encrypted with the backup
  key, so a new device recovers the identity and the whole history of the account. A device
  reading a message from its backup checks the author and the ciphertext's hash against the
  backup, never against the server's clear metadata alone.
- Restoring a backup changes the server's `history_id` and erases the MLS group state;
  clients create or join new groups and keep reading old messages through the key backups.
- Files: encrypted by the sending client with a random key sent in the message, in one
  AES-256-GCM pass (25 MiB at most). The receiver decrypts in memory and shows or writes
  nothing before the tag is checked. The server only checks size, BLAKE3 and quota. Type detection, metadata removal and the thumbnail are
  done by the sending client; the receiving client checks the type again before displaying.
- Visible to the server: account, channel, author and author device, times, sizes,
  `reply_to`, the ids of mentioned users (needed for unread counts and notifications), read
  positions, who types where, and group membership. Never the text, file names, file types or
  file contents.
- Local storage: identity, MLS state, messages and drafts live in a local SQLite file whose
  values are encrypted (AES-256-GCM) with a 32-byte key kept in the Windows Credential
  Manager (DPAPI).
- Voice is not end-to-end encrypted: it is protected by QUIC/TLS, and the server never decodes
  it, but could.

### Chat password

- 10 to 128 characters, compared in Unicode form NFC, with a `zxcvbn` score of 3 at least
  (about 10^8 guesses), counted without the account's names and the server's host: PINs, common
  passwords and passwords made of these names are refused.
- It never leaves the device. It must not be the account password, which the server receives
  at each sign-in: the client refuses it when it knows it, that is until the application
  restarts after a sign-in with the password; the screens say so in any case.
- Sealing key: Argon2id (128 MiB, 4 iterations, parallelism 1, 16 random bytes of salt). The
  server cannot lower these parameters: the version byte fixes them.
- Sealed secret: `version (1) || salt (16) || nonce (12) || ciphertext (32) || tag (16)`,
  AES-256-GCM, associated data `"vocal-sealed-secret-v1" || user_id (u64 big-endian)`.
- The server returns it only to its own account. After opening it, the client checks that it
  gives the account's registered identity key.
- Changing the password seals the same secret again: identity, history and devices stay. An
  unlocked device does it without the old password, since it keeps the secret.
- Stolen device: whoever can open its system session has the identity key, and can certify
  another device with a session of the account even once the stolen one is revoked. Revoking
  is enough for a device lost while locked; otherwise reset the identity from another device.
- Forgotten password with no unlocked device: `ResetIdentity`, with a new secret and a new
  password; the history sealed for the old secret is lost. The server cannot help.
- Accounts of 0.3.0-rc.1 have a recovery phrase (24 BIP39 English words) instead: it encodes
  their account secret. The phrase is still accepted, sets a chat password without changing
  the identity, and keeps working afterwards. New accounts get no phrase.

What this costs, compared with the phrase: the phrase held 256 bits and could not be guessed.
Whoever controls the server (or steals the database, a backup, an account's password or a
sign-in token saved on a device) can try chat passwords on the sealed secret, offline and for
as long as they want. Each try costs 128 MiB and about half a second of one processor core, so
a password of a few unrelated words holds; a six-digit PIN would fall in days on one core and
in hours on a few machines, which is why there is none: no attempt counter helps when the
server itself is the attacker. A password change does not protect against someone who kept the
earlier sealed secret: if the old password was weak or is known to someone else, reset the
identity.

## Files and interface (phase 3)

- Type detected from the content, by the clients (see above). SVG and HTML: never displayed,
  only downloaded.
- Metadata removed from images without re-encoding them, by the sending client; thumbnail
  re-encoded as WebP, 800 px, by the sending client.
- The client's file name is never used as a path.
- Markdown without raw HTML. Strict CSP in the webview, no remote content loaded
  automatically. Tauri commands limited to the strict minimum.

## Profiles (phase 3.5)

- Display names, personal messages and profile pictures are not end-to-end encrypted: like
  usernames, they show everywhere at once, before the chat is unlocked and for absent people. Whoever controls
  the server reads them.
- Any member can list the active accounts with `GetProfiles`, since ids follow each other, and
  who may see a channel it sees with `ListMembers`;
  before, a member only saw the people it met. Accepted among people invited to one server;
  disabled accounts are left out.
- The server never decodes a picture. It comes from another member: the receiving client checks
  its hash, type, size and dimensions before it shows it.
- A display name or a new username that another account shows or signs in with is refused, so
  nobody passes for someone else by copying a name. Lookalike letters of other alphabets are not detected.
- A display name or a personal message cannot hold line breaks, control characters or
  bidirectional controls, so it cannot pass for other parts of the interface.

## Logs

Never a password, token, invitation, personal message or message content; from phase 3 also never a file
name, file content, content key, chat password, account secret, recovery phrase or
identity key, on either side.
