# Phase 3.5 report

Task T3.5.10, written on December 28, 2026. Phase 3.5 gave vocal its own look, and people a
picture, sounds and shortcuts (`docs/plans/phase-3.5.md`).

The code is written and tested automatically. **Almost nothing of it was tried on a real
Windows computer yet**: the manual tests below are what remains of the phase.

## What phase 3.5 delivered

| Task | Pull request | Content |
| --- | --- | --- |
| T3.5.1 | #69 | Server: profile pictures and personal messages (migration 0007, `SetProfile`, `GetProfiles`, `GetAvatar`) |
| T3.5.2 | #72 | Application: profiles of the people met, picture cache, crop, eight drawings |
| T3.5.3 | #64, #66 | Glass frame, own title bar, "glass and gloss" style for the light, dark and high contrast themes |
| T3.5.4 | #75 | Main window, profile window, dialogs and menus; names, messages and quotes told apart in the chat |
| T3.5.5 | #70 | Settings in tabs |
| T3.5.6 | #74 | Keyboard shortcuts, everywhere and in the window |
| T3.5.7 | #77 | Notification sounds |
| T3.5.8 | #71 | Notification area icon that shows one's own state |
| T3.5.9 | #73 | Invitation page |
| fixes | #76 | Remarks of the reviews: AltGr with push-to-talk, used invitations, quotes |

Every change went through a review on GitHub before merging.

## Changed on the way

- **The glass.** Windows' own blurs gave a plain color on the first computer tried, with its
  transparency effects on or off. vocal draws the frame itself: the wallpaper, blurred by 0 to
  60 pixels, or what is really behind the window, without blur. Blurring the windows behind is
  not done: it would need a capture of the screen or an interface of Windows that requires
  `unsafe`.
- **The chat.** Names, texts and replies were hard to tell apart in the previous version. Each
  person now has a color and a picture, the text sits under the name, and a reply shows the
  quoted message in a frame.

## Before updating

- The server must be updated first for pictures and personal messages to work. An updated
  application on an older server hides them and shows initials.
- Migration 0007 runs at the first start. An older server refuses a migrated database: make a
  backup before (`vocal-server backup`).

## Manual tests

| Test | Status | Note |
| --- | --- | --- |
| M-22 glass frame, title bar, themes | partial | Windows 11: the see-through frame and the blurred wallpaper show. Moving, a second screen, resizing, resource use, Windows 10 and the style are to do |
| M-23 profile between two PCs, reading of the chat | to do | |
| M-24 shortcuts with a game in fullscreen | to do | |
| M-25 sounds with a headset | to do | the ten sounds were listened to as files and accepted, not yet played by the application |
| M-26 notification area icon | to do | |

Still open from phase 3: M-11 to M-21 and P-02, as listed in `docs/manual-tests.md`.

## Processor use

To measure on Windows during M-22: the window visible and someone speaking, with 0.3.0-rc.1
then with this phase. It was not measured: a browser on a virtual machine without a graphics
card would say nothing about it.

## What the friends said

To fill in after the test session: what they think of the new look, and what was changed for it.
