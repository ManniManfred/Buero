-- Arbeitszeiten der Benutzer, in deutscher Ortszeit
CREATE TABLE work_times (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    -- 0 = Hauptanmeldung; ohne Fremdschlüssel, denn die Zeiten bleiben, wenn der Benutzer gelöscht wird
    user_id    INTEGER NOT NULL,
    -- Name des gelöschten Benutzers
    user_name  TEXT,
    -- Tag des Beginns, JJJJ-MM-TT
    date       TEXT    NOT NULL,
    -- Minuten ab Mitternacht dieses Tages; Ende über 1440 = am nächsten Tag, leer = läuft noch
    start_min  INTEGER NOT NULL,
    end_min    INTEGER,
    pause_min  INTEGER NOT NULL DEFAULT 0,
    note       TEXT    NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL
);
CREATE INDEX idx_work_times_user ON work_times(user_id, date);
CREATE INDEX idx_work_times_date ON work_times(date);
CREATE UNIQUE INDEX idx_work_times_running ON work_times(user_id) WHERE end_min IS NULL;

CREATE TRIGGER users_delete_work AFTER DELETE ON users
BEGIN UPDATE work_times SET user_name = OLD.name WHERE user_id = OLD.id; END;
