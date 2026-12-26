-- Aus Microsoft To Do übernommene Aufgaben, damit ein erneuter Import sie überspringt
-- (user_id: wer importiert hat, 0 = Hauptanmeldung, daher kein Fremdschlüssel)
CREATE TABLE todo_imports (
    user_id INTEGER NOT NULL,
    source_id TEXT NOT NULL,
    todo_id INTEGER NOT NULL REFERENCES todos(id) ON DELETE CASCADE,
    PRIMARY KEY (user_id, source_id)
) WITHOUT ROWID;
CREATE INDEX idx_todo_imports_todo ON todo_imports(todo_id);
