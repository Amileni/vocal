# Phase 3.5 plan: look and feel

**Goal:** vocal gets its own face. The application and the invitation page take the "glass and
gloss" style in light and dark; people have a picture and a personal message; voice events are
heard; the notification area icon shows one's own state; keyboard shortcuts are chosen in
settings split into tabs.

**Architecture:** profiles are new control messages and one migration on the server, which
stores small pictures it never decodes. Everything that must work with the window hidden
(sounds, icon, global shortcuts) runs in Rust inside `apps/desktop/src-tauri`; sounds are mixed
into the voice pipeline, or played alone outside voice. The style is CSS over the theme
variables of phase 3, extended with a "glass" group, so every theme keeps working.

**Specs:** `docs/spec/`, `proto/vocal.proto`, requirements F12 to F16, the
[roadmap](roadmap.md) and the [mock-ups](../design/README.md). Where a decision below adds to
the specs, the task concerned updates them first.

**Starts after:** this plan and its mock-ups are approved.

## Global constraints

- Same rules as the earlier phases: tests first; `fmt`, `clippy -D warnings`, `test` green on
  Linux and Windows; in `apps/desktop`, lint, type check, Vitest and build.
- One direct dependency is planned, `windows-version` (MIT OR Apache-2.0, already in
  `Cargo.lock` through Tauri), to know the Windows build. Otherwise `image` already encodes
  JPEG, `device_query` already reads the keys, the font stays the system's (Segoe UI).
- Protocol changes are additive; `PROTOCOL_VERSION` stays 1. A new application on an older
  server, which answers `BAD_REQUEST`, hides the profile editing and shows initials; an older
  application ignores the new fields.
- `no_raw_colors_outside_theme` stays green: no color outside `src/theme/`.
- Every drawing and sound is made for the project. Interface text in English.
- Tasks are numbered `T3.5.n`, not to be confused with task T3.5 of phase 3.

## Watch points

1. A reconnection sends a full `ServerState`: it must not play one "joined" sound per person,
   nor a sound for oneself coming back.
2. `AltGr` is `Ctrl+Alt` on Windows. Typing `€` or `@` on a French or German keyboard must not
   trigger a `Ctrl+Alt` shortcut.
3. A global shortcut on a plain letter would fire while typing in the chat or a game's chat.
   Only push-to-talk may be a plain letter, as today.
4. Push-to-talk works while other keys are held (running with Shift in a game); the other
   actions need exactly their modifiers.
5. A phone photo carries its rotation in EXIF: the crop chosen on screen and the crop applied
   in Rust must use the same, upright, coordinates.
6. A picture comes from another member: the receiver checks its type, size and dimensions
   before the webview sees it. The server never decodes it.
7. Old theme files and old `settings.json` files load unchanged: missing new colors take the
   base theme's values, and the push-to-talk key moves to its new place.
8. The window is at least 480 × 400: the new layout must stay usable there and at 200 % scaling.
9. A shortcut held down, or seen by both Rust and the webview, acts once.

## T3.5.1 Protocol and server: profiles

**Depends on:** this plan. **Files:** `proto/vocal.proto`, `docs/spec/{03-protocol,05-data-permissions,06-security}.md`,
`crates/server/migrations/0007_profiles.sql`, `crates/server/src/profiles.rs`,
`crates/server/src/session/mod.rs`, `crates/server/tests/profiles.rs`.

```proto
// ClientMessage 25, 26, 27; ServerMessage 26, 27
message SetProfile {                    // an absent field is unchanged, an empty one removed
  optional string personal_message = 1; // 80 characters at most, one line
  optional bytes avatar = 2;            // JPEG, 256 x 256, 64 KiB at most
}
message GetProfiles { repeated uint64 user_ids = 1; }   // 100 at most
message Profile { uint64 user_id = 1; string display_name = 2; string personal_message = 3; bytes avatar_hash = 4; }
message Profiles { repeated Profile profiles = 1; }     // unknown accounts are left out
message GetAvatar { bytes hash = 1; }                   // BLAKE3 of the picture
message Avatar { bytes data = 1; }
// VoiceState gains personal_message = 9 and avatar_hash = 10 (empty: none)
```

Migration 0007: `users.personal_message TEXT NOT NULL DEFAULT ''` and
`avatars(user_id PRIMARY KEY REFERENCES users ON DELETE CASCADE, hash, data)` with an index on
`hash`. Pictures live in the database, so backups hold them without any change.

- [ ] `profile_reaches_every_member`: after `SetProfile`, the others receive a `VoiceState` for
      each session of that account, with the new message and hash.
- [ ] `absent_field_is_unchanged_and_empty_one_removes`.
- [ ] `personal_message_is_checked`: 80 characters (Unicode scalar values) pass and 81 are
      `BAD_REQUEST`; so are line breaks, control and bidirectional control characters; spaces
      at both ends are trimmed.
- [ ] `avatar_is_checked`: over 64 KiB is `TOO_LARGE`; bytes that do not start as a JPEG are
      `BAD_REQUEST`; nothing is stored in either case.
- [ ] `profiles_of_absent_members`: `GetProfiles` answers for an offline account, more than 100
      ids are `BAD_REQUEST`, and every request needs a signed-in session.
- [ ] `disabled_account_is_not_listed`: left out of `Profiles`, like an unknown one.
- [ ] `get_avatar_by_hash`; a replaced picture's hash is `NOT_FOUND`.
- [ ] `profile_changes_are_limited`: the sixth `SetProfile` of an account within a minute is
      `RATE_LIMITED`.
- [ ] `backup_keeps_profiles`; a phase 3 database upgrades in place.
- [ ] Specs: the messages and the limit of 5 changes a minute in `03`, the schema in `05`, and
      in `06` that the server reads personal messages and pictures, and that any member can
      list the active accounts (decision D1).

## T3.5.2 Client: profiles and pictures

**Depends on:** T3.5.1. **Files:** `crates/e2e/src/media.rs`, `crates/client-core/src/profiles.rs`,
`crates/client-core/tests/profiles.rs`, `apps/desktop/src-tauri/src/{profiles,commands,chat}.rs`,
`apps/desktop/src/api.ts`, `assets/avatars/`.

```rust
// vocal_e2e::media; the crop is in upright pixels of the source
pub struct Crop { pub x: u32, pub y: u32, pub side: u32 }
pub fn prepare_avatar(bytes: &[u8], crop: Crop) -> Result<Vec<u8>, E2eError>; // JPEG 256 x 256
pub fn is_valid_avatar(bytes: &[u8]) -> bool;
// vocal_client_core
pub struct ProfileChange { pub personal_message: Option<String>, pub avatar: Option<Vec<u8>> }
impl Client {
    pub async fn set_profile(&self, change: ProfileChange) -> Result<(), ClientError>;
    pub async fn profiles(&self, user_ids: &[u64]) -> Result<Vec<pb::Profile>, ClientError>;
    pub async fn avatar(&self, hash: [u8; 32]) -> Result<Vec<u8>, ClientError>;
}
```

The webview gets pictures as `vocal-media://localhost/avatar/<hash>`, served from a memory cache
of 256 pictures filled on demand. Eight drawings of the mock-up are kept as SVG in
`assets/avatars/` with their 256 × 256 JPEG; picking one sends it like any picture.

- [ ] `avatar_is_cropped_resized_and_clean`: 256 × 256, no EXIF, transparency over a light grey, at
      most 64 KiB even for noise (the quality steps down from 85).
- [ ] `crop_follows_the_orientation`: a fixture with EXIF orientation 6 keeps the chosen corner.
- [ ] `crop_outside_the_picture_is_refused`; the decoding limits of phase 3 hold.
- [ ] `received_avatar_is_checked`: a wrong hash, another type or another size is refused and
      the initials show.
- [ ] `avatar_size_is_read_from_the_header`: anything but 256 × 256, or over 64 KiB, is refused
      before a pixel is decoded.
- [ ] `each_picture_is_fetched_once` when ten members show it at the same time.
- [ ] `names_of_absent_authors`: message authors never met get their name and picture from
      `GetProfiles`, instead of "User <id>".
- [ ] `older_server_has_no_profiles`: `BAD_REQUEST` turns the feature off for the connection.

## T3.5.3 Glass style: themes, frame and controls

**Depends on:** this plan. **Files:** `apps/desktop/src/theme/{variables,builtin,model}.ts`,
`apps/desktop/src/styles/` (`styles.css` split into `base`, `frame`, `controls`, `chat`,
`dialogs`), `apps/desktop/src/components/{TitleBar,Icon,Dialog,ContextMenu}.tsx`,
`apps/desktop/src-tauri/{tauri.conf.json,capabilities/default.json}`,
`apps/desktop/src-tauri/src/glass.rs`, `docs/themes.md`.

**First step, before the rest of the task:** a build with only the frame and its glass, from
the CI installer, looked at on a real Windows 11 (M-22, first part). If the desktop does not
show through well, the drawn glass is used everywhere and `glass.rs` is not merged.

- New color group `glass`: `frame`, `frame-shine`, `frame-edge`, `gloss-top`, `gloss-bottom`,
  `selection`, `selection-border`, `picture-frame`, `field-focus`, `close-button`. Gloss is a
  translucent layer over the color below, so a custom accent stays glossy.
- The bases keep their ids: `light` and `dark` become "Glass, light" and "Glass, dark" with the
  mock-ups' colors, `highContrast` has no gloss and no translucency. Dark stays the default.
- The window draws its own title bar (`decorations: false`): drag, double click to maximize,
  minimize, maximize, close; closing follows the close button setting as today (decision D2).
- Icons are React components with original SVG paths and take `currentColor`.
- The frame is the drawn glass of the mock-ups (gradients and reflections). Where Windows can
  blur the desktop behind a window, the same drawing becomes translucent over it (decision D2);
  the chat, the tree and the fields stay opaque.
- Settings "Glass transparency" (the desktop through the frame, translucent dialogs) and
  "Short transitions", both on by default; transitions are also off when the system asks for reduced motion.

- [ ] `phase_3_theme_file_still_imports`: a file exported by 0.3.0 gives the same values for its
      39 colors, and the base's for the new ones.
- [ ] `built_in_themes_have_no_contrast_warning`, with text on the frame, on a selection and on
      both ends of the gloss added to the checked pairs.
- [ ] `no_raw_colors_outside_theme` covers `src/styles/`.
- [ ] `glass_mode_follows_the_system`: a pure function of the Windows build, the setting and
      the theme gives `Desktop` from build 22621, `Drawn` below it, with the setting off, in
      high contrast and on other systems.
- [ ] Turning the setting off or on applies at once, without a restart, and the first frame
      shows no black or empty window.
- [ ] `title_bar_buttons_call_the_window`, each with an accessible name; the frame follows the
      focused and unfocused states.
- [ ] Every control has hover, pressed, disabled and keyboard focus states.
- [ ] Screenshots of the existing screens in the three themes, in the PR.

## T3.5.4 Main window, profile and dialogs

**Depends on:** T3.5.2, T3.5.3. **Files:** `apps/desktop/src/App.tsx`,
`apps/desktop/src/components/{Header,Avatar,ChannelTree,VoicePictures,ProfileDialog,MemberMenu,ChannelMenu,ChannelDialog,InviteDialog,Login}.tsx`,
`apps/desktop/src/chat/ChatPane.tsx`, `apps/desktop/src/e2e/IdentityScreens.tsx`.

- [ ] Header: own picture, name, channel and personal message; Mute, Deafen, Leave, Invite,
      Settings. A click on the picture opens the profile. Chat devices and About leave the
      header (T3.5.5), Sign out goes to the profile.
- [ ] `Avatar` shows the picture, or initials on a color taken from the user id; green frame
      and glow while speaking; used in the tree, the messages, the menus and the column.
- [ ] Tree: personal message under each name, muted and deafened icons, unread counts.
- [ ] Column of large pictures: the people of one's own voice channel, hidden outside voice
      and under 900 px of width; it scrolls past what fits (decision D3).
- [ ] Profile: choose a file (JPEG, PNG, WebP, GIF first frame, 20 MiB at most), move and size
      a square crop with the mouse or the keyboard, pick a drawing, remove; personal message
      with its count; nothing is sent before Save.
- [ ] Sign-in, invite, edit channel, chat password and menus as in the mock-ups; the behavior
      decided on 2026-12-24 stays (Escape, click beside, the invitation shown once).
- [ ] Empty states: no channel open, no message yet, nobody in voice.
- [ ] Vitest: initials and color of a name (one word, two words, emoji); the count of
      characters matches the server's for `é` and emoji; layout classes at 480, 900 and 1120 px.
- [ ] The default window becomes 1120 × 760; the smallest stays 480 × 400, where the tree
      folds behind a button.
- [ ] Screenshots of every screen beside its mock-up, light and dark, in the PR.

## T3.5.5 Settings in tabs

**Depends on:** T3.5.3. **Files:** `apps/desktop/src/settings/` (one file per tab, replacing
`components/SettingsDialog.tsx`), `apps/desktop/src/e2e/DevicesDialog.tsx`,
`apps/desktop/src/components/About.tsx`.

- [ ] Tabs: Voice, Appearance, Chat, Chat devices, Application, About. Sounds and Shortcuts
      come with their tasks, in the order of the mock-up; no empty tab is shipped.
- [ ] `every_setting_is_still_reachable`: each key of `Settings` that the interface changed
      before has a control in exactly one tab.
- [ ] Arrow keys move between tabs, with the `tablist` roles; the last tab is remembered until
      the application quits.
- [ ] Signed out, Chat devices explains that it needs a connection; the other tabs work.

## T3.5.6 Keyboard shortcuts

**Depends on:** T3.5.5. **Files:** `apps/desktop/src-tauri/src/{shortcuts,ptt,settings}.rs`,
`apps/desktop/src/settings/ShortcutsTab.tsx`, `apps/desktop/src/shortcuts.ts`.

`ptt.rs` becomes the input reader of `shortcuts.rs`: one thread, one read every 5 ms, all the
global actions. It reads only while a global action has a key, push-to-talk counting only in
push-to-talk mode, and otherwise waits without polling. It never logs a key or a key state, at
any level.

```rust
pub struct Combo { pub ctrl: bool, pub alt: bool, pub shift: bool, pub win: bool, pub key: Binding }
pub enum GlobalAction { PushToTalk, Mute, Deafen, LeaveVoice, ShowWindow }
```

Saved as text (`"Ctrl+Shift+M"`, `"Mouse4"`) under `shortcuts` in `settings.json`;
`SETTINGS_VERSION` 2 moves `pttKey` to `shortcuts.pushToTalk`.

| In front | Default |
| --- | --- |
| Previous, next channel | `Alt+Up`, `Alt+Down` |
| Next unread channel | `Ctrl+U` |
| Attach a file | `Ctrl+O` |
| Open the settings | `Ctrl+,` |

- [ ] `ptt_key_survives_the_update`, `LControl` alone and `Mouse4` included; the other global
      actions have no key.
- [ ] `ptt_ignores_extra_modifiers` and `other_actions_need_their_exact_modifiers`.
- [ ] `altgr_is_not_ctrl_alt`, in Rust and in the webview.
- [ ] `nothing_is_read_without_a_key`: with no global action bound, the input is never read;
      binding one starts the reading at once.
- [ ] `no_key_in_the_logs`: a run at trace level with keys pressed logs none of them.
- [ ] `held_combination_acts_once`; push-to-talk releases when its key is released, cleared or
      changed.
- [ ] `duplicate_is_refused_with_the_action_name`, across global and in-front actions.
- [ ] `plain_character_is_refused_except_for_ptt`; `Escape`, `Tab`, `Enter` and the editing keys
      (`Ctrl+C`, `V`, `X`, `A`, `Z`) are refused.
- [ ] `capture_does_not_trigger_actions`: while a new key is awaited, no shortcut acts; Escape
      cancels.
- [ ] In-front shortcuts use the character typed, not the key's position, so `Ctrl+,` works on
      AZERTY; they do nothing while a dialog is open.
- [ ] Clear, back to default for one action, "Restore the defaults" for all.
- [ ] The tab says that a game run as administrator hides its keys from vocal, a Windows limit.

## T3.5.7 Notification sounds

**Depends on:** T3.5.5. **Files:** `apps/desktop/src-tauri/src/sounds.rs`,
`crates/client-core/src/pipeline.rs`, `apps/desktop/src/settings/SoundsTab.tsx`,
`docs/spec/04-audio.md`.

```rust
pub enum Sound { PeerJoined, PeerLeft, SelfJoined, SelfLeft, Muted, Unmuted, Deafened, Undeafened, Mention, ConnectionLost }
pub fn render(sound: Sound) -> Arc<[f32]>;                  // mono, 48 kHz, 600 ms at most
impl Pipeline { pub fn play(&self, samples: Arc<[f32]>, gain: f32); }
```

The sounds are short notes computed at start from a table (decision D4). In voice they are
mixed after the voices and before the echo reference; outside voice the chosen output device
is opened, in shared mode, and kept 2 s after the last sound, so that a series is not late.
A join or a leave makes a sound only: notifications stay for messages (decision D18 of phase 3).

- [ ] `sounds_are_never_sent`: with a sound playing, the packets the others receive are the same.
- [ ] `sound_is_in_the_echo_reference`, and the mix stays within [-1, 1].
- [ ] `state_after_reconnection_is_silent`; `peer_joins_and_leaves_my_channel_only`; one's own
      move plays one's own sound, not the others'.
- [ ] `burst_plays_once`: five arrivals within 300 ms give one sound.
- [ ] `mention_follows_the_notification_rule`: no sound for a channel being read, one's own
      message or catch-up; it also plays outside voice.
- [ ] While deafened, only one's own actions, mentions and a lost connection are heard.
- [ ] One switch per line of the mock-up, all on except deafen; volume 70 %; Play plays the
      sound even when its switch is off.
- [ ] No output device: no error shown, nothing blocks.
- [ ] The rendered sounds are attached to the PR as WAV files, to be heard before the merge.

## T3.5.8 Notification area icon

**Depends on:** T3.5.3 (its "Short transitions" setting). **Files:** `apps/desktop/src-tauri/src/{tray,background}.rs`,
`apps/desktop/src-tauri/icons/tray-*.png`, `crates/client-core/src/{events,pipeline}.rs`,
`assets/icon/tray/`.

```rust
pub enum TrayLook { Idle, InVoice, Speaking { frame: u8 }, Muted, Deafened }
pub fn look(connected: bool, in_voice: bool, muted: bool, deafened: bool, sending: bool, frame: u8) -> TrayLook;
```

`ClientEvent::LocalActivity` gains `sending`: whether the microphone is really transmitted,
which voice activity alone does not say with push-to-talk.

- [ ] `look_follows_the_state`: a table of every case; deafened wins over muted, muted over
      speaking.
- [ ] `sending_follows_push_to_talk`: silent with the key held is sending, speaking without the
      key is not.
- [ ] The mention dot is drawn over every look.
- [ ] Four frames, 200 ms each, only while sending; the icon is set only when it changes, and
      not animated when "Short transitions" is off.
- [ ] The tooltip says the state ("vocal: in Lobby, muted"); the menu's Mute and Deafen are
      ticked when on.
- [ ] Icons readable at 16, 20, 24 and 32 px on light and dark taskbars (screenshots in the PR).

## T3.5.9 Invitation page

**Depends on:** this plan. **Files:** `crates/server/assets/invite.html`,
`crates/server/src/http/{page,invite}.rs`, `crates/server/tests/http.rs`.

- [ ] The page of the mock-up, light or dark with the browser's preference, readable from
      320 px wide; three steps (account, download, open in vocal), the second page showing the
      last two.
- [ ] `page_loads_nothing`: no script, no `http(s)` reference except its own links; icon and
      drawings are inline SVG; the CSP keeps `default-src 'none'` and the style hash.
- [ ] `error_shows_next_to_its_field`: a refused username or password gives the form back with
      the message under the field (`aria-describedby`), the username kept, the password never
      sent back, and the same HTTP status as before.
- [ ] `invitation_still_works_after_an_error`; an invitation used or expired keeps its own page.
- [ ] `submitted_username_is_escaped` in the returned form.
- [ ] JSON answers are unchanged.

## T3.5.10 Phase report

**Depends on:** all the others. **Files:** `docs/phase-3.5-report.md`, `docs/manual-tests.md`,
`README.md`.

- [ ] Results of M-22 to M-26 as reported; anything not run stays "to do".
- [ ] Processor use with the window visible, someone speaking, before and after the phase.
- [ ] What the friends said of the new look, and what was changed for it.

## Order

T3.5.1, T3.5.3 and T3.5.9 are independent. Proposed order: T3.5.3, T3.5.1, T3.5.2,
T3.5.4, T3.5.5, T3.5.6, T3.5.7, T3.5.8, T3.5.9, T3.5.10. The new look is usable from T3.5.4.

## Manual tests added in this phase

- M-22: first, on Windows 11: the desktop shows blurred through the frame, the window moves and
  resizes smoothly, and what the frame becomes when another window has the focus, with Windows'
  transparency effects off, and with "Glass transparency" off. Then on Windows 10 and 11: move, resize from every edge, double click on the
  title, `Win` + arrows, two screens with different scaling, 200 % scaling.
- M-23: two PCs: choose a phone photo, crop it, write a personal message; the other side sees
  both at once, in the tree, the messages and the column. An offline author keeps their picture.
- M-24: with a game in fullscreen: each global shortcut acts once and the game still receives
  the keys; `AltGr` characters trigger nothing.
- M-25: each sound with a headset, in voice and outside; the others never hear it; exclusive
  mode in voice; a Windows notification does not add its own sound to the mention's.
- M-26: window hidden: the icon follows voice, speaking, muted, deafened and mention.

## Decisions

| Id | Question | Proposal |
| --- | --- | --- |
| D1 | May the server read pictures and personal messages? | yes, as usernames: they show everywhere at once, before the chat is unlocked and for absent people. This also lets any member list the active accounts (`GetProfiles`; ids follow each other), where phase 3 only showed the people met: accepted among people invited to one server, and disabled accounts are left out. Messages and files stay end-to-end encrypted |
| D2 | Real transparency of the window over the desktop? | yes where Windows does it well: Acrylic, through Tauri's own `windowEffects`, from Windows 11 22H2 (build 22621, the first with the documented system backdrop). Elsewhere, a drawn glass in the manner of Windows 7: on Windows 10 the same effect exists, but `window-vibrancy` documents bad performance when the window is moved or resized. Windows itself makes the backdrop a plain color when its transparency effects are off or in battery saver; the drawing over it keeps the look. To check on a real machine: the frame when the window is not focused, which may turn plain. Cost of drawing our own title bar: hovering the maximize button no longer offers Windows 11's layouts (`Win+Z` should still) |
| D3 | Who is in the column of large pictures? | the people of one's own voice channel, since it shows who speaks; the chat of another channel can be open beside it |
| D4 | Where do the sounds come from? | computed by the application from a small table of notes: no audio file, no license question, and a sound is changed by changing a line |
| D5 | Picture format | JPEG 256 × 256, about 20 KiB (64 KiB at most): `image` writes only lossless WebP, much larger for a photo. Transparency becomes a light grey, less harsh than white on the dark theme |
| D6 | Font | the system's (Segoe UI): the mock-ups' Open Sans would add a font file under a license (OFL-1.1) outside the accepted list, for a close look |
| D7 | Two shortcuts pressed together | push-to-talk on a key and another action on the same key with modifiers are both allowed, and both act |

**End of phase:** a friend signs up on the new page, picks a picture and the others see it; with
the window hidden, joins and leaves are heard and the icon shows one's own state; M-22 to M-26
reported.
