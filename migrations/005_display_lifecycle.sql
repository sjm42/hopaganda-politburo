ALTER TABLE pairings ADD COLUMN retired_ms INTEGER;

CREATE TABLE display_cadence (
    relay_id TEXT NOT NULL REFERENCES relays(id),
    topic TEXT NOT NULL,
    cadence TEXT NOT NULL,
    PRIMARY KEY (relay_id, topic)
);
