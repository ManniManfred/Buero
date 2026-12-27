-- Abgelehnte Vorschläge für Verträge und Personen (Sammlungen: suggestion_rejects)
CREATE TABLE suggestion_contract_rejects (
    document_id INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    contract_id INTEGER NOT NULL REFERENCES contracts(id) ON DELETE CASCADE,
    PRIMARY KEY (document_id, contract_id)
);
CREATE TABLE suggestion_person_rejects (
    document_id INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    person_id   INTEGER NOT NULL REFERENCES persons(id) ON DELETE CASCADE,
    PRIMARY KEY (document_id, person_id)
);
