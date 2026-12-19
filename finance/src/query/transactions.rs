//! `transactions`: the rows themselves, filtered by dates, accounts, words and amounts, newest first, a page at a
//! time. Pending ones come apart, on the first page only, as they have no lasting id. Rows Redbark dropped are left
//! out.

use jiff::civil::Date;
use rusqlite::{Connection, params};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Account, Answer, Ctx, MOST_ROWS, Refused, chosen, ids_json, into_map, range, refuse};
use crate::text::{self, money, parse_amount};

/// A posted transaction, its text already cleaned.
#[derive(Clone, Debug)]
pub struct Row {
    pub id: String,
    pub account: String,
    pub date: Date,
    pub amount: i64,
    pub currency: String,
    pub description: Option<String>,
    pub merchant: Option<String>,
    pub category: String,
}

impl Row {
    /// The name to group by and show: the merchant if the bank gave one, or else the description.
    pub fn payee(&self) -> String {
        self.merchant.clone().or_else(|| self.description.clone()).unwrap_or_else(|| "unnamed".into())
    }

    pub fn json(&self, accounts: &[Account]) -> Value {
        json!({
            "id": self.id,
            "account": self.account,
            "account_name": accounts.iter().find(|account| account.id == self.account).map(|account| &account.name),
            "date": self.date.to_string(),
            "amount": money(self.amount, &self.currency),
            "currency": self.currency,
            "description": self.description,
            "merchant": self.merchant,
            "category": self.category,
        })
    }
}

const COLUMNS: &str = "id, account_id, date, amount, currency, description, merchant, category, provider_category";

fn row(row: &rusqlite::Row) -> rusqlite::Result<Row> {
    let date: String = row.get(2)?;
    Ok(Row {
        id: row.get(0)?,
        account: row.get(1)?,
        date: date
            .parse()
            .map_err(|_| rusqlite::Error::InvalidColumnType(2, "date".into(), rusqlite::types::Type::Text))?,
        amount: row.get(3)?,
        currency: row.get(4)?,
        description: text::clean_opt(row.get::<_, Option<String>>(5)?.as_deref()),
        merchant: text::clean_opt(row.get::<_, Option<String>>(6)?.as_deref()),
        category: text::category(
            row.get::<_, Option<String>>(7)?.as_deref(),
            row.get::<_, Option<String>>(8)?.as_deref(),
        ),
    })
}

/// Every posted row of these accounts from `from` to `to`, oldest first. For the sums, which need them all.
pub fn posted(conn: &Connection, accounts: &[Account], from: Date, to: Date) -> Answer<Vec<Row>> {
    let mut query = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM transactions
         WHERE vanished_at IS NULL AND date BETWEEN ?1 AND ?2 AND account_id IN (SELECT value FROM json_each(?3))
         ORDER BY date, id"
    ))?;
    let rows = query.query_map(params![from.to_string(), to.to_string(), ids_json(accounts)], row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transactions {
    from: String,
    to: String,
    #[serde(default)]
    accounts: Vec<String>,
    /// Words to find in the description or the merchant, any case.
    text: Option<String>,
    /// The size of the amount, either way: "20" or "20.50".
    min_amount: Option<String>,
    max_amount: Option<String>,
    /// "in" or "out".
    direction: Option<String>,
    #[serde(default)]
    include_pending: bool,
    cursor: Option<String>,
    limit: Option<usize>,
}

pub fn transactions(ctx: &Ctx, ask: Transactions) -> Answer {
    let (from, to) = range(&ask.from, &ask.to)?;
    let accounts = chosen(ctx.conn, &ask.accounts)?;
    let limit = ask.limit.unwrap_or(100);
    if !(1..=MOST_ROWS).contains(&limit) {
        return refuse(format!("limit is 1 to {MOST_ROWS}"));
    }
    let words = match ask.text.as_deref().map(str::trim) {
        Some(words) if words.chars().count() > 100 => return refuse("text is at most 100 characters"),
        Some("") | None => None,
        Some(words) => Some(text::clean(words)),
    };
    let amount = |given: &Option<String>, name: &str| match given {
        None => Ok(None),
        Some(text) => parse_amount(text)
            .map(Some)
            .ok_or_else(|| Refused(format!("{name} is an amount like \"20\" or \"20.50\", without a sign"))),
    };
    let (min, max) = (amount(&ask.min_amount, "min_amount")?, amount(&ask.max_amount, "max_amount")?);
    let direction = match ask.direction.as_deref() {
        None => None,
        Some(way @ ("in" | "out")) => Some(way),
        Some(_) => return refuse("direction is \"in\" or \"out\""),
    };
    let after = match &ask.cursor {
        None => None,
        Some(cursor) => Some(read_cursor(cursor).ok_or_else(|| Refused("the cursor is not one this gave".into()))?),
    };

    // The caller's amounts are in thousandths of a unit, so each row's is too, whatever its currency's decimals.
    let size = text::thousandths_sql("abs(amount)");
    let filters = format!(
        "date BETWEEN ?1 AND ?2 AND account_id IN (SELECT value FROM json_each(?3))
        AND (?4 IS NULL OR instr(lower(coalesce(description, '') || ' ' || coalesce(merchant, '')), lower(?4)) > 0)
        AND (?5 IS NULL OR {size} >= ?5) AND (?6 IS NULL OR {size} <= ?6)
        AND (?7 IS NULL OR (?7 = 'in' AND amount > 0) OR (?7 = 'out' AND amount < 0))"
    );
    let (from_text, to_text, ids) = (from.to_string(), to.to_string(), ids_json(&accounts));
    let (cursor_date, cursor_id) = after.clone().unzip();
    let mut query = ctx.conn.prepare(&format!(
        "SELECT {COLUMNS} FROM transactions WHERE vanished_at IS NULL AND {filters}
         AND (?8 IS NULL OR date < ?8 OR (date = ?8 AND id < ?9))
         ORDER BY date DESC, id DESC LIMIT ?10"
    ))?;
    let found = query.query_map(
        params![from_text, to_text, ids, words, min, max, direction, cursor_date, cursor_id, limit as i64 + 1],
        row,
    )?;
    let mut rows: Vec<Row> = found.collect::<Result<_, _>>()?;
    let next = (rows.len() > limit).then(|| {
        rows.truncate(limit);
        rows.last().map(|last| format!("{}~{}", last.date, hex(&last.id)))
    });

    let pending = if ask.include_pending && after.is_none() {
        let mut query = ctx.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM pending_transactions WHERE {filters} ORDER BY date DESC, id DESC LIMIT ?8"
        ))?;
        let found =
            query.query_map(params![from_text, to_text, ids, words, min, max, direction, MOST_ROWS as i64], row)?;
        let rows: Vec<Row> = found.collect::<Result<_, _>>()?;
        Some(rows.iter().map(|row| row.json(&accounts)).collect::<Vec<_>>())
    } else {
        None
    };

    Ok(into_map(json!({
        "from": from.to_string(),
        "to": to.to_string(),
        "transactions": rows.iter().map(|row| row.json(&accounts)).collect::<Vec<_>>(),
        "pending": pending,
        "next_cursor": next.flatten(),
    })))
}

/// `DATE~ID`, as the last page ended, with the id in hex: Redbark's ids may hold any character the sync accepts,
/// and every one must come back. Checked, as it comes back from the caller.
fn read_cursor(cursor: &str) -> Option<(String, String)> {
    let (date, id) = cursor.split_once('~')?;
    // The sync keeps ids of 1 to 200 bytes.
    // Hex digits only: from_str_radix would also take a sign, as in "+a".
    if !(2..=400).contains(&id.len())
        || id.len() % 2 != 0
        || !id.bytes().all(|byte| byte.is_ascii_hexdigit())
        || date.len() != 10
        || date.parse::<Date>().is_err()
    {
        return None;
    }
    let bytes = (0..id.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(id.get(at..at + 2)?, 16).ok())
        .collect::<Option<Vec<u8>>>()?;
    Some((date.to_owned(), String::from_utf8(bytes).ok()?))
}

fn hex(id: &str) -> String {
    id.bytes().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cursor_brings_back_any_id_the_sync_keeps() {
        for id in ["txn_1", "plaid:abc.def=", "ü-ñ", &"x".repeat(200)] {
            let cursor = format!("2026-12-18~{}", hex(id));
            assert_eq!(read_cursor(&cursor), Some(("2026-12-18".into(), id.to_owned())), "{id}");
        }
        for wrong in [
            "2026-12-18~",
            "2026-12-18~abc",
            "2026-12-18~zz",
            "2026-1-18~6162",
            "6162",
            "2026-12-18~ff",
            "2026-12-18~+a",
        ] {
            assert_eq!(read_cursor(wrong), None, "{wrong}");
        }
        assert_eq!(read_cursor(&format!("2026-12-18~{}", "ab".repeat(201))), None);
    }
}
