-- Benutzer mit eigenem Namen und Passwort. Die Anmeldung mit BUERO_PASSWORD
-- (ohne Namen) bleibt als Hauptanmeldung mit allen Rechten bestehen.
CREATE TABLE users (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    name          TEXT    NOT NULL UNIQUE COLLATE NOCASE,
    -- Argon2id
    password_hash TEXT    NOT NULL,
    -- Verwalter dürfen auch Einstellungen, Sicherung und Benutzer ändern
    admin         INTEGER NOT NULL DEFAULT 0,
    -- 0 = gesperrt
    active        INTEGER NOT NULL DEFAULT 1,
    created_at    INTEGER NOT NULL,
    last_login    INTEGER
);

-- NULL = Hauptanmeldung
ALTER TABLE sessions ADD COLUMN user_id INTEGER REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE todos ADD COLUMN assignee_id INTEGER REFERENCES users(id) ON DELETE SET NULL;
CREATE INDEX idx_todos_assignee ON todos(assignee_id) WHERE assignee_id IS NOT NULL;

-- todo_days.user_id kennt auch 0 (Hauptanmeldung), daher ohne Fremdschlüssel
CREATE TRIGGER users_delete AFTER DELETE ON users
BEGIN DELETE FROM todo_days WHERE user_id = OLD.id; END;

-- Wem das Gerät gehört; NULL = Hauptanmeldung
ALTER TABLE push_devices ADD COLUMN user_id INTEGER REFERENCES users(id) ON DELETE CASCADE;
