-- Brokerage accounts: what they hold each day, and their trades. Redbark gives these for brokerage accounts only,
-- and only on its Professional plan. Quantities are TEXT, kept exactly as Redbark gives them; money is INTEGER minor
-- units as everywhere else, each with its own currency.

-- One snapshot of an account per day, in the owner's time zone: a later run the same day replaces it.
CREATE TABLE holdings_snapshots (
    account_id     TEXT NOT NULL REFERENCES accounts (id),
    day            TEXT NOT NULL,
    holding_id     TEXT NOT NULL,
    symbol         TEXT NOT NULL,
    name           TEXT,
    exchange       TEXT,
    currency       TEXT NOT NULL,
    quantity       TEXT NOT NULL,
    average_price  INTEGER,
    current_price  INTEGER,
    market_value   INTEGER,
    unrealized_pnl INTEGER,
    -- The currency of the four amounts above. Redbark gives one per amount; a snapshot whose amounts disagree is
    -- refused, so one column is enough.
    value_currency TEXT,
    raw_json       TEXT NOT NULL,
    fetched_at     TEXT NOT NULL,
    PRIMARY KEY (account_id, day, holding_id)
) STRICT;

-- Each day an account's holdings were read, even when it held nothing: an empty answer is news too, so the
-- question shows the account empty rather than an older day's positions, and health sees that it was read.
CREATE TABLE holdings_reads (
    account_id TEXT NOT NULL REFERENCES accounts (id),
    day        TEXT NOT NULL,
    fetched_at TEXT NOT NULL,
    holdings   INTEGER NOT NULL,
    PRIMARY KEY (account_id, day)
) STRICT;

-- Upserted on Redbark's id, like posted transactions. Never deleted.
CREATE TABLE trades (
    id              TEXT PRIMARY KEY,
    account_id      TEXT NOT NULL REFERENCES accounts (id),
    trade_date      TEXT NOT NULL,
    settlement_date TEXT,
    symbol          TEXT NOT NULL,
    name            TEXT,
    type            TEXT NOT NULL,
    quantity        TEXT NOT NULL,
    currency        TEXT NOT NULL,
    price           INTEGER NOT NULL,
    price_currency  TEXT NOT NULL,
    total_amount    INTEGER NOT NULL,
    total_currency  TEXT NOT NULL,
    fees            INTEGER NOT NULL,
    fees_currency   TEXT NOT NULL,
    description     TEXT,
    raw_json        TEXT NOT NULL,
    content_hash    TEXT NOT NULL,
    first_seen      TEXT NOT NULL,
    last_seen       TEXT NOT NULL
) STRICT;

CREATE INDEX trades_by_account_date ON trades (account_id, trade_date);

-- A new kind of run, and its counts. SQLite cannot change a CHECK, so the table is made again with the same rows.
CREATE TABLE sync_runs_next (
    id                   INTEGER PRIMARY KEY,
    kind                 TEXT NOT NULL CHECK (kind IN ('regular', 'reread', 'backfill', 'holdings')),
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
    key_expires_on       TEXT,
    holdings             INTEGER NOT NULL DEFAULT 0,
    trades_new           INTEGER NOT NULL DEFAULT 0,
    trades_changed       INTEGER NOT NULL DEFAULT 0
) STRICT;

INSERT INTO sync_runs_next (id, kind, started_at, finished_at, outcome, error_code, request_id, requests, accounts,
    accounts_skipped, transactions_new, transactions_changed, pending, vanished, key_expires_on)
SELECT id, kind, started_at, finished_at, outcome, error_code, request_id, requests, accounts, accounts_skipped,
    transactions_new, transactions_changed, pending, vanished, key_expires_on
FROM sync_runs;

DROP TABLE sync_runs;
ALTER TABLE sync_runs_next RENAME TO sync_runs;
