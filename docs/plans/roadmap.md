# Phases 2 to 6

Before each phase, detail `docs/plans/phase-N.md` in the format of phase 1.

| Phase | Content | Done when |
| --- | --- | --- |
| 2 Usable voice | link to the source code in "About" and on the invitation page (AGPL); SQLite and migrations; accounts, sessions, invitations, web page; persistent channels; Administrator, Everyone, Member groups; Tauri application (channels, who is speaking, PTT and voice activity detection, audio settings, per-person volume); audio processing; signed installer and updates; removal of `DevAuth` and of the `0x7F` sink | a friend installs and talks in less than 5 min; M-03 < 60 ms |
| 3 Full chat | messages, editing, deletion, replies, mentions, unread; `Sync` catch-up; images and files with quota; end-to-end encryption (MLS, device verification, recovery phrase); backup and restore | an absent member gets everything back; a new device gets the history back with the recovery phrase; the database alone reveals no message; restore tested. **Friends switch over** |
| 4 Groups and administration | cumulative groups with badges, per-channel permissions, administration panel (protobuf messages 40 to 99), audit log, Moderator and Guest | every case of `05` passes; no action possible without the permission, tested on the server side |
| 5 Android | PWA (chat and photos, MLS compiled to WebAssembly, keys not extractable from the browser), WebSocket carrying the same protobuf messages, Web Push with an all / mentions (default) / nothing setting | message and notification received on a real phone |
| 6 Bots | bots are MLS members of their channels with their own device; incoming webhooks (shown as not end-to-end encrypted), token API, Rust SDK, "/" commands, own identity and permissions, rate limits | a sample bot in a separate container answers a command |
| 7 Plugins | client plugins in a WebAssembly sandbox: audio stages (capture and playback chains) and interface panels; declared permissions, installed per user; server plugins considered after | a sample audio plugin and a sample panel load without changing the application |

## Ideas kept for later

- Emoji reactions on messages, in a later features phase.
- History search, done by the client on its decrypted local cache (the server cannot search
  end-to-end encrypted messages).
- Pinned messages per channel.

## Open questions before the phase concerned

- Phase 2: final name, icon, update signing keys.
- Phase 4: should the channels and permissions of the current TeamSpeak server be carried over?
- Phase 6: which bots first?
- Phase 7: which plugins first, and who may install them?
