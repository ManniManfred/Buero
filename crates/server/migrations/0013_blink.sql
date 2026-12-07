-- Blink-Kameras: auf Zuruf (z. B. vom Handy) die Live-Ansicht einer Kamera
-- aufnehmen und als Video in einer Sammlung ablegen. Eine einzige Zeile.
CREATE TABLE blink_settings (
    id                 INTEGER PRIMARY KEY CHECK (id = 1),
    -- Blink-Konto (das Passwort wird nicht gespeichert, nur die Tokens)
    email              TEXT    NOT NULL DEFAULT '',
    hardware_id        TEXT    NOT NULL DEFAULT '',
    access_token       TEXT,
    refresh_token      TEXT,
    expires_at         INTEGER,
    region             TEXT,
    account_id         INTEGER,
    -- Aufnahme
    duration_secs      INTEGER NOT NULL DEFAULT 10,
    collection_id      INTEGER REFERENCES collections(id) ON DELETE SET NULL,
    -- Kamera, wenn der Aufruf keine nennt ('' = alle)
    camera             TEXT    NOT NULL DEFAULT '',
    -- Schlüssel für den Auslöser (nur als SHA-256)
    trigger_hash       TEXT,
    trigger_created_at INTEGER,
    last_trigger_at    INTEGER,
    last_error         TEXT
);
INSERT INTO blink_settings (id) VALUES (1);
