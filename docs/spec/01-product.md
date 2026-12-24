# Product

## Goal

Replace a TeamSpeak server for a group of friends: usually 5 connected, 10 at most.
Priorities, in order: ease of use for the friends, audio quality, low latency.

## Targets

- Server: Linux x86_64 (Debian 13), as a standalone binary or in Docker, behind a fiber
  router with a static IP.
- Client: Windows 10 and 11, x86_64.
- Mobile chat: Android (installable web application), without voice.

## Requirements

| ID | Requirement | Phase |
| --- | --- | --- |
| F1 | Hierarchical voice channels, push-to-talk and voice activity detection | 2 |
| F2 | Per-user volume and mute | 2 |
| F3 | Text chat per channel, readable without joining voice | 3 |
| F4 | Pasted or dropped images, shown in the chat | 3 |
| F5 | Messages kept on the server; catch-up on reconnection | 3 |
| F11 | Chat end-to-end encrypted: the server and its administrator cannot read messages or files | 3 |
| F6 | One account per user (username, password), created by invitation | 2 |
| F7 | Cumulative groups shown as badges, configurable | 4 |
| F8 | Server administration from the application | 4 |
| F9 | Android chat with notifications | 5 |
| F10 | Bots through an API and webhooks | 6 |
| F12 | Profile pictures and personal messages | 3.5 |
| F13 | Notification sounds for voice and mentions, each can be turned off | 3.5 |
| F14 | Notification area icon showing voice, speaking and muted states | 3.5 |
| F15 | Redesigned invitation page and application, compatible with the themes | 3.5 |
| F16 | Keyboard shortcuts set by the user, in the game or in the application | 3.5 |
| N1 | Relaying a voice packet: < 1 ms at the 99th percentile | 1 |
| N2 | Mouth-to-ear latency: < 60 ms median (fiber) | 1 |
| N3 | Voice and chat without any external service (except notifications) | 1 |
| N4 | One container; one UDP port (voice) and one HTTP port behind a reverse proxy | 2 |
| D1 | The server starts without Docker, with a single binary and its configuration file | 1 |
| D2 | The same server runs in Docker, started by `docker compose` | 1 |
| N5 | From invitation to voice in less than 5 minutes, without network configuration | 2 |

The friends switch over at the end of phase 3.

Consequences for the server (no Docker-specific code): configuration in a file, logs on
standard output, clean shutdown on SIGTERM, runs without root privileges, no writes outside
`data_dir`.

## Out of scope

Video, screen sharing, federation, end-to-end encryption of voice, Linux and macOS clients, iPhone,
voice on mobile or in the browser, private messages and history search (later), plugins
running inside the server (later).

## Settled decisions

- The administrator cannot read the chat: messages and files are end-to-end encrypted
  (`06-security.md`). The server only sees metadata (author, channel, times, sizes).
- Audio is processed outside the webview, in Rust.
- The server never decodes voice.
