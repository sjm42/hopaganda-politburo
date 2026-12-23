-- Remote relays have no network of their own: an enrolled relay, their bridge, reaches them over LoRa and speaks for
-- them here and on the broker. NULL for relays with a connection of their own.
ALTER TABLE managed_relays ADD COLUMN via_relay TEXT REFERENCES relays(id);
-- Tells one pairing with the bridge from the next, so that a relay the despot removed stays out until paired again.
ALTER TABLE managed_relays ADD COLUMN via_pairing TEXT;
-- Whether the bridge still had the pairing when it last said.
ALTER TABLE managed_relays ADD COLUMN via_listed INTEGER NOT NULL DEFAULT 0;
CREATE INDEX managed_relays_via ON managed_relays(via_relay);
