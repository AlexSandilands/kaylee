//! A sync run: reads the chosen accounts, their balances and their transactions from Redbark into the database.
//!
//! - Only accounts named in finance.toml are kept, and only theirs are fetched. Others are never asked about.
//! - Posted transactions are upserted on Redbark's id. A changed one is updated, never added twice.
//! - Pending ones have ids of their own that change when they post, so each run replaces an account's pending rows as a
//!   whole, in the same database transaction as its posted ones.
//! - A regular run reads from 10 days before the newest posted date. The nightly reread reads 90 days, and marks
//!   posted rows that Redbark no longer returns with `vanished_at`. Nothing is ever deleted from `transactions`.
//! - The backfill reads month by month, back to as far as Redbark goes.
//! - Every run is a row in `sync_runs`, written first, so a run that died shows as one that never finished.
//! - Brokerage accounts read from Redbark have no balances or transactions in Redbark. The daily holdings run reads
//!   their holdings, as one snapshot a day, and their trades, upserted on Redbark's id like posted transactions. The
//!   other runs leave them out. An account with `source = "ibkr"` is not Redbark's: `ibkr/sync.rs` reads it, with the
//!   functions here that record a run and save holdings and trades.
//!
//! It never logs an amount, a description or an account name: only counts, codes and durations.

use std::collections::{BTreeMap, HashSet};

use jiff::{
    Timestamp, ToSpan,
    civil::{Date, date},
    tz::TimeZone,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{
    error::{Failure, Kind, Result},
    log::Log,
    redbark::{Account, AccountId, Balance, Client, Connection as Link, Endpoint, Holding, Me, Trade, Transaction},
    settings::{AccountSetting, Role, Settings, Source},
};

/// The time zone when Redbark does not say the owner's.
pub const HOME_ZONE: &str = "Pacific/Auckland";
/// How far a regular run reads before the newest posted transaction: banks post late, and change what they posted.
const OVERLAP_DAYS: i32 = 10;
const REREAD_DAYS: i32 = 90;
/// A new account starts with this much; `sync --backfill` reads the rest.
const FIRST_DAYS: i32 = 90;
/// Redbark keeps about 7 years.
const BACKFILL_MONTHS: i32 = 7 * 12 + 1;
/// A brokerage account's first holdings run reads this much of its trades; later ones go on from the newest.
const FIRST_TRADE_DAYS: i32 = 366;
/// The runs warn this long before the key expires.
pub const KEY_WARNING_DAYS: i32 = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunKind {
    Regular,
    Reread,
    Backfill,
    /// Holdings and trades of the brokerage accounts. Redbark gives them on its Professional plan only.
    Holdings,
}

impl RunKind {
    fn as_str(self) -> &'static str {
        match self {
            RunKind::Regular => "regular",
            RunKind::Reread => "reread",
            RunKind::Backfill => "backfill",
            RunKind::Holdings => "holdings",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub accounts: u32,
    pub skipped: u32,
    pub new: u32,
    pub changed: u32,
    pub pending: u32,
    pub vanished: u32,
    pub balances: u32,
    pub holdings: u32,
    pub trades_new: u32,
    pub trades_changed: u32,
    /// Dividends, fees, deposits and the like, in a brokerage account.
    pub movements_new: u32,
    pub movements_changed: u32,
}

/// What a run did. `skipped` accounts make it `partial`.
#[derive(Debug)]
pub struct Report {
    pub counts: Counts,
    pub outcome: &'static str,
}

/// A row in `sync_runs`, written when a run starts and completed when it ends.
pub struct Run {
    id: i64,
    kind: &'static str,
    now: Timestamp,
    started: std::time::Instant,
}

impl Run {
    pub fn start(conn: &Connection, kind: &'static str, now: Timestamp, expires: Option<Date>) -> Result<Run> {
        conn.execute(
            "INSERT INTO sync_runs (kind, started_at, key_expires_on) VALUES (?1, ?2, ?3)",
            params![kind, stamp(now), expires.map(|day| day.to_string())],
        )?;
        Ok(Run { id: conn.last_insert_rowid(), kind, now, started: std::time::Instant::now() })
    }

    pub fn finish(
        self,
        conn: &Connection,
        log: &Log,
        result: Result<()>,
        counts: Counts,
        requests: u32,
    ) -> Result<Report> {
        let outcome = match &result {
            Ok(()) if counts.skipped > 0 => "partial",
            Ok(()) => "ok",
            Err(_) => "failed",
        };
        let failure = result.as_ref().err();
        conn.execute(
            "UPDATE sync_runs SET finished_at = ?2, outcome = ?3, error_code = ?4, request_id = ?5, requests = ?6,
                accounts = ?7, accounts_skipped = ?8, transactions_new = ?9, transactions_changed = ?10,
                pending = ?11, vanished = ?12, holdings = ?13, trades_new = ?14, trades_changed = ?15,
                movements_new = ?16, movements_changed = ?17
             WHERE id = ?1",
            params![
                self.id,
                // The run's start and how long it took: the real time, and the fake one in tests.
                stamp(
                    jiff::SignedDuration::try_from(self.started.elapsed())
                        .ok()
                        .and_then(|took| self.now.checked_add(took).ok())
                        .unwrap_or(self.now),
                ),
                outcome,
                failure.map(|failure| failure.code.clone()),
                failure.and_then(|failure| failure.request_id.clone()),
                requests,
                counts.accounts,
                counts.skipped,
                counts.new,
                counts.changed,
                counts.pending,
                counts.vanished,
                counts.holdings,
                counts.trades_new,
                counts.trades_changed,
                counts.movements_new,
                counts.movements_changed,
            ],
        )?;
        log.line(format!(
            "sync {}: {outcome}; {} accounts, {} skipped; {} new, {} changed, {} pending, {} vanished; {} balances; \
             {} holdings, {} new trades, {} changed; {} new cash movements, {} changed; {requests} requests in {:.1} s",
            self.kind,
            counts.accounts,
            counts.skipped,
            counts.new,
            counts.changed,
            counts.pending,
            counts.vanished,
            counts.balances,
            counts.holdings,
            counts.trades_new,
            counts.trades_changed,
            counts.movements_new,
            counts.movements_changed,
            self.started.elapsed().as_secs_f64()
        ));
        result.map(|()| Report { counts, outcome })
    }
}

pub struct Sync<'a> {
    pub conn: &'a Connection,
    pub client: &'a mut Client,
    pub settings: &'a Settings,
    /// When the run started. Tests fix it.
    pub now: Timestamp,
    pub log: Log,
}

impl Sync<'_> {
    /// One run of `kind`, recorded in `sync_runs` whatever happens.
    pub async fn run(&mut self, kind: RunKind) -> Result<Report> {
        let run = Run::start(self.conn, kind.as_str(), self.now, self.settings.redbark.key_expires_on())?;
        let mut counts = Counts::default();
        let result = self.work(kind, &mut counts).await;
        run.finish(self.conn, &self.log, result, counts, self.client.sent)
    }

    async fn work(&mut self, kind: RunKind, counts: &mut Counts) -> Result<()> {
        let me = Me::read(&self.client.get(Endpoint::Me).await?)?;
        me.check_scopes()?;
        if let Some(warning) = key_warning(self.settings, self.today(HOME_ZONE)) {
            self.log.line(format!("warning: {warning}"));
        }
        let zone = me.timezone.as_deref().unwrap_or(HOME_ZONE);
        let today = self.today(zone);

        let links = self.client.list(Endpoint::Connections).await?;
        let links = links.into_iter().map(Link::read).collect::<Result<Vec<_>>>()?;

        let found = self.client.list(Endpoint::Accounts).await?;
        let found = found.into_iter().map(Account::read).collect::<Result<Vec<_>>>()?;
        let chosen = choose(&self.settings.accounts, &found)?;
        // Only the connections of the chosen accounts: nothing about one left out is stored, its bank included.
        let ours: Vec<&Link> = links
            .iter()
            .filter(|link| chosen.iter().any(|(account, _)| account.connection.as_deref() == Some(link.id.as_str())))
            .collect();
        self.save_connections(&ours)?;
        self.save_accounts(&chosen)?;
        self.log.line(format!("accounts: {} chosen, {} left out", chosen.len(), found.len() - chosen.len()));
        // Bank runs read the bank accounts, and the holdings run the brokerage ones: Redbark refuses the other way.
        let brokerage = kind == RunKind::Holdings;
        let chosen: Vec<_> =
            chosen.into_iter().filter(|(_, setting)| (setting.role == Role::Brokerage) == brokerage).collect();
        counts.accounts = chosen.len() as u32;
        if brokerage {
            return self.holdings(&chosen, today, counts).await;
        }

        let ids: Vec<AccountId> = chosen.iter().map(|(account, _)| account.id.clone()).collect();
        if !ids.is_empty() {
            let balances = self.client.list(Endpoint::Balances(&ids)).await?;
            let balances = balances.into_iter().map(Balance::read).collect::<Result<Vec<_>>>()?;
            counts.balances = self.save_balances(&ids, &balances)?;
        }

        for (account, _) in &chosen {
            if account.status.as_deref() == Some("unavailable") {
                counts.skipped += 1;
                continue;
            }
            let done = match kind {
                RunKind::Backfill => self.backfill(&account.id, today, counts).await,
                _ => self.recent(&account.id, kind, today, counts).await,
            };
            match done {
                Err(failure) if failure.code == "account_unavailable" => counts.skipped += 1,
                other => other?,
            }
        }
        Ok(())
    }

    /// Each brokerage account's holdings, as today's snapshot, and its trades since a little before the newest.
    async fn holdings(
        &mut self,
        chosen: &[(&Account, &AccountSetting)],
        today: Date,
        counts: &mut Counts,
    ) -> Result<()> {
        for (account, _) in chosen {
            if account.status.as_deref() == Some("unavailable") {
                counts.skipped += 1;
                continue;
            }
            let id = &account.id;
            let holdings = match self.client.list(Endpoint::Holdings(id)).await {
                Err(failure) if failure.code == "account_unavailable" => {
                    counts.skipped += 1;
                    continue;
                }
                other => other?,
            };
            let holdings = holdings.into_iter().map(Holding::read).collect::<Result<Vec<_>>>()?;
            if holdings.iter().any(|holding| holding.account != id.as_str()) {
                return Err(Failure::shape("Redbark returned a holding of another account"));
            }
            let from = match newest_trade(self.conn, id)? {
                Some(newest) => (newest - OVERLAP_DAYS.days()).min(today),
                None => today - FIRST_TRADE_DAYS.days(),
            };
            // An account that stops answering halfway is skipped as a whole, as for its holdings.
            let trades = match self.client.list(Endpoint::Trades { account: id, from, to: today }).await {
                Err(failure) if failure.code == "account_unavailable" => {
                    counts.skipped += 1;
                    continue;
                }
                other => other?,
            };
            let trades = trades.into_iter().map(Trade::read).collect::<Result<Vec<_>>>()?;
            if trades.iter().any(|trade| trade.account != id.as_str()) {
                return Err(Failure::shape("Redbark returned a trade of another account"));
            }

            let tx = self.conn.unchecked_transaction()?;
            tx.execute(
                "DELETE FROM holdings_snapshots WHERE account_id = ?1 AND day = ?2",
                params![id.as_str(), today.to_string()],
            )?;
            for holding in &holdings {
                insert_holding(&tx, holding, today, self.now)?;
            }
            record_read(&tx, id.as_str(), today, self.now, holdings.len())?;
            let (new, changed) = upsert_trades(&tx, &trades, self.now)?;
            tx.commit()?;
            counts.holdings += holdings.len() as u32;
            counts.trades_new += new;
            counts.trades_changed += changed;
        }
        Ok(())
    }

    fn today(&self, zone: &str) -> Date {
        let zone = TimeZone::get(zone).or_else(|_| TimeZone::get(HOME_ZONE)).unwrap_or(TimeZone::UTC);
        self.now.to_zoned_datetime(zone).date()
    }

    /// The recent window of one account, written in one database transaction with its pending rows.
    async fn recent(&mut self, account: &AccountId, kind: RunKind, today: Date, counts: &mut Counts) -> Result<()> {
        let from = match kind {
            RunKind::Reread => today - REREAD_DAYS.days(),
            _ => match newest_posted(self.conn, account)? {
                Some(newest) => (newest - OVERLAP_DAYS.days()).min(today),
                None => today - FIRST_DAYS.days(),
            },
        };
        let items = self.client.list(Endpoint::Transactions { account, from, to: today, pending: true }).await?;
        let (posted, pending) = split(account, items)?;

        let tx = self.conn.unchecked_transaction()?;
        let (new, changed) = upsert_posted(&tx, &posted, self.now)?;
        tx.execute("DELETE FROM pending_transactions WHERE account_id = ?1", [account.as_str()])?;
        for row in &pending {
            insert_pending(&tx, row, self.now)?;
        }
        if kind == RunKind::Reread {
            counts.vanished += mark_vanished(&tx, account, from, today, &posted, self.now)?;
        }
        tx.commit()?;
        counts.new += new;
        counts.changed += changed;
        counts.pending += pending.len() as u32;
        Ok(())
    }

    /// Month by month, from the oldest month read so far back to Redbark's limit. Each month is its own database
    /// transaction, so a backfill that stops can go on from there.
    async fn backfill(&mut self, account: &AccountId, today: Date, counts: &mut Counts) -> Result<()> {
        let (from, done): (Option<String>, bool) = self.conn.query_row(
            "SELECT backfilled_from, backfill_done FROM accounts WHERE id = ?1",
            [account.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if done {
            return Ok(());
        }
        let this_month = date(today.year(), today.month(), 1);
        let mut month = match from.and_then(|from| from.parse::<Date>().ok()) {
            Some(oldest) => oldest - 1.month(),
            None => this_month,
        };
        loop {
            if month < this_month - BACKFILL_MONTHS.months() {
                self.conn.execute("UPDATE accounts SET backfill_done = 1 WHERE id = ?1", [account.as_str()])?;
                return Ok(());
            }
            let to = (month + 1.month() - 1.day()).min(today);
            let items =
                match self.client.list(Endpoint::Transactions { account, from: month, to, pending: false }).await {
                    Err(failure) if failure.kind == Kind::Redbark && failure.code == "from_too_old" => {
                        self.conn.execute("UPDATE accounts SET backfill_done = 1 WHERE id = ?1", [account.as_str()])?;
                        return Ok(());
                    }
                    other => other?,
                };
            let (posted, _) = split(account, items)?;
            let tx = self.conn.unchecked_transaction()?;
            let (new, changed) = upsert_posted(&tx, &posted, self.now)?;
            tx.execute(
                "UPDATE accounts SET backfilled_from = ?2 WHERE id = ?1",
                params![account.as_str(), month.to_string()],
            )?;
            tx.commit()?;
            counts.new += new;
            counts.changed += changed;
            month -= 1.month();
        }
    }

    fn save_connections(&self, links: &[&Link]) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        for link in links {
            tx.execute(
                "INSERT INTO connections (id, provider, institution, status, raw_json, first_seen, last_seen)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)
                 ON CONFLICT (id) DO UPDATE SET provider = excluded.provider, institution = excluded.institution,
                    status = excluded.status, raw_json = excluded.raw_json, last_seen = excluded.last_seen",
                params![link.id, link.provider, link.institution, link.status, canonical(&link.raw), stamp(self.now)],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The chosen accounts, included; any other account the database has is no longer included, and keeps its rows.
    fn save_accounts(&self, chosen: &[(&Account, &AccountSetting)]) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        // An IBKR account is its own run's to include. It is left out here once the settings have none, or another query.
        tx.execute(
            "UPDATE accounts SET included = 0 WHERE source = 'redbark' OR flex_query IS NOT ?1",
            [self.settings.flex_query()],
        )?;
        for (account, setting) in chosen {
            tx.execute(
                "INSERT INTO accounts (id, connection_id, name, nickname, type, currency, status, included, role,
                    raw_json, first_seen, last_seen)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 1, ?8, ?9, ?10, ?10)
                 ON CONFLICT (id) DO UPDATE SET connection_id = excluded.connection_id, name = excluded.name,
                    nickname = excluded.nickname, type = excluded.type, currency = excluded.currency,
                    status = excluded.status, included = 1, role = excluded.role, raw_json = excluded.raw_json,
                    last_seen = excluded.last_seen",
                params![
                    account.id.as_str(),
                    account.connection,
                    account.name,
                    account.nickname,
                    account.kind,
                    account.currency,
                    account.status,
                    setting.role.as_str(),
                    canonical(&account.raw),
                    stamp(self.now)
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Balances of the chosen accounts only. A balance Redbark could not read is not stored.
    fn save_balances(&self, ids: &[AccountId], balances: &[Balance]) -> Result<u32> {
        let tx = self.conn.unchecked_transaction()?;
        let mut saved = 0;
        for balance in balances {
            let ours = ids.iter().any(|id| id.as_str() == balance.account);
            let currency = balance.currency.clone().or_else(|| {
                balance.current.as_ref().or(balance.available.as_ref()).map(|money| money.currency.clone())
            });
            let (Some(currency), true) = (currency, ours) else { continue };
            if balance.current.is_none() && balance.available.is_none() {
                continue;
            }
            let observed = stamp(balance.observed_at.unwrap_or(self.now));
            saved += tx.execute(
                "INSERT INTO balance_snapshots (account_id, observed_at, fetched_at, current, available, currency,
                    freshness, raw_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT (account_id, observed_at) DO NOTHING",
                params![
                    balance.account,
                    observed,
                    stamp(self.now),
                    balance.current.as_ref().map(|money| money.amount),
                    balance.available.as_ref().map(|money| money.amount),
                    currency,
                    balance.freshness,
                    canonical(&balance.raw),
                ],
            )? as u32;
        }
        tx.commit()?;
        Ok(saved)
    }
}

/// The accounts to read from Redbark that the settings name, each matched to exactly one account in Redbark. Refusals
/// name the entry's number in finance.toml, not the account, so that names stay out of the journal.
pub fn choose<'a, 's>(
    settings: &'s [AccountSetting],
    found: &'a [Account],
) -> Result<Vec<(&'a Account, &'s AccountSetting)>> {
    let mut chosen: Vec<(&Account, &AccountSetting)> = Vec::new();
    for (number, setting) in settings.iter().enumerate() {
        if setting.source != Source::Redbark {
            continue;
        }
        let number = number + 1;
        let matches: Vec<&Account> = found
            .iter()
            .filter(|account| match &setting.id {
                Some(id) => account.id.as_str() == id,
                None => account.is_called(&setting.name),
            })
            .collect();
        let account = match matches[..] {
            [account] if setting.id.is_none() || account.is_called(&setting.name) => account,
            [_] => {
                return Err(Failure::setup(format!(
                    "[[account]] number {number} in finance.toml has an id whose account has another name"
                )));
            }
            [] => {
                return Err(Failure::setup(format!(
                    "[[account]] number {number} in finance.toml matches no account in Redbark. Is it ticked in Redbark?"
                )));
            }
            _ => {
                return Err(Failure::setup(format!(
                    "[[account]] number {number} in finance.toml matches {} accounts in Redbark. Add its id",
                    matches.len()
                )));
            }
        };
        // Redbark says which accounts are brokerages, and they need the other runs: the settings must agree.
        let is_brokerage = account.category.as_deref().map(|category| category == "brokerage");
        match (is_brokerage, setting.role == Role::Brokerage) {
            (Some(true), false) => {
                return Err(Failure::setup(format!(
                    "[[account]] number {number} in finance.toml is a brokerage account in Redbark. Give it role = \"brokerage\""
                )));
            }
            (Some(false), true) => {
                return Err(Failure::setup(format!(
                    "[[account]] number {number} in finance.toml has role = \"brokerage\", but Redbark says it is a bank account"
                )));
            }
            _ => {}
        }
        if chosen.iter().any(|(taken, _)| taken.id == account.id) {
            return Err(Failure::setup(format!("[[account]] number {number} in finance.toml names an account twice")));
        }
        chosen.push((account, setting));
    }
    Ok(chosen)
}

/// The settings' warning about the Redbark key's expiry, if there is one to give.
pub fn key_warning(settings: &Settings, today: Date) -> Option<String> {
    expiry_warning("Redbark key", "key_expires_on", settings.redbark.key_expires_on(), today)
}

/// The same for IBKR's token, if an account is read with it.
pub fn token_warning(settings: &Settings, today: Date) -> Option<String> {
    settings.ibkr_account()?;
    expiry_warning("IBKR token", "token_expires_on", settings.ibkr.token_expires_on(), today)
}

fn expiry_warning(what: &str, setting: &str, expires: Option<Date>, today: Date) -> Option<String> {
    let Some(expires) = expires else {
        return Some(format!("finance.toml does not say when the {what} expires ({setting})"));
    };
    let left = (expires - today).get_days();
    match left {
        ..0 => Some(format!("the {what} expired on {expires}. Make a new one and install it")),
        0..=KEY_WARNING_DAYS => Some(format!("the {what} expires on {expires}, in {left} days. Rotate it")),
        _ => None,
    }
}

fn newest_posted(conn: &Connection, account: &AccountId) -> Result<Option<Date>> {
    let newest: Option<String> = conn
        .query_row(
            "SELECT max(date) FROM transactions WHERE account_id = ?1 AND vanished_at IS NULL",
            [account.as_str()],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    Ok(newest.and_then(|newest| newest.parse().ok()))
}

fn newest_trade(conn: &Connection, account: &AccountId) -> Result<Option<Date>> {
    let newest: Option<String> = conn
        .query_row("SELECT max(trade_date) FROM trades WHERE account_id = ?1", [account.as_str()], |row| row.get(0))
        .optional()?
        .flatten();
    Ok(newest.and_then(|newest| newest.parse().ok()))
}

/// A time as it is stored: RFC 3339 in UTC, to the whole second. One fixed form, so that text order is time order;
/// `to_string` adds a fraction only when there is one, and "…45Z" sorts after "…45.5Z".
pub fn stamp(at: Timestamp) -> String {
    at.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}

pub fn insert_holding(tx: &Connection, row: &Holding, day: Date, now: Timestamp) -> Result<()> {
    // The same holding twice in one answer is kept once.
    tx.execute(
        "INSERT INTO holdings_snapshots (account_id, day, holding_id, symbol, name, exchange, currency, quantity,
            average_price, current_price, market_value, unrealized_pnl, value_currency, raw_json, fetched_at,
            average_price_exact, current_price_exact)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
         ON CONFLICT (account_id, day, holding_id) DO NOTHING",
        params![
            row.account,
            day.to_string(),
            row.id,
            row.symbol,
            row.name,
            row.exchange,
            row.currency,
            row.quantity,
            row.average_price,
            row.current_price,
            row.market_value,
            row.unrealized_pnl,
            row.value_currency,
            canonical(&row.raw),
            stamp(now),
            row.average_price_exact,
            row.current_price_exact,
        ],
    )?;
    Ok(())
}

/// Marks a day of a brokerage account as read, even one with no holdings.
pub fn record_read(tx: &Connection, account: &str, day: Date, now: Timestamp, holdings: usize) -> Result<()> {
    tx.execute(
        "INSERT INTO holdings_reads (account_id, day, fetched_at, holdings) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (account_id, day) DO UPDATE SET fetched_at = excluded.fetched_at, holdings = excluded.holdings",
        params![account, day.to_string(), stamp(now), holdings as i64],
    )?;
    Ok(())
}

/// Inserts or updates trades on their id. Returns how many were new, and how many had changed.
pub fn upsert_trades(tx: &Connection, rows: &[Trade], now: Timestamp) -> Result<(u32, u32)> {
    let (mut new, mut changed) = (0, 0);
    let now = stamp(now);
    for row in rows {
        let raw = canonical(&row.raw);
        let hash = hash(&raw);
        let had: Option<String> =
            tx.query_row("SELECT content_hash FROM trades WHERE id = ?1", [&row.id], |row| row.get(0)).optional()?;
        match had {
            None => new += 1,
            Some(had) if had != hash => changed += 1,
            Some(_) => {}
        }
        tx.execute(
            "INSERT INTO trades (id, account_id, trade_date, settlement_date, symbol, name, type, quantity, currency,
                price, price_currency, total_amount, total_currency, fees, fees_currency, description, raw_json,
                content_hash, first_seen, last_seen, price_exact)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?19, ?20)
             ON CONFLICT (id) DO UPDATE SET account_id = excluded.account_id, trade_date = excluded.trade_date,
                settlement_date = excluded.settlement_date, symbol = excluded.symbol, name = excluded.name,
                type = excluded.type, quantity = excluded.quantity, currency = excluded.currency,
                price = excluded.price, price_exact = excluded.price_exact, price_currency = excluded.price_currency,
                total_amount = excluded.total_amount, total_currency = excluded.total_currency, fees = excluded.fees,
                fees_currency = excluded.fees_currency, description = excluded.description,
                raw_json = excluded.raw_json, content_hash = excluded.content_hash, last_seen = excluded.last_seen",
            params![
                row.id,
                row.account,
                row.trade_date.to_string(),
                row.settlement_date.map(|day| day.to_string()),
                row.symbol,
                row.name,
                row.kind,
                row.quantity,
                row.currency,
                row.price.amount,
                row.price.currency,
                row.total_amount.amount,
                row.total_amount.currency,
                row.fees.amount,
                row.fees.currency,
                row.description,
                raw,
                hash,
                now,
                row.price_exact,
            ],
        )?;
    }
    Ok((new, changed))
}

/// Posted and pending, each checked to be of the account that was asked for.
fn split(account: &AccountId, items: Vec<Value>) -> Result<(Vec<Transaction>, Vec<Transaction>)> {
    let mut posted = Vec::new();
    let mut pending = Vec::new();
    for item in items {
        let transaction = Transaction::read(item)?;
        if transaction.account != account.as_str() {
            return Err(Failure::shape("Redbark returned a transaction of another account"));
        }
        if transaction.pending { pending.push(transaction) } else { posted.push(transaction) }
    }
    Ok((posted, pending))
}

/// Inserts or updates posted rows. Returns how many were new, and how many had changed.
fn upsert_posted(tx: &Connection, rows: &[Transaction], now: Timestamp) -> Result<(u32, u32)> {
    let (mut new, mut changed) = (0, 0);
    let now = stamp(now);
    for row in rows {
        let raw = canonical(&row.raw);
        let hash = hash(&raw);
        let had: Option<String> = tx
            .query_row("SELECT content_hash FROM transactions WHERE id = ?1", [&row.id], |row| row.get(0))
            .optional()?;
        match had {
            None => new += 1,
            Some(had) if had != hash => changed += 1,
            Some(_) => {}
        }
        tx.execute(
            "INSERT INTO transactions (id, account_id, date, post_date, amount, currency, description, merchant,
                category, provider_category, direction, raw_json, content_hash, first_seen, last_seen)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?14)
             ON CONFLICT (id) DO UPDATE SET account_id = excluded.account_id, date = excluded.date,
                post_date = excluded.post_date, amount = excluded.amount, currency = excluded.currency,
                description = excluded.description, merchant = excluded.merchant, category = excluded.category,
                provider_category = excluded.provider_category, direction = excluded.direction,
                raw_json = excluded.raw_json, content_hash = excluded.content_hash, last_seen = excluded.last_seen,
                vanished_at = NULL",
            params![
                row.id,
                row.account,
                row.date.to_string(),
                row.post_date.map(|day| day.to_string()),
                row.amount.amount,
                row.amount.currency,
                row.description,
                row.merchant,
                row.category,
                row.provider_category,
                row.direction,
                raw,
                hash,
                now,
            ],
        )?;
    }
    Ok((new, changed))
}

fn insert_pending(tx: &Connection, row: &Transaction, now: Timestamp) -> Result<()> {
    // The same pending id twice in one answer is kept once.
    tx.execute(
        "INSERT INTO pending_transactions (account_id, id, date, amount, currency, description, merchant, category,
            provider_category, direction, raw_json, seen_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
         ON CONFLICT (account_id, id) DO NOTHING",
        params![
            row.account,
            row.id,
            row.date.to_string(),
            row.amount.amount,
            row.amount.currency,
            row.description,
            row.merchant,
            row.category,
            row.provider_category,
            row.direction,
            canonical(&row.raw),
            stamp(now),
        ],
    )?;
    Ok(())
}

/// Posted rows of the account in [from, to] that Redbark did not return this time. They keep everything, and get
/// `vanished_at`. Returns how many were newly marked.
fn mark_vanished(
    tx: &Connection,
    account: &AccountId,
    from: Date,
    to: Date,
    returned: &[Transaction],
    now: Timestamp,
) -> Result<u32> {
    let returned: HashSet<&str> = returned.iter().map(|row| row.id.as_str()).collect();
    let mut query = tx.prepare(
        "SELECT id FROM transactions WHERE account_id = ?1 AND date >= ?2 AND date <= ?3 AND vanished_at IS NULL",
    )?;
    let ids = query
        .query_map(params![account.as_str(), from.to_string(), to.to_string()], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut marked = 0;
    for id in ids.iter().filter(|id| !returned.contains(id.as_str())) {
        marked += tx.execute("UPDATE transactions SET vanished_at = ?2 WHERE id = ?1", params![id, stamp(now)])?;
    }
    Ok(marked as u32)
}

/// JSON with its keys sorted, so that the same content always has the same text and hash.
pub fn canonical(value: &Value) -> String {
    fn sorted(value: &Value) -> Value {
        match value {
            Value::Object(map) => {
                let map: BTreeMap<_, _> = map.iter().map(|(key, value)| (key.clone(), sorted(value))).collect();
                Value::Object(map.into_iter().collect())
            }
            Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
            other => other.clone(),
        }
    }
    sorted(value).to_string()
}

pub fn hash(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_times_sort_as_text_in_time_order() {
        let whole: Timestamp = "2026-12-19T03:00:45Z".parse().unwrap();
        let half: Timestamp = "2026-12-19T03:00:45.5Z".parse().unwrap();
        assert_eq!(stamp(whole), "2026-12-19T03:00:45Z");
        assert_eq!(stamp(half), stamp(whole));
        let next: Timestamp = "2026-12-19T03:00:46.25Z".parse().unwrap();
        assert!(stamp(next) > stamp(half));
    }
}
