-- Verlauf: wer wann was geändert hat (siehe history.rs). Namen stehen als Text darin,
-- damit Einträge auch nach dem Löschen von Benutzern und Sammlungen lesbar bleiben.
CREATE TABLE changes (
    id        INTEGER PRIMARY KEY AUTOINCREMENT,
    at        INTEGER NOT NULL,
    actor     TEXT    NOT NULL,
    -- document, collection, tag, farm, todo, todo_list, user
    kind      TEXT    NOT NULL,
    object_id INTEGER NOT NULL,
    title     TEXT    NOT NULL,
    -- siehe shared::Change::text
    field     TEXT    NOT NULL,
    -- Sammlung, Dokument, Tag … um das es geht
    ref_id    INTEGER,
    old       TEXT,
    new       TEXT
);
CREATE INDEX idx_changes_object ON changes(kind, object_id);
