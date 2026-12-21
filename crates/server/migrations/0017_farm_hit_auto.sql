-- HI-Tier: täglicher automatischer Abruf des Bestandsregisters (braucht eine gespeicherte PIN)
ALTER TABLE farm_hit ADD COLUMN auto INTEGER NOT NULL DEFAULT 0;
-- Stunde (deutsche Zeit, 0–23), ab der täglich abgerufen wird
ALTER TABLE farm_hit ADD COLUMN auto_hour INTEGER NOT NULL DEFAULT 5;
-- Letzter automatischer Versuch (Unix-Zeit), Fehler bzw. Ergebnis davon
ALTER TABLE farm_hit ADD COLUMN auto_last_run INTEGER;
ALTER TABLE farm_hit ADD COLUMN auto_error TEXT NOT NULL DEFAULT '';
ALTER TABLE farm_hit ADD COLUMN auto_result TEXT NOT NULL DEFAULT '';
-- 1 = letzter Versuch scheiterte vorübergehend (Server nicht erreichbar): stündlich erneut
ALTER TABLE farm_hit ADD COLUMN auto_retry INTEGER NOT NULL DEFAULT 0;
