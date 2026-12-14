# Données et permissions

## Schéma (SQLite, migrations numérotées, clés étrangères actives)

```sql
users(id, username UNIQUE COLLATE NOCASE, password_hash, display_name, disabled, created_at)
sessions(token_hash PRIMARY KEY, user_id, device_name, created_at, last_used_at, expires_at)
invites(token_hash PRIMARY KEY, created_by, group_id, expires_at, used_by, used_at)
groups(id, name UNIQUE, color, icon, position, permissions INTEGER, builtin)
user_groups(user_id, group_id, PRIMARY KEY (user_id, group_id))
channels(id, parent_id, name, position, profile)
channel_overrides(channel_id, group_id, allow INTEGER, deny INTEGER,
                  PRIMARY KEY (channel_id, group_id))
messages(id, channel_id, author_id, body, reply_to, created_at, edited_at, deleted_at)
files(id, blake3 UNIQUE, size, mime, width, height, created_at)
message_files(message_id, file_id, name)
events(seq INTEGER PRIMARY KEY AUTOINCREMENT, channel_id, message_id, kind, created_at)
audit_log(id, actor_id, action, target, created_at)
```

Dates en millisecondes Unix. Un message supprimé garde sa ligne avec `body` vidé ; ses fichiers
non référencés sont effacés.

Le schéma permet plusieurs groupes par utilisateur dès la phase 2.

## Permissions (`u32`, un bit chacune)

| Bit | Nom | Portée |
| --- | --- | --- |
| 0 | `VIEW_CHANNEL` | salon |
| 1 | `JOIN_VOICE` | salon |
| 2 | `SPEAK` | salon |
| 3 | `SEND_MESSAGES` | salon |
| 4 | `ATTACH_FILES` | salon |
| 5 | `MANAGE_MESSAGES` | salon |
| 6 | `KICK_MOVE` | globale |
| 7 | `BAN` | globale |
| 8 | `MANAGE_CHANNELS` | globale |
| 9 | `MANAGE_USERS` | globale |
| 10 | `MANAGE_GROUPS` | globale |
| 11 | `MANAGE_SERVER` | globale |

## Résolution

```
si l'utilisateur est dans « Administrateur » : tout est permis, partout
G = groupes de l'utilisateur + « Tous »
base = OU binaire des permissions des groupes de G
pour chaque bit de portée salon :
    si un groupe de G a ce bit dans allow : permis
    sinon si un groupe de G a ce bit dans deny : refusé
    sinon : valeur de base
si VIEW_CHANNEL est refusé : toutes les permissions du salon sont refusées
```

Cas de test obligatoires :

| Cas | Attendu |
| --- | --- |
| Deux groupes, un seul donne `SPEAK` | permis |
| Salon : « Tous » en deny `VIEW_CHANNEL`, « DJ » en allow ; membre DJ | voit le salon |
| Même salon ; membre non DJ | ne voit pas le salon |
| Administrateur, salon avec deny sur « Tous » | permis |
| `VIEW_CHANNEL` refusé mais `SEND_MESSAGES` en allow | envoi refusé |

## Groupes intégrés

`Administrateur` (id 1, non modifiable), `Tous` (id 2, implicite), `Membre` (id 3, bits 0 à 4).
Phase 4 : ajouter « Modérateur » (Membre + bits 5 à 7) et « Invité » (bits 0 à 3).

## Anti-escalade

- Personne n'accorde, n'attribue ni ne retire un droit qu'il ne possède pas.
- Seul un administrateur modifie les membres du groupe « Administrateur ».
- Il reste toujours au moins un administrateur actif.
- Chaque action est vérifiée par le serveur et les changements s'appliquent immédiatement :
  un membre qui perd l'accès sort du salon vocal.
