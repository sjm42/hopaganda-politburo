CREATE TABLE published_streams (
    relay_id TEXT NOT NULL REFERENCES relays(id),
    stream TEXT NOT NULL CHECK (stream IN ('set', 'config', 'displays')),
    revision INTEGER NOT NULL,
    acknowledged_ms INTEGER NOT NULL,
    PRIMARY KEY (relay_id, stream)
);

-- Earlier builds used receipt time for retained content reports too.
UPDATE relays SET accepted_received_ms = NULL;
