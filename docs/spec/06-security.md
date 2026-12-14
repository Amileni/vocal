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

## Files and interface (phase 3)

- Type detected from the content. SVG and HTML: never displayed, only downloaded.
- Metadata removed from images without re-encoding them; thumbnail re-encoded as WebP, 800 px.
- The client's file name is never used as a path.
- Markdown without raw HTML. Strict CSP in the webview, no remote content loaded
  automatically. Tauri commands limited to the strict minimum.

## Logs

Never a password, token, invitation or message content.
