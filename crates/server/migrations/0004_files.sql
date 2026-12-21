-- Phase 3, files: encrypted bytes in data_dir/files/, named by the BLAKE3 of the encrypted
-- bytes (hex). No file name or type is stored. See docs/spec/05-data-permissions.md.

-- channel_id and uploader_id: where and by whom the file was uploaded; a message may only
-- refer to files uploaded in its channel.
CREATE TABLE files (
    id          INTEGER PRIMARY KEY,
    blake3      BLOB    NOT NULL UNIQUE,
    size        INTEGER NOT NULL,
    channel_id  INTEGER NOT NULL REFERENCES channels (id) ON DELETE CASCADE,
    uploader_id INTEGER NOT NULL,
    created_at  INTEGER NOT NULL
);

-- Files a message refers to (thumbnails included). Deleting a message removes its rows.
CREATE TABLE message_files (
    message_id INTEGER NOT NULL REFERENCES messages (id) ON DELETE CASCADE,
    file_id    INTEGER NOT NULL REFERENCES files (id) ON DELETE CASCADE,
    PRIMARY KEY (message_id, file_id)
);
CREATE INDEX message_files_file ON message_files (file_id);
