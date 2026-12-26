//! `holdings`: what each brokerage account holds, as of its newest daily snapshot on or before `to`, the value of
//! the account each day over the range, and the trades in it, newest first. Quantities are text, exactly as they were
//! given. Currencies are never converted here, so every sum is per currency.
//!
//! A broker can leave out what a position is worth or has gained. A sum adds up only the ones it knows, says how many it
//! left out, and is null when it knows none, so that an unknown amount never passes for zero.
//!
//! An account read from IBKR also has its cash, its dividends, fees and deposits, and what the whole account was worth
//! each day in its base currency, which IBKR converted itself. For one read from Redbark these are empty.

use std::collections::BTreeMap;

use jiff::{ToSpan, civil::Date};
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Account, Answer, Ctx, MOST_ROWS, chosen, into_map, range, refuse};
use crate::text::{self, money, price};

/// The range when a question gives none: the last 90 days.
const DEFAULT_DAYS: i32 = 90;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Holdings {
    from: Option<String>,
    to: Option<String>,
    #[serde(default)]
    accounts: Vec<String>,
}

pub fn holdings(ctx: &Ctx, ask: Holdings) -> Answer {
    let (from, to) = match (ask.from.as_deref(), ask.to.as_deref()) {
        (Some(from), Some(to)) => range(from, to)?,
        (None, None) => {
            let to = ctx.today();
            (to.checked_sub((DEFAULT_DAYS - 1).days()).expect("in range"), to)
        }
        _ => return refuse("give both from and to, or neither for the last 90 days"),
    };
    let brokerages: Vec<Account> = if ask.accounts.is_empty() {
        chosen(ctx, &[])?.into_iter().filter(|account| account.role == "brokerage").collect()
    } else {
        let picked = chosen(ctx, &ask.accounts)?;
        if let Some(number) = picked.iter().position(|account| account.role != "brokerage") {
            return refuse(format!("account number {} is not a brokerage account", number + 1));
        }
        picked
    };

    let mut list = Vec::new();
    for account in &brokerages {
        let mut entry = snapshot(ctx, account, to)?;
        entry["history"] = history(ctx, account, from, to)?;
        let (trades, more) = trades(ctx, account, from, to)?;
        entry["trades"] = trades;
        entry["more_trades"] = json!(more);
        (entry["cash_day"], entry["cash"]) = cash(ctx, account, to)?;
        entry["account_value"] = values(ctx, account, from, to)?;
        let (movements, more) = movements(ctx, account, from, to)?;
        entry["cash_movements"] = movements;
        entry["more_cash_movements"] = json!(more);
        list.push(entry);
    }
    Ok(into_map(json!({ "from": from.to_string(), "to": to.to_string(), "accounts": list })))
}

/// A sum of the amounts that are known, and how many are not.
#[derive(Default)]
struct Sum {
    known: Option<i64>,
    unknown: usize,
}

impl Sum {
    fn add(&mut self, amount: Option<i64>) {
        match amount {
            Some(amount) => self.known = Some(self.known.unwrap_or(0).saturating_add(amount)),
            None => self.unknown += 1,
        }
    }
}

/// The newest snapshot of one account on or before `to`, with its totals.
fn snapshot(ctx: &Ctx, account: &Account, to: Date) -> Answer<Value> {
    // The newest read, which may have found nothing: then the account is empty, not as it was before.
    let read: Option<(String, String)> = ctx
        .conn
        .query_row(
            "SELECT day, fetched_at FROM holdings_reads WHERE account_id = ?1 AND day <= ?2 ORDER BY day DESC LIMIT 1",
            params![account.id, to.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let (day, fetched_at) = read.unzip();
    let mut holdings = Vec::new();
    let mut totals: BTreeMap<String, (Sum, Sum)> = BTreeMap::new();
    if let Some(day) = &day {
        let mut query = ctx.conn.prepare(
            "SELECT symbol, name, exchange, currency, quantity, average_price, current_price, market_value,
                    unrealized_pnl, value_currency, average_price_exact, current_price_exact
             FROM holdings_snapshots WHERE account_id = ?1 AND day = ?2
             ORDER BY market_value IS NULL, market_value DESC, symbol",
        )?;
        let rows = query.query_map(params![account.id, day], |row| {
            let value_currency: Option<String> = row.get(9)?;
            let amount = |at: usize| -> rusqlite::Result<Option<String>> {
                let value: Option<i64> = row.get(at)?;
                Ok(value.zip(value_currency.as_deref()).map(|(value, currency)| money(value, currency)))
            };
            // Every digit of a price, where there are more than the currency has.
            let priced = |at: usize, exact: usize| -> rusqlite::Result<Option<String>> {
                let exact: Option<String> = row.get(exact)?;
                match exact.zip(value_currency.as_deref()) {
                    Some((exact, currency)) => Ok(Some(price(&exact, currency))),
                    None => amount(at),
                }
            };
            // One with no amounts at all has no currency for them, only its own.
            let currency: String = row.get(3)?;
            Ok((
                (value_currency.clone().unwrap_or_else(|| currency.clone()), row.get(7)?, row.get(8)?),
                json!({
                    "symbol": text::clean(&row.get::<_, String>(0)?),
                    "name": text::clean_opt(row.get::<_, Option<String>>(1)?.as_deref()),
                    "exchange": text::clean_opt(row.get::<_, Option<String>>(2)?.as_deref()),
                    "currency": currency,
                    "quantity": row.get::<_, String>(4)?,
                    "average_price": priced(5, 10)?,
                    "current_price": priced(6, 11)?,
                    "market_value": amount(7)?,
                    "unrealized_pnl": amount(8)?,
                    "value_currency": value_currency,
                }),
            ))
        })?;
        for row in rows {
            let ((currency, value, pnl), holding) = row?;
            let total = totals.entry(currency).or_default();
            total.0.add(value);
            total.1.add(pnl);
            holdings.push(holding);
        }
    }
    let totals: Vec<Value> = totals
        .iter()
        .map(|(currency, (value, pnl))| {
            json!({
                "currency": currency,
                "market_value": value.known.map(|value| money(value, currency)),
                "holdings_without_value": value.unknown,
                "unrealized_pnl": pnl.known.map(|pnl| money(pnl, currency)),
                "holdings_without_pnl": pnl.unknown,
            })
        })
        .collect();
    Ok(json!({
        "id": account.id,
        "name": account.name,
        "day": day,
        "fetched_at": fetched_at,
        "holdings": holdings,
        "totals": totals,
    }))
}

/// The market value of one account on each day with a snapshot, per currency, and how many holdings had no
/// value that day. Days with no snapshot are left out.
fn history(ctx: &Ctx, account: &Account, from: Date, to: Date) -> Answer<Value> {
    let mut query = ctx.conn.prepare(
        "SELECT day, coalesce(value_currency, currency) AS held_in, sum(market_value), count(*) - count(market_value)
         FROM holdings_snapshots WHERE account_id = ?1 AND day BETWEEN ?2 AND ?3
         GROUP BY day, held_in ORDER BY day, held_in",
    )?;
    let rows = query.query_map(params![account.id, from.to_string(), to.to_string()], |row| {
        let currency: String = row.get(1)?;
        Ok(json!({
            "date": row.get::<_, String>(0)?,
            "currency": currency,
            "market_value": row.get::<_, Option<i64>>(2)?.map(|value| money(value, &currency)),
            "holdings_without_value": row.get::<_, i64>(3)?,
        }))
    })?;
    Ok(Value::Array(rows.collect::<Result<_, _>>()?))
}

/// The trades of one account in the range, newest first, at most `MOST_ROWS`, and whether there were more.
fn trades(ctx: &Ctx, account: &Account, from: Date, to: Date) -> Answer<(Value, bool)> {
    let mut query = ctx.conn.prepare(
        "SELECT trade_date, settlement_date, symbol, name, type, quantity, currency, price, price_currency,
                total_amount, total_currency, fees, fees_currency, description, price_exact
         FROM trades WHERE account_id = ?1 AND trade_date BETWEEN ?2 AND ?3
         ORDER BY trade_date DESC, id DESC LIMIT ?4",
    )?;
    let rows = query.query_map(params![account.id, from.to_string(), to.to_string(), MOST_ROWS as i64 + 1], |row| {
        let amount = |at: usize| -> rusqlite::Result<String> {
            let value: i64 = row.get(at)?;
            Ok(money(value, &row.get::<_, String>(at + 1)?))
        };
        let exact: Option<String> = row.get(14)?;
        Ok(json!({
            "date": row.get::<_, String>(0)?,
            "settlement_date": row.get::<_, Option<String>>(1)?,
            "symbol": text::clean(&row.get::<_, String>(2)?),
            "name": text::clean_opt(row.get::<_, Option<String>>(3)?.as_deref()),
            "type": text::clean(&row.get::<_, String>(4)?),
            "quantity": row.get::<_, String>(5)?,
            "currency": row.get::<_, String>(6)?,
            "price": match exact {
                Some(exact) => price(&exact, &row.get::<_, String>(8)?),
                None => amount(7)?,
            },
            "price_currency": row.get::<_, String>(8)?,
            "total_amount": amount(9)?,
            "total_currency": row.get::<_, String>(10)?,
            "fees": amount(11)?,
            "fees_currency": row.get::<_, String>(12)?,
            "description": text::clean_opt(row.get::<_, Option<String>>(13)?.as_deref()),
        }))
    })?;
    let mut list: Vec<Value> = rows.collect::<Result<_, _>>()?;
    let more = list.len() > MOST_ROWS;
    list.truncate(MOST_ROWS);
    Ok((Value::Array(list), more))
}

/// The cash in each currency at the end of the newest report on or before `to`, and that day. It can be a day after
/// the one of the positions.
fn cash(ctx: &Ctx, account: &Account, to: Date) -> Answer<(Value, Value)> {
    let day: Option<String> = ctx.conn.query_row(
        "SELECT max(day) FROM brokerage_reports WHERE account_id = ?1 AND day <= ?2",
        params![account.id, to.to_string()],
        |row| row.get(0),
    )?;
    let mut query = ctx.conn.prepare(
        "SELECT currency, amount, settled FROM brokerage_cash WHERE account_id = ?1 AND day = ?2 ORDER BY currency",
    )?;
    let rows = query.query_map(params![account.id, day], |row| {
        let currency: String = row.get(0)?;
        Ok(json!({
            "currency": currency,
            "amount": money(row.get(1)?, &currency),
            "settled": row.get::<_, Option<i64>>(2)?.map(|settled| money(settled, &currency)),
        }))
    })?;
    let rows = Value::Array(rows.collect::<Result<_, _>>()?);
    Ok((json!(day), rows))
}

/// What the whole account was worth on each day in the range: positions, cash and what is owed to it.
fn values(ctx: &Ctx, account: &Account, from: Date, to: Date) -> Answer<Value> {
    let mut query = ctx.conn.prepare(
        "SELECT day, value, currency FROM brokerage_values WHERE account_id = ?1 AND day BETWEEN ?2 AND ?3 ORDER BY day",
    )?;
    let rows = query.query_map(params![account.id, from.to_string(), to.to_string()], |row| {
        let currency: String = row.get(2)?;
        Ok(json!({
            "date": row.get::<_, String>(0)?,
            "value": money(row.get(1)?, &currency),
            "currency": currency,
        }))
    })?;
    Ok(Value::Array(rows.collect::<Result<_, _>>()?))
}

/// Dividends, tax, interest, fees, deposits and withdrawals in the range, newest first, at most `MOST_ROWS`, and
/// whether there were more.
fn movements(ctx: &Ctx, account: &Account, from: Date, to: Date) -> Answer<(Value, bool)> {
    let mut query = ctx.conn.prepare(
        "SELECT day, type, symbol, amount, currency, description FROM cash_movements
         WHERE account_id = ?1 AND day BETWEEN ?2 AND ?3 ORDER BY day DESC, id DESC LIMIT ?4",
    )?;
    let rows = query.query_map(params![account.id, from.to_string(), to.to_string(), MOST_ROWS as i64 + 1], |row| {
        let currency: String = row.get(4)?;
        Ok(json!({
            "date": row.get::<_, String>(0)?,
            "type": text::clean(&row.get::<_, String>(1)?),
            "symbol": text::clean_opt(row.get::<_, Option<String>>(2)?.as_deref()),
            "amount": money(row.get(3)?, &currency),
            "currency": currency,
            "description": text::clean_opt(row.get::<_, Option<String>>(5)?.as_deref()),
        }))
    })?;
    let mut list: Vec<Value> = rows.collect::<Result<_, _>>()?;
    let more = list.len() > MOST_ROWS;
    list.truncate(MOST_ROWS);
    Ok((Value::Array(list), more))
}
