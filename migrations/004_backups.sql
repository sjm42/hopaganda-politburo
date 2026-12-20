CREATE TABLE relay_backups (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    relay_id TEXT NOT NULL REFERENCES relays(id),
    digest TEXT NOT NULL,
    size INTEGER NOT NULL,
    stored_ms INTEGER NOT NULL,
    firmware TEXT,
    schema INTEGER
);
CREATE INDEX relay_backups_history ON relay_backups(relay_id, id);
CREATE INDEX relay_backups_expiry ON relay_backups(stored_ms);
CREATE INDEX relay_backups_digest ON relay_backups(digest);
CREATE TABLE backup_gc (digest TEXT PRIMARY KEY NOT NULL);

INSERT INTO relay_backups(relay_id, digest, size, stored_ms)
SELECT relay_id, digest, size, stored_ms FROM latest_backup;
DROP TABLE latest_backup;
