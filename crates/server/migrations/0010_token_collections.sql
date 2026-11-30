-- Zugangsschlüssel optional auf ausgewählte Sammlungen (samt Untersammlungen)
-- einschränken. `scoped` bleibt gesetzt, auch wenn alle freigegebenen
-- Sammlungen gelöscht wurden – dann sieht der Schlüssel nichts.
ALTER TABLE api_tokens ADD COLUMN scoped INTEGER NOT NULL DEFAULT 0;

CREATE TABLE api_token_collections (
    token_id      INTEGER NOT NULL REFERENCES api_tokens(id) ON DELETE CASCADE,
    collection_id INTEGER NOT NULL REFERENCES collections(id) ON DELETE CASCADE,
    PRIMARY KEY (token_id, collection_id)
);
