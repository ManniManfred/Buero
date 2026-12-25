-- Papierkorb: Gelöschte Dokumente behalten alles (Versionen, Sammlungen, Tags,
-- Freigaben) und sind bis zum Wiederherstellen nur im Papierkorb zu sehen.
ALTER TABLE documents ADD COLUMN deleted_at INTEGER;
CREATE INDEX idx_documents_deleted ON documents(deleted_at) WHERE deleted_at IS NOT NULL;

-- Bleibt ein Unterdokument stehen, während sein Dokument im Papierkorb liegt, ist
-- es solange eigenständig (parent_id = NULL); hier steht, wohin es wieder gehört.
ALTER TABLE documents ADD COLUMN former_parent_id INTEGER REFERENCES documents(id) ON DELETE SET NULL;
CREATE INDEX idx_documents_former_parent ON documents(former_parent_id) WHERE former_parent_id IS NOT NULL;

-- Alle Dokumente außerhalb des Papierkorbs – zum Lesen immer diese Sicht nehmen
CREATE VIEW active_documents AS SELECT * FROM documents WHERE deleted_at IS NULL;

-- Für Sync-Ordner ist Verschieben in den Papierkorb bzw. zurück eine Änderung
CREATE TRIGGER sync_documents_trash AFTER UPDATE OF deleted_at ON documents
BEGIN UPDATE sync_state SET rev = rev + 1; END;
