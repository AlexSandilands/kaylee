//! `accounts`: the included accounts and their newest balances. `balances`: each day's closing balance over a range,
//! for charts.

use std::collections::BTreeMap;

use jiff::Timestamp;
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Answer, Ctx, Nothing, chosen, included, into_map, range, zone};
use crate::text::money;

pub fn accounts(ctx: &Ctx, _: Nothing) -> Answer {
    let mut list = Vec::new();
    for account in included(ctx.conn)? {
        let balance = ctx
            .conn
            .query_row(
                "SELECT current, available, currency, freshness, observed_at FROM balance_snapshots
                 WHERE account_id = ?1 ORDER BY observed_at DESC LIMIT 1",
                [&account.id],
                |row| {
                    let currency: String = row.get(2)?;
                    let amount = |value: Option<i64>| value.map(|value| money(value, &currency));
                    Ok(json!({
                        "current": amount(row.get(0)?),
                        "available": amount(row.get(1)?),
                        "currency": currency,
                        "freshness": row.get::<_, Option<String>>(3)?,
                        "observed_at": row.get::<_, String>(4)?,
                    }))
                },
            )
            .optional()?;
        list.push(json!({
            "id": account.id,
            "name": account.name,
            "nickname": account.nickname,
            "role": account.role,
            "type": account.kind,
            "currency": account.currency,
            "balance": balance,
        }));
    }
    Ok(into_map(json!({ "accounts": list })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Balances {
    from: String,
    to: String,
    #[serde(default)]
    accounts: Vec<String>,
}

/// The last balance seen on each day, by New Zealand time. Days with no sync are left out, not guessed.
pub fn balances(ctx: &Ctx, ask: Balances) -> Answer {
    let (from, to) = range(&ask.from, &ask.to)?;
    let zone = zone();
    let mut list = Vec::new();
    for account in chosen(ctx.conn, &ask.accounts)? {
        // A day either side, as observed_at is in UTC and the days are New Zealand's.
        let mut query = ctx.conn.prepare(
            "SELECT observed_at, current, available, currency FROM balance_snapshots
             WHERE account_id = ?1 AND substr(observed_at, 1, 10) BETWEEN date(?2, '-1 day') AND date(?3, '+1 day')
             ORDER BY observed_at",
        )?;
        let rows = query.query_map(params![account.id, from.to_string(), to.to_string()], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<i64>>(1)?, row.get::<_, Option<i64>>(2)?, row.get(3)?))
        })?;
        let mut days = BTreeMap::new();
        for row in rows {
            let (observed, current, available, currency): (String, _, _, String) = row?;
            let Ok(at) = observed.parse::<Timestamp>() else { continue };
            let day = at.to_zoned_datetime(zone.clone()).date();
            if day < from || day > to {
                continue;
            }
            // Ordered by time, so the last of each day wins.
            days.insert(day, (current, available, currency));
        }
        let days: Vec<Value> = days
            .into_iter()
            .map(|(day, (current, available, currency))| {
                json!({
                    "date": day.to_string(),
                    "current": current.map(|value| money(value, &currency)),
                    "available": available.map(|value| money(value, &currency)),
                    "currency": currency,
                })
            })
            .collect();
        list.push(json!({ "id": account.id, "name": account.name, "role": account.role, "days": days }));
    }
    Ok(into_map(json!({ "from": from.to_string(), "to": to.to_string(), "accounts": list })))
}
