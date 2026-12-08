-- Blink: Die Anmeldung bei Blink ist vom Server aus nicht möglich (Blink sperrt
-- Rechenzentrums-Adressen). Mit Blink spricht jetzt ein Helfer im Heimnetz
-- (blinki), Büro verteilt die Aufträge und legt die Videos ab.
ALTER TABLE blink_settings DROP COLUMN email;
ALTER TABLE blink_settings DROP COLUMN hardware_id;
ALTER TABLE blink_settings DROP COLUMN access_token;
ALTER TABLE blink_settings DROP COLUMN refresh_token;
ALTER TABLE blink_settings DROP COLUMN expires_at;
ALTER TABLE blink_settings DROP COLUMN region;
ALTER TABLE blink_settings DROP COLUMN account_id;
-- Schlüssel des Helfers (nur als SHA-256)
ALTER TABLE blink_settings ADD COLUMN helper_hash TEXT;
ALTER TABLE blink_settings ADD COLUMN helper_created_at INTEGER;
-- Letzte Meldung des Helfers, seine Version und Kameraliste (JSON)
ALTER TABLE blink_settings ADD COLUMN helper_seen_at INTEGER;
ALTER TABLE blink_settings ADD COLUMN helper_version TEXT;
ALTER TABLE blink_settings ADD COLUMN helper_cameras TEXT NOT NULL DEFAULT '[]';
UPDATE blink_settings SET last_error = NULL;
