-- Benutzer optional auf ausgewählte Sammlungen (samt Untersammlungen)
-- einschränken. `scoped` bleibt gesetzt, auch wenn alle freigegebenen
-- Sammlungen gelöscht wurden – dann sieht der Benutzer keine Dokumente.
-- Für Verwalter gilt die Einschränkung nicht.
ALTER TABLE users ADD COLUMN scoped INTEGER NOT NULL DEFAULT 0;

CREATE TABLE user_collections (
    user_id       INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    collection_id INTEGER NOT NULL REFERENCES collections(id) ON DELETE CASCADE,
    -- 0 = nur lesen
    can_write     INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (user_id, collection_id)
);
