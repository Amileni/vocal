# Data and permissions

## Schema (SQLite, numbered migrations, foreign keys enabled)

```sql
users(id, username UNIQUE COLLATE NOCASE, password_hash, display_name, disabled, created_at)
sessions(token_hash PRIMARY KEY, user_id, device_name, created_at, last_used_at, expires_at)
invites(token_hash PRIMARY KEY, created_by, group_id, expires_at, used_by, used_at)
groups(id, name UNIQUE, color, icon, position, permissions INTEGER, builtin)
user_groups(user_id, group_id, PRIMARY KEY (user_id, group_id))
channels(id, parent_id, name, position, profile)
channel_overrides(channel_id, group_id, allow INTEGER, deny INTEGER,
                  PRIMARY KEY (channel_id, group_id))
messages(id, channel_id, author_id, ciphertext, reply_to, mentions, created_at, edited_at,
         deleted_at)
mls_groups(channel_id PRIMARY KEY, epoch)
mls_handshakes(channel_id, epoch, message, created_at, PRIMARY KEY (channel_id, epoch))
devices(id, user_id, signature_key UNIQUE, certificate, created_at, revoked_at)
key_packages(id, device_id, key_package, created_at)
identity_keys(user_id PRIMARY KEY, public_key, changed_at)
key_backups(user_id, message_id, encrypted_key, PRIMARY KEY (user_id, message_id))
files(id, blake3 UNIQUE, size, created_at)
message_files(message_id, file_id, name)
events(seq INTEGER PRIMARY KEY AUTOINCREMENT, channel_id, message_id, kind, created_at)
audit_log(id, actor_id, action, target, created_at)
```

Dates in Unix milliseconds. A deleted message keeps its row with `ciphertext` emptied; its files that
are no longer referenced are erased.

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
- There is always at least one active administrator.
- Every action is checked by the server and changes apply immediately: a member who loses
  access leaves the voice channel.
