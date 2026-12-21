-- Pairing windows the despot opened on a relay with a `pair` command. The display's code is never stored: it exists
-- only in the command Politburo publishes. A display that enrolls in the window is approved under `name`, or under the
-- name the relay submits when `name` is empty or taken.
-- state: sent, opened, failed, enrolled, approved, closed, expired, cancelled or refused.
CREATE TABLE pairing_requests (
    id INTEGER PRIMARY KEY,
    relay_id TEXT NOT NULL REFERENCES relays(id),
    name TEXT NOT NULL,
    state TEXT NOT NULL,
    reason TEXT,
    failures INTEGER NOT NULL DEFAULT 0,
    display_id TEXT,
    issued_ms INTEGER NOT NULL,
    deadline_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL
);
CREATE INDEX pairing_requests_relay ON pairing_requests(relay_id, id);
