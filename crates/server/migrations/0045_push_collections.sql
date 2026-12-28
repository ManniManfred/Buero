-- Neue Dokumente nur aus diesen Sammlungen (samt Untersammlungen) melden:
-- JSON-Liste von IDs, 0 = Eingang (ohne Sammlung). NULL = überall.
ALTER TABLE push_devices ADD COLUMN documents_in TEXT;
