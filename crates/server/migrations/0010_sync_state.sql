-- Änderungsstand für Sync-Ordner: zählt bei jeder Änderung hoch, die dort zu
-- sehen ist (Dokumente, Sammlungen, Zuordnungen). So genügt eine kurze Anfrage,
-- um festzustellen, dass es nichts Neues gibt. Als Trigger, damit kein
-- Schreibweg (Oberfläche, Mail-Abruf, KI-Zugang, …) vergessen werden kann.
CREATE TABLE sync_state (
    id  INTEGER PRIMARY KEY CHECK (id = 1),
    rev INTEGER NOT NULL
);
INSERT INTO sync_state (id, rev) VALUES (1, 1);

CREATE TRIGGER sync_documents_insert AFTER INSERT ON documents
BEGIN UPDATE sync_state SET rev = rev + 1; END;
CREATE TRIGGER sync_documents_delete AFTER DELETE ON documents
BEGIN UPDATE sync_state SET rev = rev + 1; END;
-- Nur was im Sync-Ordner ankommt, nicht z. B. der Stand der Texterkennung
CREATE TRIGGER sync_documents_update
AFTER UPDATE OF title, original_filename, size, version, file_mtime, updated_at ON documents
BEGIN UPDATE sync_state SET rev = rev + 1; END;

CREATE TRIGGER sync_collections_insert AFTER INSERT ON collections
BEGIN UPDATE sync_state SET rev = rev + 1; END;
CREATE TRIGGER sync_collections_delete AFTER DELETE ON collections
BEGIN UPDATE sync_state SET rev = rev + 1; END;
CREATE TRIGGER sync_collections_update AFTER UPDATE OF name, parent_id ON collections
BEGIN UPDATE sync_state SET rev = rev + 1; END;

CREATE TRIGGER sync_dc_insert AFTER INSERT ON document_collections
BEGIN UPDATE sync_state SET rev = rev + 1; END;
CREATE TRIGGER sync_dc_delete AFTER DELETE ON document_collections
BEGIN UPDATE sync_state SET rev = rev + 1; END;
CREATE TRIGGER sync_dc_update AFTER UPDATE ON document_collections
BEGIN UPDATE sync_state SET rev = rev + 1; END;
