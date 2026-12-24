-- Voice bitrate of a channel, in kb/s; 0 = the default of its profile.
-- See docs/spec/04-audio.md.
ALTER TABLE channels ADD COLUMN bitrate_kbps INTEGER NOT NULL DEFAULT 0
    CHECK (bitrate_kbps = 0 OR bitrate_kbps BETWEEN 16 AND 384);
