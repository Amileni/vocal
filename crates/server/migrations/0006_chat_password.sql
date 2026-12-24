-- Chat password: the account secret sealed by the client with a key derived from the chat
-- password (docs/spec/06-security.md). NULL: the account only has a recovery phrase.
ALTER TABLE identity_keys ADD COLUMN sealed_secret BLOB;
