-- Eigener Titel und eigenes Logo der Oberfläche (Einstellungen → Erscheinungsbild).
-- Genau eine Zeile; liegt in der Datenbank und ist damit Teil der Datensicherung.
CREATE TABLE branding (
    id         INTEGER PRIMARY KEY CHECK (id = 1),
    title      TEXT,
    logo       BLOB,
    logo_mime  TEXT,
    updated_at INTEGER NOT NULL DEFAULT 0
);
INSERT INTO branding (id) VALUES (1);
