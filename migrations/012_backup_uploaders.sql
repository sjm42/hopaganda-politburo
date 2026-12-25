ALTER TABLE relay_backups ADD COLUMN uploader_id TEXT REFERENCES relays(id);

-- Historical archives do not record who sent them. Attribute them to the currently recorded bridge, if any.
UPDATE relay_backups SET uploader_id=COALESCE(
    (SELECT via_relay FROM managed_relays WHERE relay_id=relay_backups.relay_id), relay_id
);
CREATE INDEX relay_backups_uploader ON relay_backups(uploader_id);
