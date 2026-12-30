-- PDFs aus der Zeit vor dem Scan-Tag, die noch auf eine Textebene zu prüfen sind.
-- Geprüfte fallen heraus, damit ein von Hand entfernter Tag nicht wiederkommt.
CREATE TABLE scan_checks (
    document_id INTEGER PRIMARY KEY REFERENCES documents(id) ON DELETE CASCADE
);
INSERT INTO scan_checks SELECT id FROM documents WHERE lower(extension) = 'pdf' AND extract_status = 'done' AND IFNULL(content, '') <> '';
