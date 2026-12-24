-- Bisher schloss „Hochladen“ (can_upload) auch Tags vergeben, Einordnen in Sammlungen und
-- Eintragen fehlender Daten ein; jetzt sind es einzelne Rechte. Vorhandene Schlüssel behalten alles.
ALTER TABLE api_tokens ADD COLUMN can_tag INTEGER NOT NULL DEFAULT 0;
ALTER TABLE api_tokens ADD COLUMN can_file INTEGER NOT NULL DEFAULT 0;
ALTER TABLE api_tokens ADD COLUMN can_date INTEGER NOT NULL DEFAULT 0;
UPDATE api_tokens SET can_tag = can_upload, can_file = can_upload, can_date = can_upload;
