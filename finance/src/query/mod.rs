//! The fixed questions the read service answers: for Kaylee's MCP tools over the socket, and for the dashboard.
//!
//! A question is a JSON object naming one `query` kind and its parameters. It never carries SQL: each kind is a
//! function here, and each parameter is checked (dates, ranges, ids from the list of included accounts, page sizes)
//! before it reaches a query, where it is bound and never spliced in. The database is opened read only and with
//! `query_only`, so SQLite itself refuses any write. Every answer says how old its data is.

mod accounts;
mod cards;
mod health;
mod holdings;
pub mod holidays;
mod recurring;
mod summary;
mod transactions;

use std::{path::Path, time::Duration};

use jiff::{Timestamp, civil::Date, tz::TimeZone};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};

use crate::{db, settings::Settings, sync::HOME_ZONE, text};

/// The longest range one question may cover, in days, both ends counted.
pub const MOST_DAYS: i32 = 366;
/// The most transactions in one answer.
pub const MOST_ROWS: usize = 500;
/// The longest question the socket reads.
pub const MAX_QUESTION: usize = 16 * 1024;
/// With no good sync for this long, every answer says its data is stale.
pub const STALE_HOURS: i64 = 12;
/// Holdings are read once a day, so their answer is stale only after two.
pub const HOLDINGS_STALE_HOURS: i64 = 48;

/// IBKR's newest report is a day old, and up to 5 days over a long weekend.
const REPORT_DAYS: i32 = 6;

/// What a question is answered from.
pub struct Ctx<'a> {
    pub conn: &'a Connection,
    pub settings: &'a Settings,
    pub now: Timestamp,
    /// The folder of the encrypted backups, for `health`.
    pub backups: &'a Path,
}

impl Ctx<'_> {
    /// Today in New Zealand.
    pub fn today(&self) -> Date {
        self.now.to_zoned_datetime(zone()).date()
    }
}

pub fn zone() -> TimeZone {
    TimeZone::get(HOME_ZONE).unwrap_or(TimeZone::UTC)
}

/// Why a question got no answer. The words are ours; a database error names tables and columns, never values.
#[derive(Debug, PartialEq)]
pub struct Refused(pub String);

pub type Answer<T = Map<String, Value>> = Result<T, Refused>;

impl From<rusqlite::Error> for Refused {
    fn from(error: rusqlite::Error) -> Refused {
        Refused(format!("the database could not be read: {error}"))
    }
}

pub fn refuse<T>(why: impl Into<String>) -> Answer<T> {
    Err(Refused(why.into()))
}

/// The query kinds there are. The MCP tools and the dashboard ask only these.
pub const KINDS: &[&str] =
    &["accounts", "balances", "cards", "health", "holdings", "subscriptions", "summary", "transactions"];

/// Opens the database read only, with `query_only` too. SQLite still needs to make its shared-memory file beside a
/// database in WAL mode, which is why the folder stays writable for the service.
///
/// All that is read through it is of one moment: a sync that ends halfway through an answer or a page would else mix the
/// holdings from before a sale with the cash from after it. So open one for each, and never keep it.
pub fn open_read_only(path: &Path) -> Answer<Connection> {
    if !path.exists() {
        return refuse("there is no data yet: the first sync has not run");
    }
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    conn.pragma_update(None, "query_only", "ON")?;
    conn.busy_timeout(Duration::from_secs(5))?;
    // Closing the connection ends it.
    conn.execute_batch("BEGIN")?;
    let version: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version != db::latest() {
        return refuse(format!(
            "the database is at version {version} and this release reads version {}: the next sync updates it",
            db::latest()
        ));
    }
    Ok(conn)
}

/// Answers one question, given as JSON.
pub fn answer(ctx: &Ctx, question: &Value) -> Answer {
    let Value::Object(fields) = question else {
        return refuse("a question is a JSON object");
    };
    let mut params = fields.clone();
    let kind = match params.remove("query") {
        Some(Value::String(kind)) if KINDS.contains(&kind.as_str()) => kind,
        _ => return refuse(format!("a question names its query, one of: {}", KINDS.join(", "))),
    };
    let params = Value::Object(params);
    let mut data = match kind.as_str() {
        "accounts" => accounts::accounts(ctx, parse(params)?)?,
        "balances" => accounts::balances(ctx, parse(params)?)?,
        "cards" => cards::cards(ctx, parse(params)?)?,
        "health" => health::health(ctx, parse(params)?)?,
        "holdings" => holdings::holdings(ctx, parse(params)?)?,
        "subscriptions" => recurring::subscriptions(ctx, parse(params)?)?,
        "summary" => summary::summary(ctx, parse(params)?)?,
        _ => transactions::transactions(ctx, parse(params)?)?,
    };
    // Holdings come from their own daily run, and the bank data from the regular and reread runs: neither makes
    // the other look fresh.
    let (as_of, hours) = if kind == "holdings" {
        (last_holdings_sync(ctx)?, HOLDINGS_STALE_HOURS)
    } else {
        (last_good_sync(ctx.conn, &["regular", "reread"])?, STALE_HOURS)
    };
    let mut stale = as_of.is_none_or(|at| ctx.now.duration_since(at).as_hours() >= hours);
    if kind == "holdings" {
        for account in included(ctx)? {
            stale |= old_report(ctx, &account)?.is_some();
        }
    }
    data.insert("as_of".into(), json!(as_of.map(|at| at.to_string())));
    data.insert("stale".into(), json!(stale));
    Ok(data)
}

/// A question with no parameters.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Nothing {}

fn parse<T: DeserializeOwned>(params: Value) -> Answer<T> {
    serde_json::from_value(params).map_err(|why| Refused(format!("the parameters: {why}")))
}

/// When the newest sync of these kinds that worked, at least in part, ended.
pub fn last_good_sync(conn: &Connection, kinds: &[&str]) -> Answer<Option<Timestamp>> {
    let at: Option<String> = conn.query_row(
        "SELECT max(finished_at) FROM sync_runs
         WHERE outcome IN ('ok', 'partial') AND kind IN (SELECT value FROM json_each(?1))",
        [Value::from(kinds.to_vec()).to_string()],
        |row| row.get(0),
    )?;
    Ok(at.and_then(|at| at.parse().ok()))
}

/// The same for brokerage accounts. Redbark's and IBKR's are read by runs of their own, so with both, the older of
/// the two dates the answer.
fn last_holdings_sync(ctx: &Ctx) -> Answer<Option<Timestamp>> {
    let accounts = included(ctx)?;
    let brokerages = accounts.iter().filter(|account| account.role == "brokerage");
    // In the settings, but not read since it was put there, so its holdings are missing. An earlier run may have
    // worked for an account that was taken out again.
    if ibkr_unread(ctx)? {
        return Ok(None);
    }
    let ended = brokerages
        .map(|account| last_good_sync(ctx.conn, &[if account.source == "ibkr" { "ibkr" } else { "holdings" }]));
    // None, for one that has never worked, is the smallest.
    Ok(ended.collect::<Answer<Vec<_>>>()?.into_iter().min().flatten())
}

/// Whether the settings have an IBKR account that has not been read with the query they name.
fn ibkr_unread(ctx: &Ctx) -> Answer<bool> {
    let Some(query) = ctx.settings.flex_query() else { return Ok(false) };
    let read = "SELECT EXISTS (SELECT 1 FROM accounts WHERE source = 'ibkr' AND included = 1 AND flex_query = ?1)";
    Ok(!ctx.conn.query_row(read, [query], |row| row.get::<_, bool>(0))?)
}

/// The last day of an IBKR account's newest report, if that is too long ago. IBKR can go on giving an old report, which
/// was then fetched just now.
fn old_report(ctx: &Ctx, account: &Account) -> Answer<Option<Date>> {
    if account.source != "ibkr" {
        return Ok(None);
    }
    let day: Option<String> =
        ctx.conn.query_row("SELECT max(day) FROM brokerage_reports WHERE account_id = ?1", [&account.id], |row| {
            row.get(0)
        })?;
    let day = day.and_then(|day| day.parse::<Date>().ok());
    Ok(day.filter(|day| (ctx.today() - *day).get_days() > REPORT_DAYS))
}

/// `from` and `to`, both `YYYY-MM-DD` and both counted, at most `MOST_DAYS` apart.
pub fn range(from: &str, to: &str) -> Answer<(Date, Date)> {
    let day = |text: &str, name: &str| match (text.len(), text.parse::<Date>()) {
        (10, Ok(day)) => Ok(day),
        _ => refuse(format!("{name} must be a date like 2026-12-01")),
    };
    let (from, to) = (day(from, "from")?, day(to, "to")?);
    if to < from {
        return refuse("to is before from");
    }
    if (to - from).get_days() + 1 > MOST_DAYS {
        return refuse(format!("a question covers at most {MOST_DAYS} days; ask again for each part"));
    }
    Ok((from, to))
}

/// An account Kaylee syncs, as answers show it.
#[derive(Clone, Debug)]
pub struct Account {
    pub id: String,
    pub name: String,
    pub nickname: Option<String>,
    pub role: String,
    pub kind: Option<String>,
    pub currency: Option<String>,
    /// `redbark` or `ibkr`: where it is read from.
    pub source: String,
}

impl Account {
    pub fn brief(&self) -> Value {
        json!({ "id": self.id, "name": self.name, "role": self.role })
    }
}

/// The included accounts: everyday first, then savings, cards and brokerage. One at IBKR only if it was read with the
/// query that the settings name now, as another one can be of another account. A brokerage at Redbark only while the
/// settings have it: one now read from IBKR would else show twice until the next sync with Redbark works.
pub fn included(ctx: &Ctx) -> Answer<Vec<Account>> {
    let mut query = ctx.conn.prepare(
        "SELECT id, name, nickname, role, type, currency, source FROM accounts
         WHERE included = 1 AND (source <> 'ibkr' OR flex_query IS ?1)
         ORDER BY CASE role WHEN 'everyday' THEN 0 WHEN 'savings' THEN 1 WHEN 'card' THEN 2 ELSE 3 END, name, id",
    )?;
    let rows = query.query_map([ctx.settings.flex_query()], |row| {
        // The settings have the names as Redbark gives them.
        let (name, nickname): (String, Option<String>) = (row.get(1)?, row.get(2)?);
        let account = Account {
            id: row.get(0)?,
            name: text::clean(&name),
            nickname: text::clean_opt(nickname.as_deref()),
            role: row.get(3)?,
            kind: text::clean_opt(row.get::<_, Option<String>>(4)?.as_deref()),
            currency: row.get(5)?,
            source: row.get(6)?,
        };
        let shown = account.role != "brokerage"
            || account.source != "redbark"
            || ctx.settings.has_redbark_brokerage(&account.id, &[Some(&name), nickname.as_deref()]);
        Ok(shown.then_some(account))
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?.into_iter().flatten().collect())
}

/// The accounts a question names, or all included ones if it names none. An id that is not one of them is refused.
pub fn chosen(ctx: &Ctx, ids: &[String]) -> Answer<Vec<Account>> {
    let all = included(ctx)?;
    if ids.is_empty() {
        return Ok(all);
    }
    if ids.len() > 50 {
        return refuse("name at most 50 accounts");
    }
    let mut picked = Vec::new();
    for (number, id) in ids.iter().enumerate() {
        match all.iter().find(|account| account.id == *id) {
            Some(account) if !picked.iter().any(|taken: &Account| taken.id == account.id) => {
                picked.push(account.clone())
            }
            Some(_) => {}
            None => {
                return refuse(format!(
                    "account number {} is not an included account; kaylee_finance_accounts lists their ids",
                    number + 1
                ));
            }
        }
    }
    Ok(picked)
}

/// The ids, as JSON for `json_each`, so a list is bound as one parameter.
pub fn ids_json(accounts: &[Account]) -> String {
    Value::from(accounts.iter().map(|account| account.id.as_str()).collect::<Vec<_>>()).to_string()
}

pub fn into_map(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => unreachable!("answers are built as objects"),
    }
}
