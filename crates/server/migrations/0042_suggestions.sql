-- Abgelehnte Vorschläge zum Einsortieren; die Vorschläge selbst werden nicht gespeichert
CREATE TABLE suggestion_rejects (
    document_id   INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    collection_id INTEGER NOT NULL REFERENCES collections(id) ON DELETE CASCADE,
    PRIMARY KEY (document_id, collection_id)
);
