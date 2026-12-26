-- Gruppe einer Aufgabenliste. Nur ein Name: Ohne Listen gibt es sie nicht.
ALTER TABLE todo_lists ADD COLUMN folder TEXT NOT NULL DEFAULT '';
