# Finance

Kaylee Finance reads the owner's bank accounts from [Redbark](https://redbark.com/docs) into a database on the host,
so that the sums are done at home and only what is asked for leaves it. It can also read a brokerage account straight
from [Interactive Brokers](#an-account-at-interactive-brokers) (IBKR), without Redbark. It is **read only by design**:
nothing in it can move money, trade, or change anything at the bank or the broker.

It is its own program, `kaylee-finance`, in `finance/` in the repo, and runs as its own system user. The MCP server
never holds the Redbark key or IBKR's token, and never talks to either. Its [finance tools](#kaylees-finance-tools)
only ask a read service on the host a fixed set of questions. The same service draws a [dashboard](#the-dashboard) for
the owner, on the tailnet only.

## Read only, in layers

1. **Redbark cannot move money.** Its API has no payment or transfer endpoint. Its write scopes change only Redbark's
   own objects, such as categories and sync settings.
2. **The key holds read scopes only.** Every run asks Redbark (`GET /v2/me`) which scopes the key has, and stops before
   reading anything if it holds one beyond `data:read`, `account:read` and `connections:read`, or is a legacy key.
3. **The client can only read.** `finance/src/redbark/client.rs` sends GET and nothing else, to seven paths: `/v2/me`,
   `/v2/connections`, `/v2/accounts`, `/v2/balances`, `/v2/transactions`, `/v2/holdings` and `/v2/trades`, each with
   its own query parameters. It
   follows no redirects, and checks Redbark's page links the same way. A test reads the file to keep it so.
4. **The same for IBKR.** Its Flex Web Service only hands over reports that the owner defined in its portal: it has no
   call that trades, moves money or changes a setting, and its token opens nothing else. `finance/src/ibkr/client.rs`
   sends GET and nothing else, to IBKR's fixed addresses, and follows no redirects. A test reads that file too.
5. **The answers only read.** The read service opens the database read only and with `query_only`, so SQLite itself
   refuses a write. Its only network is loopback, where it draws the dashboard: it can reach no other address.

## The key

The key never goes in a file in plain text, a prompt, a shell history or the repo. It is encrypted with the host's
key by `systemd-creds`, and systemd gives it to the sync's unit alone, in memory, for that run
([running on the host](#running-on-the-host)).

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

Which accounts to sync, when the key expires, whom the backups are encrypted to, which user the read service
answers, and which Tailscale login sees the dashboard. It holds no secrets. It must
belong to root and be writable by root only, or it is not used; change it with `sudoedit`. The path is fixed.
`kaylee setup finance` copies the example from `/usr/share/kaylee/finance.toml` (`finance/example.toml` in the repo),
which has the owner's five accounts.

```toml
[redbark]
key_expires_on = "2027-12-19"

[backup]
recipients = ["age1pq1..."]  # age public keys; see Backups

[serve]
owner_uid = 1000             # the user the MCP server runs as (`id -u`); never 0

[dashboard]                  # both, or neither and the dashboard is off; see The dashboard
host = "host.tailnet-name.ts.net"  # this host's name on the tailnet
login = "you@example.com"    # your Tailscale login

# Only these are synced. Every other account is left out, and nothing about it is fetched or stored.
[[account]]
name = "Joint Savings"       # its name or nickname in Redbark
role = "savings"             # everyday, savings, card or brokerage

[[account]]
name = "Visa Platinum Rewards"
role = "card"
# id = "acct_…"              # only if two accounts have the same name
due_day = 20                 # cards only: the day of the month the bill is due,
statement_day = 25           # the day the statement closes,
pays_from = "Joint Streamline"  # and the everyday or savings account that pays it

[[account]]
name = "IBKR"
role = "brokerage"           # a brokerage account: see Brokerage accounts
source = "ibkr"              # read from IBKR, not from Redbark; the name is then yours to choose

[ibkr]                       # only for source = "ibkr"
query_id = "123456"          # the Flex query's number, as IBKR shows it
token_expires_on = "2027-12-19"  # for the warnings 30 days before
```

One account at most can have `source = "ibkr"`, and at least one other must come from Redbark. Each other `[[account]]` must match exactly one account in Redbark, or
the run stops and names the entry's number (never the account's name). An account taken out of the file keeps what was
saved, and is no longer read. The role must agree with Redbark: an account Redbark lists as a brokerage must have
`role = "brokerage"`, and only such an account may.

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

## Brokerage accounts

A brokerage account can be read in two ways:

| | Straight from IBKR (`source = "ibkr"`) | Through Redbark |
| - | - | - |
| Which brokers | Interactive Brokers | Those that Redbark's SnapTrade connection has |
| Needs | A Flex query and a token, both free at IBKR | Redbark's Professional plan |
| Gives | Holdings, trades, cash, dividends, tax, fees, deposits, and the account's value each day | Holdings, and the trades that the broker gives SnapTrade |

IBKR gives SnapTrade no trades, so through Redbark an account there has its holdings only.

### Through Redbark

Such an account has no balance or transactions in Redbark: it has holdings and trades. Redbark gives those only on
its **Professional plan**. Without it Redbark answers
`professional_required`, and the holdings run stops with exit 78 and says so, keeping what it had.

- **The bank runs leave it out.** The regular, reread and backfill runs never ask Redbark about a brokerage account.
- **`sync --holdings`** (`kaylee-finance-holdings.timer`, daily at 10:30, after the US market closes) reads each
  brokerage account's holdings into a snapshot for the day, and its trades. A second run the same day replaces that
  day's snapshot. Trades are saved by Redbark's id, like posted transactions: a first run reads a year of them, and
  each later one from 10 days before the newest. With no brokerage in `finance.toml` it reads nothing and ends.
- **Quantities are kept exactly** as Redbark writes them (`"0.000125"`), as text: a plain decimal is all that is
  accepted, and a quantity is never turned into a float. Prices, values and gains are whole minor units with their
  currency, as everywhere else. A holding whose amounts are in more than one currency fails the run.
- **A trade's date** may come as a day or as a time; a time keeps the day Redbark wrote.

### An account at Interactive Brokers

IBKR's [Flex Web Service](https://www.ibkrguides.com/clientportal/performanceandstatements/flex-web-service.htm) hands
over a report that you define once in its portal, a Flex query. `sync --ibkr` (`kaylee-finance-ibkr.timer`, daily at
21:20) fetches it. IBKR makes a day's report after the US market has closed, during its night, so the data is a day
old. It is not for prices during the day.

**In IBKR's Client Portal**, once:

1. Under Performance & Reports, Flex Queries, make an **Activity Flex Query** for the one account, with these sections:

   | Section | Options | Fields |
   | - | - | - |
   | Open Positions | Summary | Select All |
   | Trades | Execution | Select All |
   | Cash Report | Currency Breakout | Select All |
   | Cash Transactions | All types, and Detail | Select All |
   | Net Asset Value (NAV) in Base | | Select All |
   | Account Information | | Currency only: the rest is your name and address, which nothing here needs |

   Under Delivery Configuration: format **XML**, period **Last 365 Calendar Days**. Under General Configuration: date
   format **yyyy-MM-dd**, and Breakout by Day **No**. Other sections are ignored.
2. Its number is `query_id` in `finance.toml`.
3. On the same page, under **Flex Web Service**, turn it on and make a token with the longest expiry it offers, a year
   at most. Leave the IP address empty. Its expiry is `token_expires_on`.
4. Then `kaylee setup finance`, which shows how to install the token, turns on the timer, and runs the first read. A
   query that lacks something is refused, in words that say what to change; `journalctl -u kaylee-finance-ibkr.service`
   has them.

**What a run does.** The first asks for 365 days, the most that IBKR gives at once, and each later one for the days
since the newest report and 10 more, as IBKR corrects trades and dividends for some days. The whole report is checked
before anything is written, and then saved in one database transaction. Holdings are a snapshot for the day that IBKR
dates them, and cash one for the report's last day, which can be later. Trades, cash movements and daily values are
saved by IBKR's id or by day, so none is counted twice. Prices and quantities are kept exactly, and amounts are rounded
to whole minor units. Nothing is converted here: only the account's value is in its base currency, as IBKR converted it.
Nothing keeps IBKR's account number: the account gets an id made from it and a random key that stays in the database. A
number that IBKR writes inside a description stays there. With another `query_id` in the settings, the account counts as
not read, and no answer shows it, until a run has worked with it. A brokerage account moved here from Redbark is no
longer shown as Redbark's as soon as the settings say so. A query moved to another account reads what that one lacks, up
to a year. A report that starts after the last one ended is refused, as it would leave a gap: the query's period is then
too short. One that ends before the last one saved, or has positions of an earlier day, is refused too, as it would undo
IBKR's corrections or leave old positions looking new.

**The token** is treated as [the key](#the-key) is: encrypted by `systemd-creds`, for `kaylee-finance-ibkr.service`
alone, never in a file, a prompt or the log. It can only fetch Flex reports, but those show the whole account. IBKR
takes it in the URL, so a URL is never logged and never in an error, and a report that has the token in it is refused.
**If it leaks**, make a new one in IBKR: that ends the one before.

**Pacing.** IBKR allows a token 10 requests a minute, so they are 10 seconds apart. A report that is not ready is asked
for again every 30 seconds, up to the run's 30 minutes. The next day's run picks up what this one missed.

**To stop reading it**, take the account and `[ibkr]` out of `finance.toml`, and turn off the timer:
`sudo systemctl disable --now kaylee-finance-ibkr.timer`. What was saved stays. The token stays too, until you end it
in IBKR and run `sudo rm /etc/credstore.encrypted/ibkr-flex-token`.

## The database

SQLite, in WAL mode, at `/var/lib/kaylee-finance/finance.db` (or systemd's `$STATE_DIRECTORY`). Money is in whole
minor units (4250 is 42.50), negative for money out, in the transaction's own currency, which can differ from the
account's. It is never converted. Each row keeps Redbark's whole JSON in `raw_json`, or IBKR's fields without the
account's number and alias. Times are UTC, written
`2026-12-19T01:30:00Z`, so they sort as text. A balance whose amounts are in more than one currency fails the run.

| Table | What |
| - | - |
| `connections` | Redbark's bank connections, only those that hold an account in the settings |
| `account_id_key` | The random key that IBKR accounts' ids are made with |
| `accounts` | The chosen accounts, with their role, their `source` (`redbark` or `ibkr`), and `included` = 0 for one taken out of the settings |
| `balance_snapshots` | Current and available balance, by account and the time Redbark read it, with its freshness |
| `transactions` | Posted transactions, with a hash of their content, when they were first and last seen, and `vanished_at` |
| `pending_transactions` | Pending ones, replaced for each account on every run |
| `holdings_snapshots` | What each brokerage account held, one snapshot a day, with quantity, prices, value and gain |
| `holdings_reads` | Each day a brokerage account was read, and how many holdings it had, so one that holds nothing still shows as read |
| `trades` | A brokerage account's trades, by Redbark's or IBKR's id, with a hash of their content |
| `brokerage_reports` | IBKR only: the last day of each report saved, which says how old the newest is |
| `brokerage_cash` | IBKR only: the cash held in each currency, one snapshot for the last day of each report |
| `brokerage_values` | IBKR only: what the whole account was worth each day, in its base currency |
| `cash_movements` | IBKR only: dividends, tax, interest, fees, deposits and withdrawals, by IBKR's id |
| `sync_runs` | Every run |

**Migrations** are the numbered `.sql` files in `finance/src/db/migrations/`, built into the program. Each runs in one
transaction, and `PRAGMA user_version` records how far the database is. They only go forward. Before migrating an
existing database, a full copy is made beside it, `finance.db.before-vN`. A database from a newer release is refused.

## Running on the host

Kaylee Finance runs as its own system user, `kaylee-finance`, without a shell or a home of its own. The package makes
the user and `/var/lib/kaylee-finance` (0700, its user's only), through pacman's own systemd hooks: the package still
has no install script. Agents run as the owner, so they can read neither the bank data nor the key.

| Unit | What | When |
| - | - | - |
| `kaylee-finance-sync@regular.service` | A regular sync | `kaylee-finance-sync.timer`: every 2 hours from 06:00 to midnight |
| `kaylee-finance-sync@reread.service` | The last 90 days again | `kaylee-finance-reread.timer`: 03:00 |
| `kaylee-finance-sync@holdings.service` | [Brokerage](#brokerage-accounts) holdings and trades | `kaylee-finance-holdings.timer`: 10:30 |
| `kaylee-finance-ibkr.service` | The report from [IBKR](#an-account-at-interactive-brokers) | `kaylee-finance-ibkr.timer`: 21:20, only with such an account |
| `kaylee-finance-sync@backfill.service` | Older months | By hand, once |
| `kaylee-finance-sync@check.service` | One `GET /v2/me` | By `kaylee setup finance`, and by hand after a new key |
| `kaylee-finance-backup.service` | An encrypted backup | `kaylee-finance-backup.timer`: 03:30 |
| `kaylee-finance-serve.service` | The [read service](#kaylees-finance-tools) | Always, once `kaylee setup finance` turned it on |

Times are New Zealand time. The timers catch up on a run missed while the host was off, a few minutes late at random.

**Only `kaylee-finance-sync@.service` gets the Redbark key** (`LoadCredentialEncrypted=redbark-api-key`), and only
`kaylee-finance-ibkr.service` gets IBKR's token (`ibkr-flex-token`). All units are hardened: the service user, no
capabilities, a read-only system with only `/var/lib/kaylee-finance` writable, no home folders, private `/tmp` and
devices, a system call filter, no memory that is both writable and executable, and a umask of 0077. The two that sync
may use the network; the backup has none at all, and the read service only loopback (`IPAddressAllow=localhost` after
`IPAddressDeny=any`), for the dashboard. `systemd-analyze security` scores the syncs 1.1, the backup 0.3 and the read
service 1.1; the package's test fails above 2.0. The read service alone keeps the real user ids (`PrivateUsers` is
off), as it must see which user is asking.

### Setting it up

```sh
kaylee setup finance
```

It asks before each step that needs root, shows the command, and runs it with sudo only after a yes:

1. Copies the example settings to `/etc/kaylee/finance.toml`, unless there are some, and checks them.
2. Installs `age` if it is missing, for the backups.
3. Shows how to install the Redbark key. It never reads the key itself:

   ```sh
   systemd-ask-password -n "Redbark key:" | sudo systemd-creds encrypt --name=redbark-api-key - /etc/credstore.encrypted/redbark-api-key
   ```

   `systemd-creds` encrypts it with the host's own key, and the TPM2 if there is one.
4. Checks the key with one request (`kaylee-finance-sync@check.service`).
5. Turns on the four timers.
6. With an [IBKR account](#an-account-at-interactive-brokers) in `finance.toml`: shows how to install its token, turns on
   its timer, and reads the account once. Without one it says nothing of it.
7. Turns on Kaylee's finance tools, once `[serve] owner_uid` in `finance.toml` is your user: starts the read service,
   and asks before adding `KAYLEE_FINANCE_SOCKET` to the MCP server's settings. Then `kaylee restart mcp`. Until
   then it says what is missing, and the tools stay off.

Then it shows how to start the backfill. Run it again at any time: it does what is missing, and asks nothing once all
is done and a regular sync has worked since the host last started, as systemd forgets earlier runs then. Until then it
asks for the key and checks it again. The same goes for the IBKR token and its run.

**A new key**, after rotating it in Redbark: run the command of step 3 again, write the new expiry into
`finance.toml`, and check it with `kaylee finance check`.

### `kaylee finance`

These need root, so each only shows the command to run, with sudo:

```sh
kaylee finance check                one GET /v2/me with the installed key
kaylee finance sync                 a sync now
kaylee finance ibkr                 the report from IBKR now
kaylee finance backfill             older months, once
kaylee finance backup               a backup now
kaylee finance restore FILE         the steps to put a backup back
```

`kaylee status` has a part for Kaylee Finance (`kaylee status finance` shows only that): when the sync, the reread,
the holdings and IBKR runs (once `finance.toml` has such an account) and the backup last ran and whether they worked,
when the key and the token expire, and whether the read service runs, and whether it is still the version
from before [an update](install.md#update-go-back-remove). It is a problem if one of them failed, if no
sync ran for 12 hours or no backup, holdings or IBKR run for 36, if a timer is off, if `finance.toml` needs a fix,
if the key or the token has expired, or if Tailscale Funnel serves port 8790, which would put the dashboard on the
internet. It reads only what systemd and `finance.toml` say, never the database.

## Backups

Every night at 03:30, `kaylee-finance backup` copies the database into memory with SQLite's backup API, and pipes the
copy to `age`, which encrypts it to the public keys in `finance.toml`:

```toml
[backup]
recipients = ["age1pq1..."]
```

Make the key pair with `age-keygen` on another device, and keep the private key (`AGE-SECRET-KEY-PQ-1…`) in your
password manager, never on the host. `age-keygen -pq` makes a post-quantum key (ML-KEM-768 with X25519), since age
1.3, and plain `age-keygen` does too since age 1.4: its public key is `age1pq1…`, 1959 characters long. A classic X25519
key (`age1…`, 62 characters, from an older age or `age-keygen -pq=false`) works too. The list may hold several keys,
but all of one kind: age will not encrypt to both at once, so a mixed list is refused. Plugin keys, such as
`age1yubikey1…`, are refused, as their plugins would have to run in the backup unit. A post-quantum key needs age 1.3
or newer on the host; Arch has it. An older age would take it for a plugin's, and the backup would fail. The plain copy never touches the disk, and nothing on the host can read a backup back.
Without a recipient there is no backup, and the run fails, so `kaylee status` shows it.

The backups are `/var/lib/kaylee-finance/backups/finance-YYYY-MM-DD.db.age`. The newest 14 stay, and the newest of
each of the last 12 months. A second backup on the same day replaces the first. They stay on the host for now: a copy
elsewhere is still to come, and will send only these encrypted files. Until then, a lost disk loses what Redbark cannot
give again; Redbark has about 7 years.

### Restoring

`kaylee finance restore FILE` shows the steps:

1. Stop the timers and the units.
2. Decrypt the backup and pipe it into `kaylee-finance restore`, which runs as `kaylee-finance`. `age` asks for your
   identity through `systemd-ask-password`. The restore writes the copy beside the database, and checks it: a SQLite
   database, `integrity_check` and `foreign_key_check`, and a version this release knows. Only then does it move the
   database in use aside, as `finance.db.before-restore-<time>` with its WAL files, and put the copy in its place. An
   older copy is migrated as usual. Nothing is deleted.
3. Start the timers again, and the read service if it was on.

A test runs the whole round trip through the real `age` in CI, with a key pair it makes and throws away.

## Commands of `kaylee-finance`

The units run these. By hand they would need the key or the token, which only their own units get, so use
`kaylee finance`.

```sh
kaylee-finance run regular|reread|backfill|holdings|check
                                    what kaylee-finance-sync@INSTANCE runs
kaylee-finance run ibkr             what kaylee-finance-ibkr.service runs
kaylee-finance check                one GET /v2/me: the plan, the key's scopes, the time zone, and the expiry warning
kaylee-finance sync                 a regular run
kaylee-finance sync --reread        the last 90 days again
kaylee-finance sync --backfill      older months
kaylee-finance sync --holdings      the brokerage accounts' holdings and trades
kaylee-finance sync --ibkr          the report from IBKR
kaylee-finance sync [...] --dry-run on a copy in memory
kaylee-finance backup               an encrypted backup
kaylee-finance restore              a plain database from stdin, checked, then put in place
kaylee-finance settings             checks finance.toml, and says what it asks for, without names
kaylee-finance settings --facts     the same for the scripts, which never read finance.toml themselves
kaylee-finance serve                the read service, on /run/kaylee-finance/query.sock
kaylee-finance version
```

They read the key from `$CREDENTIALS_DIRECTORY/redbark-api-key`, IBKR's token from `ibkr-flex-token` there, and the
database from `$STATE_DIRECTORY` (`/var/lib/kaylee-finance` without it), and refuse to run as root. Exit codes: 78 for
the settings or the folders, a plan without holdings, or a Flex query that lacks something, 77 when Redbark refuses
the key or IBKR the token, 75 when another sync holds the lock (the unit counts that as done), 1 for the rest.

## Kaylee's finance tools

Once set up, every signed-in caller of the MCP server has eight tools that read the bank data. None can move money or
change anything at a bank, and all are marked read only.

| Tool | Answers |
| - | - |
| `kaylee_finance_accounts` | The included accounts: id, name, kind, currency and newest balance |
| `kaylee_finance_balances` | The balance at the end of each day in a range; days with no sync are left out |
| `kaylee_finance_transactions` | Transactions by date, account, words, amount and direction, newest first, up to 500 a page; pending ones apart |
| `kaylee_finance_summary` | Money in and out per account, spending by category and payee, beside the range before |
| `kaylee_finance_subscriptions` | Payments that recur: cadence, typical amount, cost a year, next date, price changes |
| `kaylee_finance_cards` | Each card's balance and available credit, its next due date, an estimate of the last statement, and the account that pays it |
| `kaylee_finance_holdings` | Each brokerage account's holdings as of its newest daily snapshot, totals per currency, its value each day, and its trades over a range (90 days if none is given). For an IBKR account also its cash, its whole value each day (`account_value`), and its dividends, tax, fees and deposits (`cash_movements`) |
| `kaylee_finance_health` | The last good syncs, recent runs, stale accounts, when the key and IBKR's token expire, and the newest backup |

- **Amounts** are exact decimal strings in their own currency, negative for money out, never converted. IBKR's are
  rounded to whole minor units, but its prices and quantities have every digit. An amount filter is read in each
  transaction's own currency, to its decimals: 500 is 500 yen or 500 dollars.
- **Every answer has `as_of`**, when the newest regular or reread sync that worked ended, and `stale`, true after 12
  hours without one. For holdings both come from the holdings run or the IBKR run instead, the older of the two if there
  are both, stale after 48 hours. Each account's `day` is the day its holdings are of, and `cash_day` the day of its
  cash. An IBKR account that was never read, or whose newest report is more than 6 days old, makes the answer stale too,
  however lately it was fetched.
- **Incomplete totals say so.** A broker can leave out what a holding is worth or has gained, as for one moved in
  without its cost. That amount is null, not zero. Each total has `holdings_without_value` and `holdings_without_pnl`,
  and each day of the history `holdings_without_value`: how many holdings the sum lacks. A sum of none is null.
- **Ranges** are New Zealand days, both ends counted, at most 366 days.
- **Transfers** between included accounts (the same amount out of one and into another, at most 3 days apart) are
  left out of spending and of subscriptions, and counted apart.
- **Estimates say so.** Subscriptions are found from the transactions: payments to the same payee at a steady weekly
  to yearly cadence and a steady amount (four weekly or fortnightly ones, three monthly or quarterly, two yearly).
  Weekly and fortnightly ones must be nearly the same each time, so the weekly shop is not one; a monthly or rarer
  bill may vary, like power, and says `"amount": "varies"`. A card's due date comes from `due_day` in `finance.toml`, moved
  to the next working day past weekends and New Zealand's public holidays (Matariki is known to 2035). Its statement
  balance is estimated from the balance and the transactions since `statement_day`, as Redbark has no statements.
- **Text** from the bank, such as descriptions and merchant names, has control and hidden characters taken out and is
  cut to 200 characters. Claude is told it is data from outsiders.

### The read service

`kaylee-finance serve` (`kaylee-finance-serve.service`) answers on `/run/kaylee-finance/query.sock`:

- **Only the owner.** It asks the kernel which user connected (`SO_PEERCRED`) and hangs up, saying nothing, on anyone
  but `[serve] owner_uid`. Agents run as the owner too, so they could ask it as well; they can already read what the
  MCP server could.
- **Only fixed questions.** One JSON line in, one out: a `query` of `accounts`, `balances`, `transactions`, `summary`,
  `subscriptions`, `cards`, `holdings` or `health`, and its parameters. Each kind refuses a parameter it does not know. Dates,
  ranges, account ids, amounts and page sizes are checked, then bound into SQL that is fixed in the code.
- **Limits.** A question of at most 16 KiB, 5 seconds to send it and 30 to answer, four at a time.
- **Its log** has the kind, whether it was answered, and how long it took. Never a parameter or an answer.
- **It reloads `finance.toml`** for every question, so a change to `owner_uid` holds at once.

The MCP server reads `KAYLEE_FINANCE_SOCKET` from its settings and has the tools only when it is set. It passes the
service's refusals on as they are, and says so when the service is not running or hung up. `kaylee check` asks it
for `health`.

**In Claude Duet**, these tools only read, so they need no "Always ask" to keep anything from changing. Bank data is
private, though: leave them out of scheduled tasks that can also send or publish anything, as with mail
([security](security.md#mail-and-agents-share-one-connector)).

## The dashboard

The read service also draws three pages, for the owner to look at in a browser on their own devices:

- **Overview**: cash less card balances, each card's due date and whether the account that pays it has enough, each
  account's balance with its last 90 days, each brokerage account's worth and gain per currency with its last 90 days,
  its holdings and recent trades, an IBKR account's whole value, cash and dividends, money in and out for 12 months,
  spending by category this month beside the three before, and the subscriptions.
- **Transactions**: a search by dates, account, words, amount and direction, pending ones too, 100 a page.
- **Health**: the same as `kaylee_finance_health`.

It asks the same fixed questions as the tools, in the same process, so it reads what they read and nothing else.
A total that lacks a holding's value or gain says so. Only a missing value touches the chart: a total that lacks one now
has no chart, and the charts leave out days that lacked one. A missing gain leaves the chart as it is.
"Hide amounts" blurs every amount, for showing the screen to someone; the browser remembers it. It blurs the quantity of
a trade too, as that of a currency conversion is money.

**Turn it on** with both settings in `finance.toml`'s `[dashboard]`, then put it on the tailnet:

```sh
sudo tailscale serve --bg --https=8790 http://127.0.0.1:8790
```

It is then at `https://host.tailnet-name.ts.net:8790/`. Never `tailscale funnel` this port: that would put it on the
internet, and `kaylee status` says so. Without both settings it refuses every request. They are read for each
request, so no restart is needed. To turn it off, `sudo tailscale serve --https=8790 off`.

**Who sees it.** It listens on `127.0.0.1:8790` only, and answers a request only when:

- it came through `tailscale serve`, not Funnel (no `Tailscale-Funnel-Request`), from one tailnet address
  (`X-Forwarded-For` in `100.64.0.0/10` or `fd7a:115c:a1e0::/48`, and only one);
- it was sent to `host`, with or without the port;
- Tailscale says it is from `login` (`Tailscale-User-Login`). Tailscale sets this header itself for a person signed in
  on the tailnet, and never for a tagged device, so a shared server cannot open it.

Anyone else gets the same bare 403, which tells them nothing; the log says why it refused. Only GET and HEAD are answered: nothing in it
changes anything, even in the database.

**What it does not stop.** Tailscale sets these headers, but a program on the host, running as any user, could
connect to `127.0.0.1:8790` and send them itself: the host name and login are no secret. For agents and anything else
running as the owner that adds nothing, as they can already ask the read service. A program running as another account
on the host, which the read service would refuse, could read the dashboard this way. So the host is trusted, as for
the rest of Kaylee ([security](security.md)), and so is every account on it.

**The pages** are drawn on the host, with no fonts, images or scripts from anywhere else. One small script of its own
does the tooltips and "Hide amounts"; it fetches nothing. Every answer has a strict Content Security Policy
(`default-src 'none'`, scripts, styles and images from itself only, no frames), `no-store`, `no-referrer`, `nosniff`
and `X-Frame-Options: DENY`. Bank text is escaped wherever it is shown. The log has the path, the status and the time
taken, never a query, which is what was searched.

## Not checked against the real Redbark

Everything here was built and tested against a fake Redbark, shaped by Redbark's documentation of version
`2026-10-01.wattle`. These were not tried with a real key:

- Redbark documents a transaction's `status` as a string without listing its values. The sync takes `pending` and
  `posted`, and fails the run, naming any other value it meets.
- Whether accounts not ticked in Redbark are listed at all, and what a credit card account looks like.
- The format of `Retry-After`. Seconds are followed; a date falls back to the backoff.
- How long Redbark's page links last. One it no longer accepts (`page_invalid`) starts the list again, once.
- Holdings and trades, which need the Professional plan and a brokerage connection. Redbark does not list a trade's
  `type` values (they are kept as written), the format of `trade_date` (a day or an RFC 3339 time is taken, anything
  else fails the run), or the sign of `fees` and `total_amount`. An account's `category` is taken as `brokerage` or
  `banking`, as documented.

Nor was it run on a real host yet. In a container, the package's test checks the user, the folders, that each key goes
to its own unit only, the units' scores, that the read service answers the owner and hangs up on anyone else, and that
the dashboard is shut until it is set up and then answers only the owner's login; and the program's tests passed
inside the same system call filter as its units. A real sync with a real key under systemd, the credential, the timers
and a restore drill are the owner's to try.

## Not checked against the real IBKR

The IBKR part was built against a fake Flex Web Service, shaped by IBKR's public user guides and by open-source clients,
as IBKR's own reference refuses automated reading. It then read a year of one real account in January 2027, with
holdings in another currency than the account's own: share trades, currency conversions, dividends, tax and deposits.
The holdings and the cash came to IBKR's own totals, and the trades, fees and cash movements explained the whole change
in cash, in both currencies. That settled the names of the sections and fields, the signs of `netCash`, `proceeds` and
`ibCommission`, and that IBKR honours `p`, the parameter that sets how many days a report covers.

Learned from it:

- Without Currency Breakout, the Cash Report has one row in the base currency only, and the report is refused.
- IBKR answered a token that it does not know with `ibkr_1020`, which it also gives for other faults in a request. So
  that error can be about the token, though it reads as one about the query.
- A year's report was ready in about 10 seconds. In the morning in New Zealand, the newest day in it was two days back
  by the calendar there.

Not seen yet:

- How a corrected or cancelled trade appears, and rows of interest or of fees that are not a trade's.
- Other kinds of rows, and other levels of detail (`levelOfDetail`). A report with one that this does not know is
  refused.
- Positions in more than one currency, options, bonds and funds.
- What IBKR sends while a report is not ready, or a day's data is not in.
