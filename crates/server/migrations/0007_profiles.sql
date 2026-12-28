-- Profiles (phase 3.5): what an account shows beside its name. Pictures are JPEG files the
-- server never decodes; `hash` is their BLAKE3, and two accounts may have the same one.
ALTER TABLE users ADD COLUMN personal_message TEXT NOT NULL DEFAULT '';

CREATE TABLE avatars (
    user_id INTEGER PRIMARY KEY REFERENCES users (id) ON DELETE CASCADE,
    hash    BLOB NOT NULL,
    data    BLOB NOT NULL
);
CREATE INDEX avatars_hash ON avatars (hash);
