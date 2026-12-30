-- Abgelehnte Vorschläge, eine PDF in einzelne Dokumente zu trennen
CREATE TABLE suggestion_split_rejects (
    document_id INTEGER PRIMARY KEY REFERENCES documents(id) ON DELETE CASCADE
);
