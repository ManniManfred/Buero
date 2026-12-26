-- Aufgabe, die an die Kündigung erinnert …
ALTER TABLE contracts ADD COLUMN todo_id INTEGER REFERENCES todos(id) ON DELETE SET NULL;
-- … und der Kündigungstag, für den sie angelegt wurde: Gelöschte kommen nicht wieder
ALTER TABLE contracts ADD COLUMN todo_for TEXT;
