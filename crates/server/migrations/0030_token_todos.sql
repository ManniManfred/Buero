-- KI-Zugang: Aufgaben lesen, anlegen und abhaken. Vorhandene Schlüssel bekommen das nicht von selbst.
ALTER TABLE api_tokens ADD COLUMN can_todos INTEGER NOT NULL DEFAULT 0;
