//! The daily run that reads the Interactive Brokers account from IBKR: a snapshot of the positions and one of the cash,
//! each for its own day, and trades, cash movements and daily values, each saved once. The whole report is read and
//! checked first and then written in one database transaction, so a run saves all of it or nothing.
//!
//! Like the Redbark runs, it is a row in `sync_runs`, and never logs an amount, a symbol or an account.

use jiff::{Timestamp, ToSpan, civil::Date};
use rusqlite::{Connection, OptionalExtension, params};

use super::{
    Movement, Report,
    client::{Client, MOST_DAYS},
};
use crate::{
    error::{Failure, Kind, Result},
    log::Log,
    query,
    settings::Settings,
    sync::{self, Counts, canonical, stamp},
};

/// The kind of these runs in `sync_runs`.
pub const KIND: &str = "ibkr";
/// How far a report reaches back before the newest one saved: IBKR corrects trades and dividends for some days.
const OVERLAP_DAYS: i32 = 10;

pub struct FlexSync<'a> {
    pub conn: &'a Connection,
    pub client: &'a mut Client,
    pub settings: &'a Settings,
    /// When the run started. Tests fix it.
    pub now: Timestamp,
    pub log: Log,
}

impl FlexSync<'_> {
    pub async fn run(&mut self) -> Result<sync::Report> {
        let run = sync::Run::start(self.conn, KIND, self.now, self.settings.ibkr.token_expires_on())?;
        let mut counts = Counts::default();
        let result = self.work(&mut counts).await;
        run.finish(self.conn, &self.log, result, counts, self.client.sent)
    }

    async fn work(&mut self, counts: &mut Counts) -> Result<()> {
        let (Some(name), Some(query)) = (self.settings.ibkr_account(), self.settings.flex_query()) else {
            return Err(Failure::setup("finance.toml has no account with source = \"ibkr\""));
        };
        let today = self.now.to_zoned_datetime(query::zone()).date();
        if let Some(warning) = sync::token_warning(self.settings, today) {
            self.log.line(format!("warning: {warning}"));
        }
        let wanted = |newest: Option<Date>| {
            newest.map_or(MOST_DAYS, |day| ((today - day).get_days() + OVERLAP_DAYS).clamp(OVERLAP_DAYS, MOST_DAYS))
        };
        let days = wanted(newest(self.conn, None)?);
        let mut report = self.fetch(query, days, today).await?;
        // The query may now cover another account: a new one, or one last read some time ago.
        let needed = wanted(newest(self.conn, Some(&report.account))?);
        if needed > days && covered(&report) < needed {
            report = self.fetch(query, needed, today).await?;
        }
        // Saving a report that starts after the last one ended would leave a gap that no later run looks for.
        // Days before the most that IBKR gives are lost either way. Then only a report much too short is refused, as
        // weekends and holidays can take some days off its start for good.
        let earliest = report.to.checked_sub((MOST_DAYS - 1).days()).unwrap_or(report.to);
        let last = newest(self.conn, Some(&report.account))?;
        // An older one would put back what IBKR has corrected since. One with older positions would leave the newer ones
        // in the answers, looking as if they were read again.
        let positions: Option<String> = self.conn.query_row(
            "SELECT max(day) FROM holdings_reads WHERE account_id = ?1",
            [&report.account],
            |row| row.get(0),
        )?;
        let positions = positions.and_then(|day| day.parse::<Date>().ok());
        if last.is_some_and(|last| report.to < last) || positions.is_some_and(|last| report.day < last) {
            return Err(Failure::new(
                Kind::Ibkr,
                "older_report",
                "IBKR gave a report older than the last one saved, or with older positions, so it was not saved. \
                 The next run tries again",
            ));
        }
        let leaves_gap = last.is_some_and(|last| {
            (report.from - last).get_days() > 1 && ((earliest - last).get_days() <= 1 || too_short(&report, needed))
        });
        if leaves_gap {
            return Err(Failure::setup(
                "IBKR's report starts after the last one ended, so it was not saved. Set the Flex query's period to \
                 Last 365 Calendar Days",
            ));
        }
        self.save(name, query, &report, counts)
    }

    async fn fetch(&mut self, query: &str, days: i32, today: Date) -> Result<Report> {
        let key: Vec<u8> = self.conn.query_row("SELECT key FROM account_id_key", [], |row| row.get(0))?;
        let report = Report::read(&self.client.report(query, days).await?, &key)?;
        self.log.line(format!("ibkr: a report from {} to {}, of positions on {}", report.from, report.to, report.day));
        // A day never ends in New York before it has begun in New Zealand, so a later one is wrong.
        if report.to > today {
            return Err(Failure::shape("IBKR's report ends in the future"));
        }
        if too_short(&report, days) {
            self.log.line(format!(
                "warning: asked IBKR for {days} days and got {}. Set the Flex query's period to Last 365 \
                 Calendar Days, unless the account is newer than that",
                covered(&report)
            ));
        }
        Ok(report)
    }

    fn save(&self, name: &str, query: &str, report: &Report, counts: &mut Counts) -> Result<()> {
        let (id, now) = (&report.account, stamp(self.now));
        let (day, to) = (report.day.to_string(), report.to.to_string());
        let tx = self.conn.unchecked_transaction()?;
        // The query now covers another account: the one before keeps its rows, and is no longer included.
        tx.execute("UPDATE accounts SET included = 0 WHERE source = 'ibkr' AND id <> ?1", [id])?;
        tx.execute(
            "INSERT INTO accounts (id, name, currency, included, role, source, flex_query, raw_json, first_seen,
                last_seen)
             VALUES (?1, ?2, ?3, 1, 'brokerage', 'ibkr', ?5, '{}', ?4, ?4)
             ON CONFLICT (id) DO UPDATE SET name = excluded.name, currency = excluded.currency, included = 1,
                flex_query = excluded.flex_query, last_seen = excluded.last_seen",
            params![id, name, report.base_currency, now, query],
        )?;
        tx.execute(
            "INSERT INTO brokerage_reports (account_id, day, fetched_at) VALUES (?1, ?2, ?3)
             ON CONFLICT (account_id, day) DO UPDATE SET fetched_at = excluded.fetched_at",
            params![id, to, now],
        )?;

        tx.execute("DELETE FROM holdings_snapshots WHERE account_id = ?1 AND day = ?2", params![id, day])?;
        for holding in &report.holdings {
            sync::insert_holding(&tx, holding, report.day, self.now)?;
        }
        sync::record_read(&tx, id, report.day, self.now, report.holdings.len())?;
        tx.execute("DELETE FROM brokerage_cash WHERE account_id = ?1 AND day = ?2", params![id, to])?;
        for cash in &report.cash {
            tx.execute(
                "INSERT INTO brokerage_cash (account_id, day, currency, amount, settled, raw_json, fetched_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![id, to, cash.amount.currency, cash.amount.amount, cash.settled, canonical(&cash.raw), now],
            )?;
        }
        for value in &report.values {
            tx.execute(
                "INSERT INTO brokerage_values (account_id, day, value, currency, raw_json, fetched_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (account_id, day) DO UPDATE SET value = excluded.value, currency = excluded.currency,
                    raw_json = excluded.raw_json, fetched_at = excluded.fetched_at",
                params![
                    id,
                    value.day.to_string(),
                    value.value.amount,
                    value.value.currency,
                    canonical(&value.raw),
                    now
                ],
            )?;
        }
        let trades = sync::upsert_trades(&tx, &report.trades, self.now)?;
        let movements = upsert_movements(&tx, id, &report.movements, &now)?;
        tx.commit()?;

        counts.accounts = 1;
        counts.holdings = report.holdings.len() as u32;
        (counts.trades_new, counts.trades_changed) = trades;
        (counts.movements_new, counts.movements_changed) = movements;
        Ok(())
    }
}

/// How many days a report covers.
fn covered(report: &Report) -> i32 {
    (report.to - report.from).get_days() + 1
}

/// Whether a report covers less than was asked for. Weekends and holidays at either end can take off a few days.
fn too_short(report: &Report, days: i32) -> bool {
    covered(report) + 7 < days
}

/// The last day of the newest report saved, of one IBKR account or of the one now included.
fn newest(conn: &Connection, account: Option<&str>) -> Result<Option<Date>> {
    let day: Option<String> = conn.query_row(
        "SELECT max(day) FROM brokerage_reports JOIN accounts ON id = account_id
         WHERE source = 'ibkr' AND CASE WHEN ?1 IS NULL THEN included = 1 ELSE id = ?1 END",
        [account],
        |row| row.get(0),
    )?;
    Ok(day.and_then(|day| day.parse().ok()))
}

/// Inserts or updates cash movements on IBKR's id. Returns how many were new, and how many had changed.
fn upsert_movements(tx: &Connection, account: &str, rows: &[Movement], now: &str) -> Result<(u32, u32)> {
    let (mut new, mut changed) = (0, 0);
    for row in rows {
        let raw = canonical(&row.raw);
        let hash = sync::hash(&raw);
        let had: Option<String> = tx
            .query_row("SELECT content_hash FROM cash_movements WHERE id = ?1", [&row.id], |row| row.get(0))
            .optional()?;
        match had {
            None => new += 1,
            Some(had) if had != hash => changed += 1,
            Some(_) => {}
        }
        tx.execute(
            "INSERT INTO cash_movements (id, account_id, day, type, symbol, amount, currency, description, raw_json,
                content_hash, first_seen, last_seen)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)
             ON CONFLICT (id) DO UPDATE SET account_id = excluded.account_id, day = excluded.day,
                type = excluded.type, symbol = excluded.symbol, amount = excluded.amount,
                currency = excluded.currency, description = excluded.description, raw_json = excluded.raw_json,
                content_hash = excluded.content_hash, last_seen = excluded.last_seen",
            params![
                row.id,
                account,
                row.day.to_string(),
                row.kind,
                row.symbol,
                row.amount.amount,
                row.amount.currency,
                row.description,
                raw,
                hash,
                now,
            ],
        )?;
    }
    Ok((new, changed))
}
