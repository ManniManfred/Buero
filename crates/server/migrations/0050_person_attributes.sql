-- Frei benannte weitere Angaben zu einer Person, JSON: [{"name": "…", "value": "…"}] in Anzeigereihenfolge
ALTER TABLE persons ADD COLUMN attributes TEXT NOT NULL DEFAULT '[]';
