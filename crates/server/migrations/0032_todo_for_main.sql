-- Aufgabe der Hauptanmeldung zugewiesen (sie steht nicht in users); assignee_id ist dann NULL
ALTER TABLE todos ADD COLUMN for_main INTEGER NOT NULL DEFAULT 0;
