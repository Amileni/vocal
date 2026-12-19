-- Phase 2 schema: accounts, sessions, invitations, groups and channels.
-- See docs/spec/05-data-permissions.md. Dates are Unix milliseconds.

CREATE TABLE users (
    id            INTEGER PRIMARY KEY,
    username      TEXT    NOT NULL UNIQUE COLLATE NOCASE,
    password_hash TEXT    NOT NULL,
    display_name  TEXT    NOT NULL,
    disabled      INTEGER NOT NULL DEFAULT 0 CHECK (disabled IN (0, 1)),
    created_at    INTEGER NOT NULL
);

CREATE TABLE sessions (
    token_hash   BLOB    PRIMARY KEY,
    user_id      INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    device_name  TEXT    NOT NULL,
    created_at   INTEGER NOT NULL,
    last_used_at INTEGER NOT NULL,
    expires_at   INTEGER NOT NULL
);
CREATE INDEX sessions_user ON sessions (user_id);

CREATE TABLE groups (
    id          INTEGER PRIMARY KEY,
    name        TEXT    NOT NULL UNIQUE COLLATE NOCASE,
    color       INTEGER,
    icon        TEXT,
    position    INTEGER NOT NULL,
    permissions INTEGER NOT NULL DEFAULT 0,
    builtin     INTEGER NOT NULL DEFAULT 0 CHECK (builtin IN (0, 1))
);

-- created_by is NULL for the first-administrator invitation, made by the server itself.
CREATE TABLE invites (
    token_hash BLOB    PRIMARY KEY,
    created_by INTEGER REFERENCES users (id) ON DELETE SET NULL,
    group_id   INTEGER NOT NULL REFERENCES groups (id) ON DELETE CASCADE,
    expires_at INTEGER NOT NULL,
    used_by    INTEGER REFERENCES users (id) ON DELETE SET NULL,
    used_at    INTEGER
);

CREATE TABLE user_groups (
    user_id  INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    group_id INTEGER NOT NULL REFERENCES groups (id) ON DELETE CASCADE,
    PRIMARY KEY (user_id, group_id)
);
CREATE INDEX user_groups_group ON user_groups (group_id);

-- profile holds the AudioProfile value of proto/vocal.proto.
CREATE TABLE channels (
    id        INTEGER PRIMARY KEY,
    parent_id INTEGER REFERENCES channels (id) ON DELETE CASCADE,
    name      TEXT    NOT NULL,
    position  INTEGER NOT NULL,
    profile   INTEGER NOT NULL CHECK (profile BETWEEN 0 AND 4)
);
CREATE INDEX channels_parent ON channels (parent_id);

CREATE TABLE channel_overrides (
    channel_id INTEGER NOT NULL REFERENCES channels (id) ON DELETE CASCADE,
    group_id   INTEGER NOT NULL REFERENCES groups (id) ON DELETE CASCADE,
    allow      INTEGER NOT NULL DEFAULT 0,
    deny       INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (channel_id, group_id)
);

-- Built-in groups. Administrator gets every bit (the resolution allows everything anyway),
-- Everyone gets none by default, Member gets bits 0 to 4.
INSERT INTO groups (id, name, position, permissions, builtin) VALUES
    (1, 'Administrator', 0, 4095, 1),
    (2, 'Everyone',      2, 0,    1),
    (3, 'Member',        1, 31,   1);

-- Default channels (decision D5): Voice = 0, LowLatency = 1, Music = 3.
INSERT INTO channels (id, parent_id, name, position, profile) VALUES
    (1, NULL, 'Lobby',       0, 0),
    (2, NULL, 'Low latency', 1, 1),
    (3, NULL, 'Music',       2, 3);
