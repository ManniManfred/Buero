-- Landwirtschaft: Schläge (Feldstücke) und Tiere, denen Dokumente zugeordnet
-- werden (z. B. Bodenprobe → Schlag, Tierarztrechnung → Tier).

-- Ein-/Ausschalter (Einstellungen → Betrieb). Eine einzige Zeile.
CREATE TABLE farm_settings (
    id      INTEGER PRIMARY KEY CHECK (id = 1),
    enabled INTEGER NOT NULL DEFAULT 0
);
INSERT INTO farm_settings (id) VALUES (1);

CREATE TABLE farm_objects (
    id         INTEGER PRIMARY KEY,
    -- field = Schlag, animal = Tier
    kind       TEXT    NOT NULL CHECK (kind IN ('field', 'animal')),
    name       TEXT    NOT NULL,
    -- Schlag: Feldblock / FLIK; Tier: Ohrmarke
    number     TEXT    NOT NULL DEFAULT '',
    -- Schlag: Fläche in Hektar
    area       REAL,
    -- Schlag: aktuelle Kultur
    crop       TEXT    NOT NULL DEFAULT '',
    -- Tier: Tierart / Rasse
    species    TEXT    NOT NULL DEFAULT '',
    -- Tier: '' | weiblich | männlich | kastriert
    sex        TEXT    NOT NULL DEFAULT '',
    -- Tier: Geburtsdatum JJJJ-MM-TT
    birth_date TEXT,
    note       TEXT    NOT NULL DEFAULT '',
    -- Schlag abgegeben bzw. Tier abgegangen: bleibt mit seinen Dokumenten erhalten
    archived   INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);

CREATE TABLE document_farm (
    document_id INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    object_id   INTEGER NOT NULL REFERENCES farm_objects(id) ON DELETE CASCADE,
    PRIMARY KEY (document_id, object_id)
);
CREATE INDEX idx_document_farm_object ON document_farm(object_id);
