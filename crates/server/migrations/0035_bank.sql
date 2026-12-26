-- Bankkonten über FinTS. Anmeldename, PIN und Sitzungsstand stehen nicht hier,
-- sondern in bank.json im Datenverzeichnis (gehört nicht zum Backup).
CREATE TABLE bank_settings (
    id         INTEGER PRIMARY KEY CHECK (id = 1),
    -- Produkt-ID der Deutschen Kreditwirtschaft
    product_id TEXT NOT NULL DEFAULT ''
);
INSERT INTO bank_settings (id) VALUES (1);

CREATE TABLE bank_connections (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    -- Zufällige Kennung, unter der bank.json die Zugangsdaten führt
    secret_key   TEXT    NOT NULL UNIQUE,
    name         TEXT    NOT NULL,
    blz          TEXT    NOT NULL,
    -- täglich abrufen (nur mit gespeicherter PIN)
    auto         INTEGER NOT NULL DEFAULT 0,
    -- Automatischer Abruf ruht, bis jemand selbst abruft (TAN nötig, PIN falsch …)
    needs_user   INTEGER NOT NULL DEFAULT 0,
    last_run     INTEGER,
    last_success INTEGER,
    last_error   TEXT,
    last_new     INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE bank_accounts (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    connection_id INTEGER NOT NULL REFERENCES bank_connections(id) ON DELETE CASCADE,
    -- Kennung des Kontos bei der Bank, bleibt über Anmeldungen gleich
    account_key   TEXT    NOT NULL,
    name          TEXT    NOT NULL DEFAULT '',
    owner         TEXT    NOT NULL DEFAULT '',
    iban          TEXT    NOT NULL DEFAULT '',
    number        TEXT    NOT NULL DEFAULT '',
    currency      TEXT    NOT NULL DEFAULT 'EUR',
    -- Beträge in Hundertsteln
    balance       INTEGER,
    balance_date  TEXT,
    available     INTEGER,
    -- Umsätze sind bis zu diesem Tag (JJJJ-MM-TT) abgerufen
    fetched_to    TEXT,
    UNIQUE (connection_id, account_key)
);

CREATE TABLE bank_transactions (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id   INTEGER NOT NULL REFERENCES bank_accounts(id) ON DELETE CASCADE,
    date         TEXT    NOT NULL,
    value_date   TEXT,
    -- negativ = Abbuchung
    amount       INTEGER NOT NULL,
    currency     TEXT    NOT NULL,
    -- Gegenseite
    name         TEXT    NOT NULL DEFAULT '',
    iban         TEXT    NOT NULL DEFAULT '',
    purpose      TEXT    NOT NULL DEFAULT '',
    posting_text TEXT    NOT NULL DEFAULT '',
    end_to_end   TEXT    NOT NULL DEFAULT '',
    -- Lastschriften: Mandatsreferenz und Gläubiger-ID
    mandate      TEXT    NOT NULL DEFAULT '',
    creditor     TEXT    NOT NULL DEFAULT '',
    -- vorgemerkt; diese Zeilen ersetzt jeder Abruf
    pending      INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_bank_transactions_account ON bank_transactions(account_id, date);
CREATE INDEX idx_bank_transactions_date ON bank_transactions(date);
