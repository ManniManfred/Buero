-- Personen, denen Dokumente, Verträge und Bankkonten zugeordnet werden
CREATE TABLE persons (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    name       TEXT    NOT NULL,
    -- JJJJ-MM-TT
    birth_date TEXT,
    email      TEXT    NOT NULL DEFAULT '',
    phone      TEXT    NOT NULL DEFAULT '',
    address    TEXT    NOT NULL DEFAULT '',
    note       TEXT    NOT NULL DEFAULT '',
    -- Gekoppelter Benutzer; jeder gehört zu höchstens einer Person
    user_id    INTEGER UNIQUE REFERENCES users(id) ON DELETE SET NULL,
    -- Mit der Hauptanmeldung gekoppelt (sie steht nicht in users)
    for_main   INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);
CREATE UNIQUE INDEX idx_persons_main ON persons(for_main) WHERE for_main;

CREATE TABLE document_persons (
    document_id INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    person_id   INTEGER NOT NULL REFERENCES persons(id) ON DELETE CASCADE,
    PRIMARY KEY (document_id, person_id)
);
CREATE INDEX idx_document_persons_person ON document_persons(person_id);

CREATE TABLE contract_persons (
    contract_id INTEGER NOT NULL REFERENCES contracts(id) ON DELETE CASCADE,
    person_id   INTEGER NOT NULL REFERENCES persons(id) ON DELETE CASCADE,
    PRIMARY KEY (contract_id, person_id)
);
CREATE INDEX idx_contract_persons_person ON contract_persons(person_id);

CREATE TABLE account_persons (
    account_id INTEGER NOT NULL REFERENCES bank_accounts(id) ON DELETE CASCADE,
    person_id  INTEGER NOT NULL REFERENCES persons(id) ON DELETE CASCADE,
    PRIMARY KEY (account_id, person_id)
);
CREATE INDEX idx_account_persons_person ON account_persons(person_id);
