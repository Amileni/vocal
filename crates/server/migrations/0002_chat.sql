-- Phase 3, chat: messages (ciphertext only), the global event log, read state and channel
-- membership. See docs/spec/05-data-permissions.md. Dates are Unix milliseconds.

-- history_id: 16 random bytes, sent in HelloOk; a restore writes a new one (decision D12).
CREATE TABLE server_meta (
    key   TEXT PRIMARY KEY,
    value BLOB NOT NULL
);
INSERT INTO server_meta (key, value) VALUES ('history_id', randomblob(16));

-- No plaintext: mls_message is the MLS application message, ciphertext the encrypted body.
-- mentions: user ids as big-endian u64, concatenated. created_seq: seq of the creation
-- event, to give a member only the history since its arrival. last_seq: seq of the latest
-- creation, edit or deletion; Sync sends a message once, at that seq, in its current state.
CREATE TABLE messages (
    id               INTEGER PRIMARY KEY,
    channel_id       INTEGER NOT NULL REFERENCES channels (id) ON DELETE CASCADE,
    author_id        INTEGER NOT NULL,
    author_device_id INTEGER NOT NULL DEFAULT 0,
    mls_message      BLOB    NOT NULL,
    ciphertext       BLOB    NOT NULL,
    reply_to         INTEGER,
    mentions         BLOB    NOT NULL,
    created_seq      INTEGER NOT NULL,
    last_seq         INTEGER NOT NULL,
    created_at       INTEGER NOT NULL,
    edited_at        INTEGER,
    deleted_at       INTEGER
);
CREATE INDEX messages_channel ON messages (channel_id, id);

-- channel_id 0: seen by every account (identity changes).
CREATE TABLE events (
    seq          INTEGER PRIMARY KEY AUTOINCREMENT,
    channel_id   INTEGER NOT NULL,
    kind         TEXT    NOT NULL CHECK (kind IN ('message', 'handshake', 'identity')),
    message_id   INTEGER,
    handshake_id INTEGER,
    user_id      INTEGER,
    created_at   INTEGER NOT NULL
);
CREATE INDEX events_channel ON events (channel_id, seq);

CREATE TABLE read_state (
    user_id       INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    channel_id    INTEGER NOT NULL REFERENCES channels (id) ON DELETE CASCADE,
    last_read_seq INTEGER NOT NULL,
    PRIMARY KEY (user_id, channel_id)
);

-- joined_seq: the last seq when the server saw the user gain access to the channel.
CREATE TABLE channel_members (
    user_id    INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    channel_id INTEGER NOT NULL REFERENCES channels (id) ON DELETE CASCADE,
    joined_seq INTEGER NOT NULL,
    PRIMARY KEY (user_id, channel_id)
);
CREATE INDEX channel_members_channel ON channel_members (channel_id);
