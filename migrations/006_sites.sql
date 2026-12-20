CREATE TABLE sites (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL UNIQUE,
    created_ms INTEGER NOT NULL
);

ALTER TABLE managed_relays ADD COLUMN site_id INTEGER REFERENCES sites(id) ON DELETE RESTRICT;
CREATE INDEX managed_relays_site ON managed_relays(site_id);
