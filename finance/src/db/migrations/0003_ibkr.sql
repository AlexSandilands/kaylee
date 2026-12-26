-- Interactive Brokers straight from IBKR, beside Redbark. A report also has the account's cash, its dividends, fees
-- and interest, and what the whole account was worth on each day, which Redbark does not give.

-- Which service an account is read from. Each one's runs include and leave out only their own accounts.
ALTER TABLE accounts ADD COLUMN source TEXT NOT NULL DEFAULT 'redbark' CHECK (source IN ('redbark', 'ibkr'));
-- The Flex query an IBKR account was read with. With another one in the settings, it may no longer be the account.
ALTER TABLE accounts ADD COLUMN flex_query TEXT;

-- IBKR's prices have more digits than the currency. The INTEGER columns hold them rounded; these hold all of it.
ALTER TABLE holdings_snapshots ADD COLUMN average_price_exact TEXT;
ALTER TABLE holdings_snapshots ADD COLUMN current_price_exact TEXT;
ALTER TABLE trades ADD COLUMN price_exact TEXT;

-- What the id of an IBKR account is made with, beside its number, so that nobody can work the number out from the id.
CREATE TABLE account_id_key (key BLOB NOT NULL) STRICT;
INSERT INTO account_id_key (key) VALUES (randomblob(32));

-- Each report saved, by the last day it covers. Its cash is of that day; its positions can be from a day before.
CREATE TABLE brokerage_reports (
    account_id TEXT NOT NULL REFERENCES accounts (id),
    day        TEXT NOT NULL,
    fetched_at TEXT NOT NULL,
    PRIMARY KEY (account_id, day)
) STRICT;

-- Cash in each currency, on the same days as brokerage_reports.
CREATE TABLE brokerage_cash (
    account_id TEXT NOT NULL REFERENCES accounts (id),
    day        TEXT NOT NULL,
    currency   TEXT NOT NULL,
    amount     INTEGER NOT NULL,
    settled    INTEGER,
    raw_json   TEXT NOT NULL,
    fetched_at TEXT NOT NULL,
    PRIMARY KEY (account_id, day, currency)
) STRICT;

-- What the whole account was worth at the end of a day, in its base currency, as IBKR converted it.
CREATE TABLE brokerage_values (
    account_id TEXT NOT NULL REFERENCES accounts (id),
    day        TEXT NOT NULL,
    value      INTEGER NOT NULL,
    currency   TEXT NOT NULL,
    raw_json   TEXT NOT NULL,
    fetched_at TEXT NOT NULL,
    PRIMARY KEY (account_id, day)
) STRICT;

-- Dividends, tax, interest, fees, deposits and withdrawals. Upserted on IBKR's id, and never deleted.
CREATE TABLE cash_movements (
    id           TEXT PRIMARY KEY,
    account_id   TEXT NOT NULL REFERENCES accounts (id),
    day          TEXT NOT NULL,
    type         TEXT NOT NULL,
    symbol       TEXT,
    amount       INTEGER NOT NULL,
    currency     TEXT NOT NULL,
    description  TEXT,
    raw_json     TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    first_seen   TEXT NOT NULL,
    last_seen    TEXT NOT NULL
) STRICT;

CREATE INDEX cash_movements_by_account_day ON cash_movements (account_id, day);

-- A new kind of run, and its counts. SQLite cannot change a CHECK, so the table is made again with the same rows.
CREATE TABLE sync_runs_next (
    id                   INTEGER PRIMARY KEY,
    kind                 TEXT NOT NULL CHECK (kind IN ('regular', 'reread', 'backfill', 'holdings', 'ibkr')),
    started_at           TEXT NOT NULL,
    finished_at          TEXT,
    outcome              TEXT CHECK (outcome IN ('ok', 'partial', 'failed')),
    error_code           TEXT,
    request_id           TEXT,
    requests             INTEGER NOT NULL DEFAULT 0,
    accounts             INTEGER NOT NULL DEFAULT 0,
    accounts_skipped     INTEGER NOT NULL DEFAULT 0,
    transactions_new     INTEGER NOT NULL DEFAULT 0,
    transactions_changed INTEGER NOT NULL DEFAULT 0,
    pending              INTEGER NOT NULL DEFAULT 0,
    vanished             INTEGER NOT NULL DEFAULT 0,
    -- When the key of this run expires: Redbark's, or for an ibkr run IBKR's token.
    key_expires_on       TEXT,
    holdings             INTEGER NOT NULL DEFAULT 0,
    trades_new           INTEGER NOT NULL DEFAULT 0,
    trades_changed       INTEGER NOT NULL DEFAULT 0,
    movements_new        INTEGER NOT NULL DEFAULT 0,
    movements_changed    INTEGER NOT NULL DEFAULT 0
) STRICT;

INSERT INTO sync_runs_next (id, kind, started_at, finished_at, outcome, error_code, request_id, requests, accounts,
    accounts_skipped, transactions_new, transactions_changed, pending, vanished, key_expires_on, holdings, trades_new,
    trades_changed)
SELECT id, kind, started_at, finished_at, outcome, error_code, request_id, requests, accounts, accounts_skipped,
    transactions_new, transactions_changed, pending, vanished, key_expires_on, holdings, trades_new, trades_changed
FROM sync_runs;

DROP TABLE sync_runs;
ALTER TABLE sync_runs_next RENAME TO sync_runs;
