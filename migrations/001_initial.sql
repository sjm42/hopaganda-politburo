CREATE TABLE despot (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    password_hash TEXT NOT NULL
);
CREATE TABLE content (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    operation TEXT NOT NULL,
    version INTEGER NOT NULL CHECK (version > 0),
    updated_ms INTEGER NOT NULL
);
CREATE TABLE relays (
    id TEXT PRIMARY KEY NOT NULL,
    content_id INTEGER REFERENCES content(id),
    accepted_revision INTEGER,
    accepted_received_ms INTEGER
);
CREATE INDEX relays_content ON relays(content_id);
CREATE TABLE revision_clock (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    last_issued INTEGER NOT NULL
);
INSERT INTO revision_clock VALUES (1, 0);
CREATE TABLE content_revisions (
    revision INTEGER PRIMARY KEY,
    relay_id TEXT NOT NULL REFERENCES relays(id),
    issued_ms INTEGER NOT NULL,
    payload BLOB NOT NULL
);
CREATE TABLE desired (
    relay_id TEXT PRIMARY KEY NOT NULL REFERENCES relays(id),
    revision INTEGER NOT NULL REFERENCES content_revisions(revision)
);
CREATE TABLE outbox (
    relay_id TEXT PRIMARY KEY NOT NULL REFERENCES desired(relay_id),
    generation INTEGER NOT NULL REFERENCES content_revisions(revision)
);
CREATE INDEX outbox_generation ON outbox(generation);
CREATE TABLE audit (
    id INTEGER PRIMARY KEY,
    actor TEXT NOT NULL,
    action TEXT NOT NULL,
    resource TEXT NOT NULL,
    revision INTEGER,
    occurred_ms INTEGER NOT NULL
);
