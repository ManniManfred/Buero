-- Schlüssel, mit denen ein Handy die Arbeitszeit startet und beendet (z. B. beim Betreten eines WLANs)
CREATE TABLE work_keys (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    -- 0 = Hauptanmeldung, daher ohne Fremdschlüssel
    user_id    INTEGER NOT NULL,
    name       TEXT    NOT NULL,
    token_hash TEXT    NOT NULL UNIQUE,
    -- Nur in diesem WLAN kommen („*“ = beliebig viele Zeichen); leer = ohne Prüfung
    wlan       TEXT    NOT NULL DEFAULT '',
    project_id INTEGER REFERENCES projects(id) ON DELETE SET NULL,
    created_at INTEGER NOT NULL,
    last_used  INTEGER
);
CREATE INDEX idx_work_keys_user ON work_keys(user_id);

CREATE TRIGGER users_delete_work_keys AFTER DELETE ON users
BEGIN DELETE FROM work_keys WHERE user_id = OLD.id; END;

-- Schlüssel, der zu dieser Zeit das Kommen gemeldet hat; nur er beendet sie auch
ALTER TABLE work_times ADD COLUMN key_id INTEGER;
-- Von ihm beendet (Unix-Zeit); kommt er bald wieder, läuft die Zeit weiter
ALTER TABLE work_times ADD COLUMN left_at INTEGER;
