-- Where each relay last reached Politburo from: the source address its device HTTPS requests and its broker logins
-- came from, which is the public address behind any NAT. Shown for information only. Each changes only when the
-- address does, with the time Politburo first saw it.
ALTER TABLE managed_relays ADD COLUMN https_address TEXT;
ALTER TABLE managed_relays ADD COLUMN https_address_ms INTEGER;
ALTER TABLE managed_relays ADD COLUMN mqtt_address TEXT;
ALTER TABLE managed_relays ADD COLUMN mqtt_address_ms INTEGER;
