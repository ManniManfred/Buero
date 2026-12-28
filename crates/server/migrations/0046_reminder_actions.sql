-- „In 1 Stunde“ in der Benachrichtigung: nur diesen Benutzer noch einmal an die Aufgabe erinnern
CREATE TABLE todo_snoozes (
    todo_id INTEGER NOT NULL REFERENCES todos(id) ON DELETE CASCADE,
    -- 0 = Hauptanmeldung, daher ohne Fremdschlüssel
    user_id INTEGER NOT NULL,
    -- Unix-Zeit
    at      INTEGER NOT NULL,
    PRIMARY KEY (todo_id, user_id)
);

-- Hinweis, dass die Arbeitszeit noch läuft: je Gerät abschaltbar, je Zeit einmal
ALTER TABLE push_devices ADD COLUMN work INTEGER NOT NULL DEFAULT 1;
ALTER TABLE work_times ADD COLUMN reminded INTEGER NOT NULL DEFAULT 0;
