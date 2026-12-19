-- The first schema: what Redbark gives for the chosen accounts, and a record of every run.
-- Money is INTEGER minor units (4250 is 42.50), negative for money out, never REAL. Currencies are lowercase ISO.
-- Dates are YYYY-MM-DD in the Redbark account's time zone; times are RFC 3339 in UTC.

CREATE TABLE connections (
    id          TEXT PRIMARY KEY,
    provider    TEXT,
    institution TEXT,
    status      TEXT,
    raw_json    TEXT NOT NULL,
    first_seen  TEXT NOT NULL,
    last_seen   TEXT NOT NULL
) STRICT;

-- Only accounts named in finance.toml are added. One taken out of the settings keeps its rows, with included = 0.
CREATE TABLE accounts (
    id             TEXT PRIMARY KEY,
    connection_id  TEXT,
    name           TEXT NOT NULL,
    nickname       TEXT,
    type           TEXT,
    currency       TEXT,
    status         TEXT,
    included       INTEGER NOT NULL CHECK (included IN (0, 1)),
    role           TEXT NOT NULL CHECK (role IN ('everyday', 'savings', 'card', 'brokerage')),
    raw_json       TEXT NOT NULL,
    first_seen     TEXT NOT NULL,
    last_seen      TEXT NOT NULL,
    -- The first day of the oldest month that a backfill has read, and whether it reached Redbark's limit.
    backfilled_from TEXT,
    backfill_done  INTEGER NOT NULL DEFAULT 0 CHECK (backfill_done IN (0, 1))
) STRICT;

-- A stored balance has no observed_at from Redbark, so the time it was fetched stands in.
CREATE TABLE balance_snapshots (
    account_id   TEXT NOT NULL REFERENCES accounts (id),
    observed_at  TEXT NOT NULL,
    fetched_at   TEXT NOT NULL,
    current      INTEGER,
    available    INTEGER,
    currency     TEXT NOT NULL,
    freshness    TEXT,
    raw_json     TEXT NOT NULL,
    PRIMARY KEY (account_id, observed_at)
) STRICT;

-- Posted transactions, by Redbark's id. A row Redbark stops returning is marked with vanished_at, never deleted.
CREATE TABLE transactions (
    id                TEXT PRIMARY KEY,
    account_id        TEXT NOT NULL REFERENCES accounts (id),
    date              TEXT NOT NULL,
    post_date         TEXT,
    amount            INTEGER NOT NULL,
    currency          TEXT NOT NULL,
    description       TEXT,
    merchant          TEXT,
    category          TEXT,
    provider_category TEXT,
    direction         TEXT,
    raw_json          TEXT NOT NULL,
    content_hash      TEXT NOT NULL,
    first_seen        TEXT NOT NULL,
    last_seen         TEXT NOT NULL,
    vanished_at       TEXT
) STRICT;

CREATE INDEX transactions_by_account_date ON transactions (account_id, date);
CREATE INDEX transactions_by_date ON transactions (date);

-- Pending transactions get new ids when they post, with no link to the posted one. So they are kept apart, and
-- each run replaces an account's pending rows as a whole: one can never become a second copy.
CREATE TABLE pending_transactions (
    account_id        TEXT NOT NULL REFERENCES accounts (id),
    id                TEXT NOT NULL,
    date              TEXT NOT NULL,
    amount            INTEGER NOT NULL,
    currency          TEXT NOT NULL,
    description       TEXT,
    merchant          TEXT,
    category          TEXT,
    provider_category TEXT,
    direction         TEXT,
    raw_json          TEXT NOT NULL,
    seen_at           TEXT NOT NULL,
    PRIMARY KEY (account_id, id)
) STRICT;

-- Every run. outcome is NULL while it runs, so a run that died shows as one that never finished.
CREATE TABLE sync_runs (
    id                   INTEGER PRIMARY KEY,
    kind                 TEXT NOT NULL CHECK (kind IN ('regular', 'reread', 'backfill')),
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
    key_expires_on       TEXT
) STRICT;
