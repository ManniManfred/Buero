-- Typ eines Feldes aller Personen, siehe shared::FieldKind
ALTER TABLE person_fields ADD COLUMN kind TEXT NOT NULL DEFAULT 'text';
-- Werte zur Auswahl (Typ „choice“), JSON: ["…"]
ALTER TABLE person_fields ADD COLUMN options TEXT NOT NULL DEFAULT '[]';
