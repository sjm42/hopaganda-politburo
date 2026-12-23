-- Remote relays fetch firmware over a network that is there only during a visit, such as a phone's hotspot. The default
-- for all of them, if there is one, and a relay's own as {"ssid":..,"password":..}.
CREATE TABLE service_wifi (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    ssid TEXT NOT NULL,
    password TEXT NOT NULL
);
ALTER TABLE managed_relays ADD COLUMN service_wifi TEXT;
-- A remote relay has no device token. This one is good for its firmware files only. It goes out with the relay's
-- settings, so it has to be readable here.
ALTER TABLE managed_relays ADD COLUMN download_token TEXT;
ALTER TABLE managed_relays ADD COLUMN download_hash BLOB;
-- When the relay last fetched firmware with it.
ALTER TABLE managed_relays ADD COLUMN visited_ms INTEGER;
