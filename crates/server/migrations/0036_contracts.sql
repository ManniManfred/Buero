-- Verträge: verknüpft mit Dokumenten, Buchungen ordnet Büro ihnen selbst zu
CREATE TABLE contracts (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    name       TEXT    NOT NULL,
    partner    TEXT    NOT NULL DEFAULT '',
    -- Vertragsnummer; steht sie im Verwendungszweck, gehört die Buchung hierher
    number     TEXT    NOT NULL DEFAULT '',
    start_date TEXT,
    end_date   TEXT,
    -- spätester Tag für die Kündigung
    cancel_by  TEXT,
    -- erwarteter Betrag in Hundertsteln (negativ = Ausgabe), alle `months` Monate (0 = unregelmäßig)
    amount     INTEGER,
    months     INTEGER NOT NULL DEFAULT 1,
    note       TEXT    NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL
);

CREATE TABLE contract_documents (
    contract_id INTEGER NOT NULL REFERENCES contracts(id) ON DELETE CASCADE,
    document_id INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    PRIMARY KEY (contract_id, document_id)
);
CREATE INDEX idx_contract_documents_document ON contract_documents(document_id);

-- Merkmale, an denen Büro Buchungen erkennt: Alles Ausgefüllte muss passen
CREATE TABLE contract_rules (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    contract_id INTEGER NOT NULL REFERENCES contracts(id) ON DELETE CASCADE,
    mandate     TEXT    NOT NULL DEFAULT '',
    creditor    TEXT    NOT NULL DEFAULT '',
    iban        TEXT    NOT NULL DEFAULT '',
    name        TEXT    NOT NULL DEFAULT '',
    amount      INTEGER
);
CREATE INDEX idx_contract_rules_contract ON contract_rules(contract_id);

ALTER TABLE bank_transactions ADD COLUMN contract_id INTEGER REFERENCES contracts(id) ON DELETE SET NULL;
-- Von Hand zugeordnet (mit leerem Vertrag: gehört zu keinem); die Erkennung lässt die Zeile in Ruhe
ALTER TABLE bank_transactions ADD COLUMN contract_manual INTEGER NOT NULL DEFAULT 0;
CREATE INDEX idx_bank_transactions_contract ON bank_transactions(contract_id);
