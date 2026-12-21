-- HI-Tier (Herkunftssicherungs- und Informationssystem für Tiere): Zugang für
-- den Abruf des Bestandsregisters über die REST-Schnittstelle. Eine einzige Zeile.
CREATE TABLE farm_hit (
    id        INTEGER PRIMARY KEY CHECK (id = 1),
    -- Betriebsnummer, 15-stellig (276 + 12 Ziffern)
    bnr       TEXT    NOT NULL DEFAULT '',
    -- Mitbenutzerkennung, i. d. R. 0
    mbn       TEXT    NOT NULL DEFAULT '0',
    -- PIN, nur wenn gespeichert (sonst bei jedem Abruf einzugeben)
    pin       TEXT    NOT NULL DEFAULT '',
    -- 1 = Testsystem (HitTest3) statt Produktion (HitCom3)
    test      INTEGER NOT NULL DEFAULT 0,
    -- Datum (JJJJ-MM-TT) des letzten übernommenen Abrufs
    last_sync TEXT
);
INSERT INTO farm_hit (id) VALUES (1);
