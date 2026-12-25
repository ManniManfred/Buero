-- Aufgaben: Listen mit Board-Spalten. Aufgaben lassen sich mit Dokumenten,
-- Schlägen und Tieren verknüpfen; wird ein solches gelöscht, bleibt die Aufgabe.
CREATE TABLE todo_lists (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    name       TEXT    NOT NULL,
    color      TEXT,
    created_at INTEGER NOT NULL
);

-- Spalten des Boards. „Erledigt“ ist keine Spalte, sondern ergibt sich aus todos.done_at.
CREATE TABLE todo_columns (
    id       INTEGER PRIMARY KEY AUTOINCREMENT,
    list_id  INTEGER NOT NULL REFERENCES todo_lists(id) ON DELETE CASCADE,
    name     TEXT    NOT NULL,
    position INTEGER NOT NULL
);
CREATE INDEX idx_todo_columns_list ON todo_columns(list_id);

CREATE TABLE todos (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    list_id    INTEGER NOT NULL REFERENCES todo_lists(id) ON DELETE CASCADE,
    -- NULL = erste Spalte der Liste
    column_id  INTEGER REFERENCES todo_columns(id) ON DELETE SET NULL,
    title      TEXT    NOT NULL,
    note       TEXT    NOT NULL DEFAULT '',
    -- Fällig am JJJJ-MM-TT
    due        TEXT,
    starred    INTEGER NOT NULL DEFAULT 0,
    -- Reihenfolge innerhalb der Liste, kleinste zuerst
    position   INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    done_at    INTEGER
);
CREATE INDEX idx_todos_list ON todos(list_id);
CREATE INDEX idx_todos_column ON todos(column_id);

-- Tag (JJJJ-MM-TT), für den eine Aufgabe in „Mein Tag“ steht – je Person
CREATE TABLE todo_days (
    todo_id INTEGER NOT NULL REFERENCES todos(id) ON DELETE CASCADE,
    -- 0 = Hauptanmeldung (BUERO_PASSWORD)
    user_id INTEGER NOT NULL DEFAULT 0,
    day     TEXT    NOT NULL,
    PRIMARY KEY (todo_id, user_id)
);

CREATE TABLE todo_steps (
    todo_id  INTEGER NOT NULL REFERENCES todos(id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    title    TEXT    NOT NULL,
    done     INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (todo_id, position)
);

CREATE TABLE todo_documents (
    todo_id     INTEGER NOT NULL REFERENCES todos(id) ON DELETE CASCADE,
    document_id INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    PRIMARY KEY (todo_id, document_id)
);
CREATE INDEX idx_todo_documents_document ON todo_documents(document_id);

CREATE TABLE todo_farm (
    todo_id   INTEGER NOT NULL REFERENCES todos(id) ON DELETE CASCADE,
    object_id INTEGER NOT NULL REFERENCES farm_objects(id) ON DELETE CASCADE,
    PRIMARY KEY (todo_id, object_id)
);
CREATE INDEX idx_todo_farm_object ON todo_farm(object_id);

INSERT INTO todo_lists (id, name, created_at) VALUES (1, 'Aufgaben', CAST(strftime('%s', 'now') AS INTEGER));
INSERT INTO todo_columns (list_id, name, position) VALUES (1, 'Offen', 0), (1, 'In Arbeit', 1);
