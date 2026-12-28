# Data and permissions

## Schema (SQLite, numbered migrations, foreign keys enabled)

```sql
users(id, username UNIQUE COLLATE NOCASE, password_hash, display_name, disabled, created_at,
      personal_message)
avatars(user_id PRIMARY KEY, hash, data)           -- phase 3.5
sessions(token_hash PRIMARY KEY, user_id, device_name, created_at, last_used_at, expires_at)
invites(token_hash PRIMARY KEY, created_by, group_id, expires_at, used_by, used_at)
groups(id, name UNIQUE, color, icon, position, permissions INTEGER, builtin)
user_groups(user_id, group_id, PRIMARY KEY (user_id, group_id))
channels(id, parent_id, name, position, profile, bitrate_kbps)
channel_overrides(channel_id, group_id, allow INTEGER, deny INTEGER,
                  PRIMARY KEY (channel_id, group_id))
server_meta(key PRIMARY KEY, value)                -- phase 3: history_id
messages(id, channel_id, author_id, author_device_id, mls_message, ciphertext, reply_to,
         mentions, created_seq, last_seq, created_at, edited_at, deleted_at)
events(seq INTEGER PRIMARY KEY AUTOINCREMENT, channel_id, kind, message_id, handshake_id,
       user_id, created_at)
read_state(user_id, channel_id, last_read_seq, PRIMARY KEY (user_id, channel_id))
channel_members(user_id, channel_id, joined_seq, PRIMARY KEY (user_id, channel_id))
identity_keys(user_id PRIMARY KEY, public_key, changed_at, sealed_secret)
devices(id, user_id, name, signature_key UNIQUE, certificate, created_at, revoked_at)
mls_groups(channel_id PRIMARY KEY, group_id UNIQUE, epoch, group_info)
mls_handshakes(id, channel_id, epoch, message, created_at)
mls_public_state(group_id, key, value, PRIMARY KEY (group_id, key))
key_backups(user_id, message_id, encrypted_key, PRIMARY KEY (user_id, message_id))
files(id, blake3 UNIQUE, size, channel_id, uploader_id, created_at)
message_files(message_id, file_id, PRIMARY KEY (message_id, file_id))
audit_log(id, actor_id, action, target, created_at)
```

Dates in Unix milliseconds. Phase 3 tables come from migrations 0002 (chat), 0003
(encryption) and 0004 (files); phase 2 databases upgrade in place.

- `avatars` holds the profile pictures (JPEG, 64 KiB at most) in the database itself, so that a
  backup has them; `hash` is their BLAKE3. Migration 0007 adds the table and
  `users.personal_message` (empty: none).
- `messages` holds no plaintext: `mls_message` is the MLS application message,
  `ciphertext` the encrypted body (`06-security.md`); `mentions` holds user ids. A deleted
  message keeps its row with `mls_message` and `ciphertext` emptied; its files that are no
  longer referenced are erased. `created_seq` and `last_seq` are the `seq` of its creation
  and of its latest change: `Sync` sends a message once, at `last_seq`, in its current state.
- `events.kind`: `message` (`message_id`), `handshake` (`handshake_id`, a commit or a removal
  proposal of the server) or `identity` (`user_id`, `channel_id` 0, seen by every account).
- `channel_members.joined_seq`: the last `seq` when the server saw the user gain access to
  the channel (at sign-in or when permissions are reloaded); `Sync` and `GetHistory` return
  nothing older. Losing access deletes the row.
- `mls_public_state` is the server's `openmls` public group state (decision D4 of the phase 3
  plan), JSON values keyed by name per group, deleted with its `mls_groups` row (and so with
  the channel); `mls_groups.group_info` is the group info of the current epoch. The server's
  MLS external sender key is `data_dir/mls-external-sender.key` (PKCS#8, mode 0600), created
  at first start. `devices` keeps revoked devices so that their keys never come back;
  `key_backups` rows go with their message, and an edit or a deletion removes them. Restoring a backup
  empties `mls_groups`, `mls_handshakes` and `mls_public_state` and writes a new `history_id`.
- `files` hold encrypted bytes, named by their BLAKE3 in `data_dir/files/`; no file name or
  type is stored. `channel_id` is where the file was uploaded: only messages of that channel
  may refer to it. Uploads in progress are written to `data_dir/files/tmp/`, emptied at
  start.

The schema allows several groups per user from phase 2 on.

## Permissions (`u32`, one bit each)

| Bit | Name | Scope |
| --- | --- | --- |
| 0 | `VIEW_CHANNEL` | channel |
| 1 | `JOIN_VOICE` | channel |
| 2 | `SPEAK` | channel |
| 3 | `SEND_MESSAGES` | channel |
| 4 | `ATTACH_FILES` | channel |
| 5 | `MANAGE_MESSAGES` | channel |
| 6 | `KICK_MOVE` | global |
| 7 | `BAN` | global |
| 8 | `MANAGE_CHANNELS` | global |
| 9 | `MANAGE_USERS` | global |
| 10 | `MANAGE_GROUPS` | global |
| 11 | `MANAGE_SERVER` | global |

## Resolution

```
if the user is in "Administrator": everything is allowed, everywhere
G = the user's groups + "Everyone"
base = bitwise OR of the permissions of the groups in G
for each channel-scope bit:
    if a group in G has this bit in allow: allowed
    else if a group in G has this bit in deny: denied
    else: base value
if VIEW_CHANNEL is denied: every permission of the channel is denied
```

Required test cases:

| Case | Expected |
| --- | --- |
| Two groups, only one grants `SPEAK` | allowed |
| Channel: "Everyone" denies `VIEW_CHANNEL`, "DJ" allows it; DJ member | sees the channel |
| Same channel; non-DJ member | does not see the channel |
| Administrator, channel with a deny on "Everyone" | allowed |
| `VIEW_CHANNEL` denied but `SEND_MESSAGES` allowed | sending denied |

## Built-in groups

`Administrator` (id 1, not editable), `Everyone` (id 2, implicit), `Member` (id 3, bits 0 to 4).
Phase 4: add "Moderator" (Member + bits 5 to 7) and "Guest" (bits 0 to 3).

## Anti-escalation

- Nobody grants, assigns or removes a permission they do not hold.
- Only an administrator changes the members of the "Administrator" group.
- Only an administrator kicks an administrator.
- There is always at least one active administrator.
- Every action is checked by the server and changes apply immediately: a member who loses
  access leaves the voice channel.
