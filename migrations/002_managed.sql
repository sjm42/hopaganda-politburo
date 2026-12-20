CREATE TABLE managed_relays (
    relay_id TEXT PRIMARY KEY NOT NULL REFERENCES relays(id),
    model TEXT NOT NULL,
    firmware TEXT NOT NULL,
    build TEXT,
    device_hash BLOB UNIQUE NOT NULL,
    mqtt_hash BLOB NOT NULL,
    epoch INTEGER NOT NULL,
    fenced INTEGER NOT NULL DEFAULT 0,
    settings TEXT NOT NULL,
    display_defaults TEXT NOT NULL
);
CREATE TABLE pairings (
    relay_id TEXT NOT NULL REFERENCES relays(id),
    display_id TEXT NOT NULL,
    model TEXT NOT NULL,
    firmware TEXT NOT NULL,
    build TEXT,
    name TEXT NOT NULL,
    decision TEXT NOT NULL CHECK (decision IN ('pending', 'approved', 'rejected')),
    PRIMARY KEY (relay_id, display_id)
);
CREATE UNIQUE INDEX one_approved_relay ON pairings(display_id) WHERE decision='approved';

CREATE TABLE managed_revisions (
    relay_id TEXT NOT NULL REFERENCES relays(id),
    stream TEXT NOT NULL CHECK (stream IN ('config', 'displays')),
    revision INTEGER NOT NULL,
    issued_ms INTEGER NOT NULL,
    payload BLOB NOT NULL,
    PRIMARY KEY (relay_id, stream, revision)
);
CREATE TABLE managed_desired (
    relay_id TEXT NOT NULL,
    stream TEXT NOT NULL,
    revision INTEGER NOT NULL,
    PRIMARY KEY (relay_id, stream),
    FOREIGN KEY (relay_id, stream, revision) REFERENCES managed_revisions(relay_id, stream, revision)
);
CREATE TABLE managed_outbox (
    relay_id TEXT NOT NULL,
    stream TEXT NOT NULL,
    generation INTEGER NOT NULL,
    PRIMARY KEY (relay_id, stream),
    FOREIGN KEY (relay_id, stream, generation) REFERENCES managed_revisions(relay_id, stream, revision)
);
CREATE INDEX managed_outbox_generation ON managed_outbox(generation);
CREATE TABLE latest_backup (
    relay_id TEXT PRIMARY KEY NOT NULL REFERENCES relays(id),
    digest TEXT NOT NULL,
    size INTEGER NOT NULL,
    stored_ms INTEGER NOT NULL
);
CREATE TABLE firmware (
    digest TEXT PRIMARY KEY NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('display', 'relay')),
    size INTEGER NOT NULL,
    model TEXT NOT NULL,
    version TEXT NOT NULL,
    stored_ms INTEGER NOT NULL
);
CREATE TABLE managed_reports (
    relay_id TEXT NOT NULL REFERENCES relays(id),
    topic TEXT NOT NULL,
    payload BLOB NOT NULL,
    observed_ms INTEGER,
    prior INTEGER NOT NULL,
    applied_revision INTEGER,
    PRIMARY KEY (relay_id, topic)
);
