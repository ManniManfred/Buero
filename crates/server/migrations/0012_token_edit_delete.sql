-- Zugangsschlüssel dürfen optional Dokumente bearbeiten (Titel, Notiz, Datum,
-- Tags, Sammlungen) bzw. endgültig löschen
ALTER TABLE api_tokens ADD COLUMN can_edit INTEGER NOT NULL DEFAULT 0;
ALTER TABLE api_tokens ADD COLUMN can_delete INTEGER NOT NULL DEFAULT 0;
