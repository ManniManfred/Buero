-- Erinnerung an eine Aufgabe: JJJJ-MM-TTTHH:MM in deutscher Zeit
ALTER TABLE todos ADD COLUMN remind TEXT;
-- Schon gemeldet, oder der Zeitpunkt war beim Setzen bereits vorbei
ALTER TABLE todos ADD COLUMN reminded INTEGER NOT NULL DEFAULT 0;
CREATE INDEX idx_todos_remind ON todos(remind) WHERE remind IS NOT NULL AND NOT reminded;
