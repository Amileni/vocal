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
| Decoded image | 8000 × 8000 pixels, 64 MiB of memory |

## End-to-end chat encryption (phase 3)

Goal: someone who controls the server (its administrator, or an attacker with the database or
a backup) cannot read messages or files, and cannot silently add a reader to a channel.

- Protocol: MLS (RFC 9420) with the `openmls` crate (MIT), ciphersuite
  `MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519`. One MLS group per text channel. The server is
  only the delivery service: it orders handshake messages per group, stores ciphertext and
  hands out key packages. It is never a member of a group.
- Identity: each account has an Ed25519 identity key, created by its first device. Each device
  has its own MLS signature key, certified by the identity key (by an existing device, or by
  the recovery phrase below). A client refuses a device that the identity key did not certify.
- Verification: the application shows a short safety code for each account (from its identity
  key) that two people can compare. A change of identity key is shown in the channel as a
  warning, and the client does not encrypt to it until the user accepts it.
- Membership follows `VIEW_CHANNEL`. When access is granted, the next online member's client
  adds the user's devices (the server cannot add anyone). When access is revoked or an account
  disabled, the server proposes the removal as an MLS external sender and the next online
  member's client commits it. Every add and removal is shown in the channel.
- Each message body is encrypted with a random 256-bit content key (AES-256-GCM); the MLS
  application message carries the content key and the ciphertext's hash. Edits are new
  ciphertexts; a deletion empties the stored row as before.
- History: a member reads the messages sent after its arrival in the channel. The account's
  recovery phrase (24 words, shown once when the account is created) derives a backup key
  (Argon2id, then HKDF); each client uploads the content keys it receives, encrypted with
  that key, so a new device recovers the identity and the whole history of the account.
  Lost phrase and lost devices: the history is lost; the server cannot help.
- Files: encrypted by the sending client with a random key sent in the message. The server
  only checks size and quota. Type detection, metadata removal and the thumbnail are done by
  the sending client; the receiving client checks the type again before displaying.
- Visible to the server: account, channel, author, times, sizes, `reply_to`, and the ids of
  mentioned users (needed for unread counts and notifications). Never the text, file names or
  file contents.
- Local storage: keys in the Windows Credential Manager (DPAPI); the local message cache is
  encrypted with a key kept there.
- Voice is not end-to-end encrypted: it is protected by QUIC/TLS, and the server never decodes
  it, but could.

## Files and interface (phase 3)

- Type detected from the content, by the clients (see above). SVG and HTML: never displayed,
  only downloaded.
- Metadata removed from images without re-encoding them, by the sending client; thumbnail
  re-encoded as WebP, 800 px, by the sending client.
- The client's file name is never used as a path.
- Markdown without raw HTML. Strict CSP in the webview, no remote content loaded
  automatically. Tauri commands limited to the strict minimum.

## Logs

Never a password, token, invitation or message content.
