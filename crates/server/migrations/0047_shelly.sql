-- Stromverbrauch von Shelly-Geräten über die Shelly-Cloud. Adresse und Schlüssel stehen
-- nicht hier, sondern in shelly.json im Datenverzeichnis (gehört nicht zum Backup).
CREATE TABLE shelly_settings (
    id           INTEGER PRIMARY KEY CHECK (id = 1),
    -- Strompreis je kWh in Hundertstel Cent, 0 = keine Kosten anzeigen
    price        INTEGER NOT NULL DEFAULT 0,
    last_success INTEGER,
    last_error   TEXT
);
INSERT INTO shelly_settings (id) VALUES (1);

-- Ein Messkanal eines Geräts (ein Gerät kann mehrere haben)
CREATE TABLE shelly_meters (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    device        TEXT    NOT NULL,
    channel       TEXT    NOT NULL,
    model         TEXT    NOT NULL DEFAULT '',
    -- Name aus der Shelly-App und eigener Name (leer = der aus der App)
    cloud_name    TEXT    NOT NULL DEFAULT '',
    name          TEXT    NOT NULL DEFAULT '',
    -- consumer, main (Zähler fürs ganze Haus), production (z. B. Solar), ignored
    kind          TEXT    NOT NULL DEFAULT 'consumer',
    online        INTEGER NOT NULL DEFAULT 0,
    -- Leistung in Watt beim letzten Abruf
    power         REAL,
    -- Zählerstände in Wh und wann sie gelesen wurden
    last_used     REAL    NOT NULL,
    last_returned REAL    NOT NULL,
    last_at       INTEGER NOT NULL,
    UNIQUE (device, channel)
);

-- Energie je Stunde in Wh
CREATE TABLE shelly_hours (
    meter_id INTEGER NOT NULL REFERENCES shelly_meters(id) ON DELETE CASCADE,
    -- Unix-Zeit des Stundenbeginns; Tag und Stunde in deutscher Ortszeit
    start    INTEGER NOT NULL,
    date     TEXT    NOT NULL,
    hour     INTEGER NOT NULL,
    used     REAL    NOT NULL,
    returned REAL    NOT NULL,
    PRIMARY KEY (meter_id, start)
) WITHOUT ROWID;
CREATE INDEX idx_shelly_hours_date ON shelly_hours(date);
