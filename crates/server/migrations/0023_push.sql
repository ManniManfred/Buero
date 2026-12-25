-- Push-Benachrichtigungen (Web Push) an Browser und als App installierte Oberfläche.

-- Schlüsselpaar, mit dem sich Büro bei den Push-Diensten ausweist (VAPID).
-- Entsteht beim ersten Bedarf; wechselt es, müssen sich alle Geräte neu anmelden.
CREATE TABLE push_settings (
    id          INTEGER PRIMARY KEY CHECK (id = 1),
    private_key BLOB
);
INSERT INTO push_settings (id) VALUES (1);

CREATE TABLE push_devices (
    id           INTEGER PRIMARY KEY,
    -- Adresse beim Push-Dienst des Browsers, je Browser eindeutig
    endpoint     TEXT NOT NULL UNIQUE,
    -- Schlüssel des Browsers (base64url)
    p256dh       TEXT NOT NULL,
    auth         TEXT NOT NULL,
    name         TEXT NOT NULL,
    -- Anmeldung, zu der das Gerät gehört: Abmelden beendet auch die
    -- Benachrichtigungen. Leer ohne Passwort.
    session_hash TEXT NOT NULL DEFAULT '',
    blink        INTEGER NOT NULL DEFAULT 1,
    backup       INTEGER NOT NULL DEFAULT 1,
    documents    INTEGER NOT NULL DEFAULT 1,
    created_at   INTEGER NOT NULL,
    last_sent_at INTEGER,
    last_error   TEXT
);
