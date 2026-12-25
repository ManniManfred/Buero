-- Wiederkehrende Aufgaben: Abhaken legt die nächste an
ALTER TABLE todos ADD COLUMN repeat TEXT; -- z. B. '1w', siehe shared::parse_repeat
-- Tag im Monat, auf den monatliche und jährliche Aufgaben immer wieder zurückkommen (31. -> 28.2. -> 31.3.)
ALTER TABLE todos ADD COLUMN repeat_day INTEGER;
-- Beim Abhaken angelegte nächste Aufgabe, solange sie niemand geändert hat: Wiederöffnen nimmt sie zurück
ALTER TABLE todos ADD COLUMN successor_id INTEGER REFERENCES todos(id) ON DELETE SET NULL;
CREATE INDEX idx_todos_successor ON todos(successor_id);

-- Benachrichtigungen: zugewiesene und fällige Aufgaben
ALTER TABLE push_devices ADD COLUMN todos INTEGER NOT NULL DEFAULT 1;
-- Tag (JJJJ-MM-TT), bis zu dem Fälliges schon gemeldet ist
ALTER TABLE push_settings ADD COLUMN todos_day TEXT;
