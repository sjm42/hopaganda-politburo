-- Relays whose policy follows the latest uploaded file of a kind instead of a chosen one: the highest version,
-- the newest upload among equal versions. The settings still name the resolved file.
ALTER TABLE managed_relays ADD COLUMN relay_firmware_latest INTEGER NOT NULL DEFAULT 0;
ALTER TABLE managed_relays ADD COLUMN display_firmware_latest INTEGER NOT NULL DEFAULT 0;

-- The short build of each file, the first four bytes of its ELF SHA-256 in hex, as devices report it. Empty when the
-- file has none; NULL until Politburo reads it from a file stored before this column.
ALTER TABLE firmware ADD COLUMN build TEXT;
