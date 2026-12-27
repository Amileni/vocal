# Phases 2 to 7

Before each phase, detail `docs/plans/phase-N.md` in the format of phase 1.

| Phase | Content | Done when |
| --- | --- | --- |
| 2 Usable voice | link to the source code in "About" and on the invitation page (AGPL); SQLite and migrations; accounts, sessions, invitations, web page; persistent channels; Administrator, Everyone, Member groups; Tauri application (channels, who is speaking, PTT and voice activity detection, audio settings, per-person volume); audio processing; signed installer and updates; removal of `DevAuth` and of the `0x7F` sink | a friend installs and talks in less than 5 min; M-03 < 60 ms |
| 3 Full chat | messages, editing, deletion, replies, mentions, unread; `Sync` catch-up; images and files with quota; end-to-end encryption (MLS, device verification, chat password); backup and restore | an absent member gets everything back; a new device gets the history back with the chat password; the database alone reveals no message; restore tested. **Friends switch over** |
| 3.5 Look and feel | profile pictures and personal messages; redesigned invitation page and application; notification sounds; keyboard shortcuts; settings in tabs; animated notification area icon (details below) | a friend signs up on the new page, picks a picture and the others see it; with the window hidden, joins and leaves are heard and the icon shows one's own state (in voice, speaking, muted) |
| 4 Groups and administration | cumulative groups with badges, per-channel permissions, administration panel (protobuf messages 40 to 99), audit log, Moderator and Guest | every case of `05` passes; no action possible without the permission, tested on the server side |
| 5 Android | PWA (chat and photos, MLS compiled to WebAssembly, keys not extractable from the browser), WebSocket carrying the same protobuf messages, Web Push with an all / mentions (default) / nothing setting | message and notification received on a real phone |
| 6 Bots | bots are MLS members of their channels with their own device; incoming webhooks (shown as not end-to-end encrypted), token API, Rust SDK, "/" commands, own identity and permissions, rate limits | a sample bot in a separate container answers a command |
| 7 Plugins | client plugins in a WebAssembly sandbox: audio stages (capture and playback chains) and interface panels; declared permissions, installed per user; server plugins considered after | a sample audio plugin and a sample panel load without changing the application |

## Phase 3.5: look and feel

Numbered 3.5 so that the later phases keep their numbers. The parts are independent of each
other; each one is a separate task, except that the profile pictures and the new application
design share the member list and the messages.

- **Notification sounds.** Short sounds, not a spoken voice: joining and leaving voice oneself,
  someone joining or leaving one's channel, mute and unmute, deafen and undeafen, mention, lost
  connection. One volume, and a switch per event. Played on the chosen output device, never
  sent to the others. The sounds are made for the project or have a license compatible with
  AGPL-3.0.
- **Notification area icon.** Phase 3 gave it a menu and a dot for unread mentions. Added: a
  state for connected to voice, an animation while speaking, and states for muted and deafened.
  The dot stays visible in every state.
- **Keyboard shortcuts.** A Shortcuts tab in the settings, where each action gets a key, a
  combination or a side mouse button, can be cleared, or goes back to its default. Everywhere,
  even in a game: push-to-talk (its key moves here from the transmit settings), mute, deafen,
  leave voice, show vocal; the game still receives the keys, as for push-to-talk today. When
  vocal is in front: previous, next and next unread channel, attach a file, open the settings.
  Only push-to-talk keeps its key at the update; the other actions that work everywhere have no
  key until one is chosen. A combination already used by another action is refused with that
  action's name.
- **Settings in tabs.** Voice, Sounds, Shortcuts, Appearance, Chat, Chat devices, Application
  and About, instead of one long page.
- **Profile pictures.** Chosen and cropped in the application, resized and stripped of their
  metadata like chat images; shown in the member list, the channel tree and the messages, with
  the speaking halo around them. Initials on a color when there is none. Still pictures only at
  first. A few drawings made for the project can be picked instead of a file.
- **Personal message.** A short text (80 characters at most) that each person writes under their
  name; shown in the channel tree and the member menu. Empty by default.
- **Invitation page.** The page where a friend creates an account gets the application's icon
  and colors, clear steps (account, download, open in vocal) and errors next to the field
  concerned. It still loads nothing from another site and follows the light or dark preference
  of the browser.
- **Application design.** Spacing, typography, icons, empty states and short transitions, for
  the channel tree, the chat, the settings and the sign-in screens. The style is "glass and
  gloss", inspired by the messengers and desktops of about 2007: translucent window frame,
  glossy buttons, framed profile pictures with a green glow while speaking, and a column with
  large pictures of the people in the channel. It exists in light and dark, and the invitation
  page shares it. Every drawing is original: nothing is taken from another product. The
  [mock-ups](../design/README.md) show the main screens; the [plan](phase-3.5.md) is approved
  with them before any code. Every color stays a theme variable, so the built-in, customized and imported
  themes of phase 3 keep working; transitions follow the system's reduced motion setting.

Already done in phase 3, not planned again: themes with accent colors, full color editor, JSON
import and export; animated GIFs in the chat; running in the background.

## Ideas kept for later

- Sound packs: replacing the notification sounds with one's own files.
- Animated profile pictures.
- Emoji reactions on messages, in a later features phase.
- History search, done by the client on its decrypted local cache (the server cannot search
  end-to-end encrypted messages).
- Pinned messages per channel.

## Open questions before the phase concerned

- Phase 2: final name, icon, update signing keys.
- Phase 3.5: may the server read the profile pictures and personal messages? Proposed: yes,
  as it already does for usernames, so that they show everywhere without waiting for the chat
  keys; chat messages and files stay end-to-end encrypted.
- Phase 4: should the channels and permissions of the current TeamSpeak server be carried over?
- Phase 6: which bots first?
- Phase 7: which plugins first, and who may install them?
