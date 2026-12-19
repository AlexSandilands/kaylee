# Finance

Kaylee Finance reads the owner's bank accounts from [Redbark](https://redbark.com/docs) into a database on the host,
so that the sums are done at home and only what is asked for leaves it. It is **read only by design**: nothing in it
can move money or change anything at the bank.

It is its own program, `kaylee-finance`, in `finance/` in the repo, and runs as its own system user. The MCP server
never holds the Redbark key and never talks to Redbark.

## Read only, in layers

1. **Redbark cannot move money.** Its API has no payment or transfer endpoint. Its write scopes change only Redbark's
   own objects, such as categories and sync settings.
2. **The key holds read scopes only.** Every run asks Redbark (`GET /v2/me`) which scopes the key has, and stops before
   reading anything if it holds one beyond `data:read`, `account:read` and `connections:read`, or is a legacy key.
3. **The client can only read.** `finance/src/redbark/client.rs` sends GET and nothing else, to five paths: `/v2/me`,
   `/v2/connections`, `/v2/accounts`, `/v2/balances` and `/v2/transactions`, each with its own query parameters. It
   follows no redirects, and checks Redbark's page links the same way. A test reads the file to keep it so.

## The key

The key never goes in a file in plain text, a prompt, a shell history or the repo. It is encrypted with the host's
key by `systemd-creds`, and systemd gives it to the sync alone, in memory, for that run.

- **Make it** in Redbark with the scopes `data:read`, `account:read` and `connections:read`, expiring in 12 months,
  with no IP pin. Write the expiry date in `finance.toml` (below): Redbark gives no way to read it back with these
  scopes.
- **In the code** it is a `Secret` whose `Debug` says only that it is hidden, and its header is marked sensitive.
  Errors keep Redbark's error code and request id, and nothing else from an answer. The log has counts, codes and
  durations, never an amount, a description, an account name or the key. A test runs syncs with a made-up key against
  a fake Redbark that echoes it back, and looks for it in the log, the errors, a panic and the database's files.
- **CI fails** on anything in the repo that looks like a Redbark key.
- **When it expires**, each run and `kaylee-finance check` warn 30 days before. Redbark refuses an expired or revoked
  key with 401. The sync then stops at once, and so does any 403, without retrying.
- **If it leaks**, revoke it in Redbark, which takes effect at once, then make and install a new one.

## Settings: `/etc/kaylee/finance.toml`

Which accounts to sync, and when the key expires. It holds no secrets. It must belong to root and be writable by root
only, or it is not used; change it with `sudoedit`. The path is fixed.

```toml
[redbark]
key_expires_on = "2027-12-19"

# Only these are synced. Every other account is left out, and nothing about it is fetched or stored.
[[account]]
name = "Joint Savings"       # its name or nickname in Redbark
role = "savings"             # everyday, savings, card or brokerage

[[account]]
name = "Visa Platinum Rewards"
role = "card"
# id = "acct_…"              # only if two accounts have the same name
```

Each `[[account]]` must match exactly one account in Redbark, or the run stops and names the entry's number (never the
account's name). An account taken out of the file keeps what was saved, and is no longer read.

## What a sync does

`kaylee-finance sync` reads the chosen accounts, their balances and their transactions:

- **Posted transactions** are saved by Redbark's id. One that changes is updated in place, never added twice.
- **Pending transactions** get a new id when they post, with no link to the old one. So they are kept in a table of
  their own, and each run replaces an account's pending ones as a whole: one can never be counted twice.
- **A regular run** reads from 10 days before the newest posted transaction, as banks post late and change what they
  posted. An account with nothing yet starts with 90 days.
- **`sync --reread`** reads the last 90 days again, and marks posted transactions that Redbark no longer returns with
  `vanished_at`. Nothing is deleted.
- **`sync --backfill`** reads older months, one at a time, back to as far as Redbark goes (about 7 years). A backfill
  that stopped goes on from the oldest month it read.
- **`--dry-run`** does any of these on a copy of the database in memory, and changes nothing on disk.

Each account is written in one database transaction, so a run that fails halfway leaves whole accounts, and the next
run fills in the rest.

**Retries.** A 429 or 503 waits for Redbark's `Retry-After`, or 2 s, 4 s, 8 s… up to 5 minutes, at most 5 tries for a
request. A timeout or a cut-off answer is tried again the same way. Nothing waits past the run's deadline: 100 minutes,
or 6 hours for a backfill. One request is in flight at a time, at least 2 seconds apart. An answer that is not as
Redbark documents it fails the run, and the database keeps what it had.

**Unavailable accounts** are skipped, and the run ends as `partial`.

Every run is a row in `sync_runs`, written when it starts and finished when it ends: kind, outcome (`ok`, `partial` or
`failed`), error code and Redbark's request id, the counts, and the key's expiry from the settings. A run that died
shows as one that never finished.

Only one sync runs at a time: each takes a lock on `sync.lock` beside the database.

## The database

SQLite, in WAL mode, at `/var/lib/kaylee-finance/finance.db` (or systemd's `$STATE_DIRECTORY`). Money is in whole
minor units (4250 is 42.50), negative for money out, in the transaction's own currency, which can differ from the
account's. It is never converted. Each row keeps Redbark's whole JSON in `raw_json`.

| Table | What |
| - | - |
| `connections` | Redbark's bank connections |
| `accounts` | The chosen accounts, with their role, and `included` = 0 for one taken out of the settings |
| `balance_snapshots` | Current and available balance, by account and the time Redbark read it, with its freshness |
| `transactions` | Posted transactions, with a hash of their content, when they were first and last seen, and `vanished_at` |
| `pending_transactions` | Pending ones, replaced for each account on every run |
| `sync_runs` | Every run |

**Migrations** are the numbered `.sql` files in `finance/src/db/migrations/`, built into the program. Each runs in one
transaction, and `PRAGMA user_version` records how far the database is. They only go forward. Before migrating an
existing database, a full copy is made beside it, `finance.db.before-vN`. A database from a newer release is refused.

## Commands

```sh
kaylee-finance check                one GET /v2/me: the plan, the key's scopes, the time zone, and the expiry warning
kaylee-finance sync                 a regular run
kaylee-finance sync --reread        the last 90 days again
kaylee-finance sync --backfill      older months
kaylee-finance sync [...] --dry-run on a copy in memory
kaylee-finance version
```

They read the key from `$CREDENTIALS_DIRECTORY/redbark-api-key`, which systemd sets up for the sync's unit only, and
refuse to run as root. The package does not install `kaylee-finance` yet.

## Not checked against the real Redbark

Everything here was built and tested against a fake Redbark, shaped by Redbark's documentation of version
`2026-10-01.wattle`. These were not tried with a real key:

- Redbark documents a transaction's `status` as a string without listing its values. The sync takes `pending` and
  `posted`, and fails the run, naming any other value it meets.
- Whether accounts not ticked in Redbark are listed at all, and what a credit card account looks like.
- The format of `Retry-After`. Seconds are followed; a date falls back to the backoff.
- How long Redbark's page links last. One it no longer accepts (`page_invalid`) starts the list again, once.
