-- Projekte, denen Arbeitszeiten zugeordnet werden
CREATE TABLE projects (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    name       TEXT    NOT NULL UNIQUE COLLATE NOCASE,
    -- Abgeschlossen: nicht mehr zur Auswahl, die Zeiten bleiben zugeordnet
    archived   INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);

-- Gelöscht werden nur Projekte ohne Zeiten
ALTER TABLE work_times ADD COLUMN project_id INTEGER REFERENCES projects(id);
CREATE INDEX idx_work_times_project ON work_times(project_id) WHERE project_id IS NOT NULL;
