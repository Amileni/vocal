-- Phase 3, end-to-end encryption: identity keys, devices, the MLS delivery service and key
-- backups. See docs/spec/05-data-permissions.md. Dates are Unix milliseconds.

-- public_key: the account's Ed25519 identity public key (32 bytes).
CREATE TABLE identity_keys (
    user_id    INTEGER PRIMARY KEY REFERENCES users (id) ON DELETE CASCADE,
    public_key BLOB    NOT NULL,
    changed_at INTEGER NOT NULL
);

-- signature_key: the device's MLS signature key (Ed25519, 32 bytes); certificate: the encoded
-- DeviceCertificate. A revoked device keeps its row so that its key can never come back.
CREATE TABLE devices (
    id            INTEGER PRIMARY KEY,
    user_id       INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    name          TEXT    NOT NULL,
    signature_key BLOB    NOT NULL UNIQUE,
    certificate   BLOB    NOT NULL,
    created_at    INTEGER NOT NULL,
    revoked_at    INTEGER
);
CREATE INDEX devices_user ON devices (user_id);

-- One MLS group per text channel; group_info: the group info of the current epoch.
CREATE TABLE mls_groups (
    channel_id INTEGER PRIMARY KEY REFERENCES channels (id) ON DELETE CASCADE,
    group_id   BLOB    NOT NULL UNIQUE,
    epoch      INTEGER NOT NULL,
    group_info BLOB    NOT NULL
);

-- Accepted commits and the server's removal proposals, as MLS public messages; epoch: the
-- epoch the message applies to.
CREATE TABLE mls_handshakes (
    id         INTEGER PRIMARY KEY,
    channel_id INTEGER NOT NULL REFERENCES channels (id) ON DELETE CASCADE,
    epoch      INTEGER NOT NULL,
    message    BLOB    NOT NULL,
    created_at INTEGER NOT NULL
);

-- The server's openmls PublicGroup state (JSON values), per group.
CREATE TABLE mls_public_state (
    group_id BLOB NOT NULL REFERENCES mls_groups (group_id) ON DELETE CASCADE,
    key      TEXT NOT NULL,
    value    BLOB NOT NULL,
    PRIMARY KEY (group_id, key)
);

-- encrypted_key: a KeyBackupPayload sealed with the account's backup key; never readable by
-- another account.
CREATE TABLE key_backups (
    user_id       INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    message_id    INTEGER NOT NULL REFERENCES messages (id) ON DELETE CASCADE,
    encrypted_key BLOB    NOT NULL,
    PRIMARY KEY (user_id, message_id)
);
CREATE INDEX key_backups_message ON key_backups (message_id);
