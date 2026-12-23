-- Der Text von MuseScore-Dateien (Titel, Komponist, Liedtext, …) wird jetzt
-- ausgelesen: vorhandene Noten nach dem Start einmal neu verarbeiten.
UPDATE documents SET extract_status = 'pending', extract_error = NULL
WHERE lower(extension) IN ('mscz', 'mscx');
