-- Vorschaubild aus dem MuseScore-Archiv: für vorhandene Noten nach dem Start nachholen.
UPDATE documents SET extract_status = 'pending', extract_error = NULL
WHERE lower(extension) = 'mscz' AND has_thumbnail = 0;
