-- Betriebs-Übersicht: Ort der Wettervorhersage und Nachrichtenquellen. Eine einzige Zeile.
CREATE TABLE farm_info (
    id    INTEGER PRIMARY KEY CHECK (id = 1),
    -- Ort für die Wettervorhersage (ohne Koordinaten = noch nicht gewählt)
    place TEXT NOT NULL DEFAULT '',
    lat   REAL,
    lon   REAL,
    -- RSS-/Atom-Adressen, eine je Zeile (leer = keine Nachrichten)
    feeds TEXT NOT NULL DEFAULT ''
);
INSERT INTO farm_info (id, feeds) VALUES (1,
    'https://www.agrarheute.com/news.xml' || char(10) ||
    'https://www.topagrar.com/top_agrar_online-10090692.xml');
