//! `health`: whether the data can be trusted. The last good sync of each kind, the latest runs, accounts whose
//! balance (or, for a brokerage, whose holdings) are old, rows Redbark dropped, when the key and IBKR's token expire,
//! and the newest backup. `problems` lists what needs the
//! owner, in words, so a scheduled task can just pass it on.

use jiff::{Timestamp, civil::Date};
use rusqlite::OptionalExtension;
use serde_json::{Value, json};

use super::{Answer, Ctx, Nothing, STALE_HOURS, included, into_map};
use crate::{backup, sync};

/// A balance older than this is stale.
const BALANCE_HOURS: i64 = 24;
/// Holdings are read once a day, so they may be older.
const HOLDINGS_HOURS: i64 = 48;
/// IBKR's newest report is a day old, and up to 5 days over a long weekend.
const REPORT_DAYS: i32 = 6;
/// The nightly backup may be this late before it is a problem.
const BACKUP_DAYS: i32 = 2;

pub fn health(ctx: &Ctx, _: Nothing) -> Answer {
    let today = ctx.today();
    let hours_since = |at: &str| at.parse::<Timestamp>().ok().map(|at| ctx.now.duration_since(at).as_hours());
    let mut problems: Vec<String> = Vec::new();

    let mut good = serde_json::Map::new();
    for kind in ["regular", "reread", "backfill", "holdings", "ibkr"] {
        let at: Option<String> = ctx.conn.query_row(
            "SELECT max(finished_at) FROM sync_runs WHERE kind = ?1 AND outcome IN ('ok', 'partial')",
            [kind],
            |row| row.get(0),
        )?;
        good.insert(kind.into(), json!(at));
    }
    let last_regular = good["regular"].as_str().and_then(hours_since);
    match last_regular {
        None => problems.push("no sync has worked yet".into()),
        Some(hours) if hours >= STALE_HOURS => problems.push(format!("no sync has worked for {hours} hours")),
        Some(_) => {}
    }

    let mut query = ctx
        .conn
        .prepare("SELECT kind, started_at, finished_at, outcome, error_code FROM sync_runs ORDER BY id DESC LIMIT 5")?;
    let runs: Vec<Value> = query
        .query_map([], |row| {
            Ok(json!({
                "kind": row.get::<_, String>(0)?,
                "started_at": row.get::<_, String>(1)?,
                "finished_at": row.get::<_, Option<String>>(2)?,
                // A run that never finished has no outcome: it died, or it is running now.
                "outcome": row.get::<_, Option<String>>(3)?.unwrap_or_else(|| "unfinished".into()),
                "error_code": row.get::<_, Option<String>>(4)?,
            }))
        })?
        .collect::<Result<_, _>>()?;
    if let Some(code) = runs.first().filter(|run| run["outcome"] == "failed").and_then(|run| run["error_code"].as_str())
    {
        problems.push(format!("the last sync failed ({code})"));
    }

    let included = included(ctx.conn)?;
    if ctx.settings.ibkr_account().is_some() {
        // A bank sync that worked since would hide it above.
        let last: Option<(Option<String>, Option<String>)> = ctx
            .conn
            .query_row(
                "SELECT outcome, error_code FROM sync_runs WHERE kind = 'ibkr' ORDER BY id DESC LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((Some(outcome), Some(code))) = last
            && outcome == "failed"
            && runs.first().is_none_or(|run| run["kind"] != "ibkr")
        {
            problems.push(format!("the last run that read IBKR failed ({code})"));
        }
        if !included.iter().any(|account| account.source == "ibkr") {
            problems.push("the IBKR account has not been read yet".into());
        }
    }

    let mut accounts = Vec::new();
    for account in included {
        if account.role == "brokerage" {
            let fetched: Option<String> = ctx.conn.query_row(
                "SELECT max(fetched_at) FROM holdings_reads WHERE account_id = ?1",
                [&account.id],
                |row| row.get(0),
            )?;
            let stale = fetched.as_deref().and_then(hours_since).is_none_or(|hours| hours >= HOLDINGS_HOURS);
            if stale {
                problems.push(format!("the holdings of {} are more than {HOLDINGS_HOURS} hours old", account.name));
            }
            // IBKR can go on giving an old report, which was fetched just now.
            let day: Option<String> = ctx.conn.query_row(
                "SELECT max(day) FROM holdings_reads WHERE account_id = ?1",
                [&account.id],
                |row| row.get(0),
            )?;
            let old = |day: &str| day.parse::<Date>().is_ok_and(|day| (today - day).get_days() > REPORT_DAYS);
            if let Some(day) = day.as_deref().filter(|day| !stale && old(day)) {
                problems.push(format!("the newest report of {} is from {day}", account.name));
            }
            accounts.push(json!({
                "id": account.id,
                "name": account.name,
                "holdings_day": day,
                "holdings_fetched_at": fetched,
                "stale": stale,
            }));
            continue;
        }
        let newest: Option<(String, Option<String>)> = ctx
            .conn
            .query_row(
                "SELECT observed_at, freshness FROM balance_snapshots WHERE account_id = ?1
                 ORDER BY observed_at DESC LIMIT 1",
                [&account.id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let hours = newest.as_ref().and_then(|(at, _)| hours_since(at));
        let stale = hours.is_none_or(|hours| hours >= BALANCE_HOURS);
        if stale {
            problems.push(format!("the balance of {} is more than {BALANCE_HOURS} hours old", account.name));
        }
        accounts.push(json!({
            "id": account.id,
            "name": account.name,
            "balance_observed_at": newest.as_ref().map(|(at, _)| at),
            "freshness": newest.and_then(|(_, freshness)| freshness),
            "stale": stale,
        }));
    }

    let count = |sql: &str| ctx.conn.query_row(sql, [], |row| row.get::<_, i64>(0));
    let vanished = count("SELECT count(*) FROM transactions WHERE vanished_at IS NOT NULL")?;
    let pending = count("SELECT count(*) FROM pending_transactions")?;

    let expires = ctx.settings.redbark.key_expires_on();
    let key_warning = sync::key_warning(ctx.settings, today);
    if let Some(warning) = &key_warning {
        problems.push(warning.clone());
    }

    let token_expires = ctx.settings.ibkr_account().and_then(|_| ctx.settings.ibkr.token_expires_on());
    if let Some(warning) = sync::token_warning(ctx.settings, today) {
        problems.push(warning);
    }

    let newest_backup = std::fs::read_dir(ctx.backups)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok().and_then(|entry| entry.file_name().to_str().and_then(backup::date_of)))
        .max();
    match newest_backup {
        None => problems.push("there is no backup".into()),
        Some(day) if (today - day).get_days() > BACKUP_DAYS => {
            problems.push(format!("the newest backup is from {day}"))
        }
        Some(_) => {}
    }

    Ok(into_map(json!({
        "ok": problems.is_empty(),
        "problems": problems,
        "last_good_sync": good,
        "recent_runs": runs,
        "accounts": accounts,
        "vanished_transactions": vanished,
        "pending_transactions": pending,
        "key_expires_on": expires.map(|day| day.to_string()),
        "key_days_left": expires.map(|day| (day - today).get_days()),
        "ibkr_token_expires_on": token_expires.map(|day| day.to_string()),
        "ibkr_token_days_left": token_expires.map(|day| (day - today).get_days()),
        "newest_backup": newest_backup.map(|day| day.to_string()),
    })))
}
