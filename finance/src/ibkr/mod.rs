//! Interactive Brokers, straight from IBKR: the owner's own Flex query, fetched once a day. `client.rs` fetches it,
//! this file reads it, and `sync.rs` saves it.
//!
//! A Flex query is put together by hand in IBKR's portal, so a report can lack a section or a field, or count things
//! twice. Whatever would make the numbers wrong is refused, in words that say what to change in the query. A refusal
//! never quotes a value from the report.

pub mod client;
pub mod sync;

use std::collections::{BTreeMap, HashSet};

use jiff::civil::Date;
use roxmltree::Node;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{
    error::{Failure, Result},
    redbark::{Holding, Money, Trade},
    text,
};

/// The sections the query must have, by their names in the XML and in IBKR's portal.
const SECTIONS: &[(&str, &str)] = &[
    ("OpenPositions", "Open Positions"),
    ("Trades", "Trades"),
    ("CashReport", "Cash Report"),
    ("CashTransactions", "Cash Transactions"),
    ("EquitySummaryInBase", "Net Asset Value (NAV) in Base"),
];

/// One account's report. Amounts are in minor units, rounded to the nearest; prices and quantities are also exact.
#[derive(Debug)]
pub struct Report {
    /// Ours, made from IBKR's account number, which is not kept.
    pub account: String,
    pub from: Date,
    pub to: Date,
    /// The day the positions are of. The cash is of the last day, `to`.
    pub day: Date,
    pub base_currency: String,
    pub holdings: Vec<Holding>,
    pub trades: Vec<Trade>,
    pub cash: Vec<Cash>,
    pub movements: Vec<Movement>,
    pub values: Vec<DayValue>,
}

/// Cash held in one currency.
#[derive(Debug)]
pub struct Cash {
    pub amount: Money,
    pub settled: Option<i64>,
    pub raw: Value,
}

/// Money in or out of the account's cash that is not a trade: a dividend, tax, interest, a fee or a deposit.
#[derive(Debug)]
pub struct Movement {
    pub id: String,
    pub day: Date,
    pub kind: String,
    pub symbol: Option<String>,
    pub amount: Money,
    pub description: Option<String>,
    pub raw: Value,
}

/// What the whole account was worth on one day, in its base currency.
#[derive(Debug)]
pub struct DayValue {
    pub day: Date,
    pub value: Money,
    pub raw: Value,
}

impl Report {
    /// `key` is this database's own, for the account's id.
    pub fn read(xml: &str, key: &[u8]) -> Result<Report> {
        let document = roxmltree::Document::parse(xml).map_err(|_| Failure::shape("IBKR's report is not XML"))?;
        let statements: Vec<Node> = document.descendants().filter(|node| node.has_tag_name("FlexStatement")).collect();
        let accounts: HashSet<&str> = statements.iter().filter_map(|node| node.attribute("accountId")).collect();
        let statement = match statements[..] {
            [statement] => statement,
            [] => return Err(Failure::shape("IBKR's report has no statement in it")),
            _ if accounts.len() > 1 => {
                return Err(Failure::setup("the Flex query covers more than one account. Choose one"));
            }
            _ => return Err(Failure::setup("the Flex query is split by day. Set Breakout by Day to No")),
        };
        let number = statement
            .attribute("accountId")
            .filter(|number| !number.is_empty())
            .ok_or_else(|| Failure::shape("IBKR's report does not say which account it is of"))?;
        let account = account_id(number, key);

        let section = |name: &str| statement.children().find(|node| node.has_tag_name(name));
        let missing: Vec<&str> =
            SECTIONS.iter().filter(|(name, _)| section(name).is_none()).map(|(_, shown)| *shown).collect();
        if !missing.is_empty() {
            return Err(Failure::setup(format!("add these sections to the Flex query: {}", missing.join(", "))));
        }
        // The account a row names is not kept, so one of another account could not be found again later.
        let names = || SECTIONS.iter().map(|(name, _)| *name).chain(["AccountInformation"]);
        // Only the first would be read, and a snapshot without the rest would replace a whole one.
        once(statement.children().filter_map(|node| names().find(|name| node.has_tag_name(*name))), "a section")?;
        let mut read = names().filter_map(section);
        let another = |id: &str| !id.is_empty() && id != number;
        if read.any(|node| node.descendants().any(|row| row.attribute("accountId").is_some_and(another))) {
            return Err(Failure::shape("IBKR's report has a row of another account in it"));
        }
        // A row of a kind that this does not know is refused: left out, a full section could pass for an empty one.
        let rows = |name: &str, row: &str, others: &[&str], shown: &'static str| -> Result<Vec<Row>> {
            let found = section(name).into_iter().flat_map(|node| node.children()).filter(|node| node.is_element());
            let (kept, rest): (Vec<Node>, Vec<Node>) = found.partition(|node| node.has_tag_name(row));
            if rest.iter().any(|node| !others.iter().any(|other| node.has_tag_name(*other))) {
                return Err(Failure::shape(format!("IBKR's {shown} has rows of a kind this does not know")));
            }
            Ok(kept.into_iter().map(|node| Row { node, section: shown }).collect())
        };

        let period = Row { node: statement, section: "statement" };
        let (from, to) = (period.day("fromDate")?, period.day("toDate")?);
        let positions = summaries(rows("OpenPositions", "OpenPosition", &[], "Open Positions")?)?;
        let mut days: Vec<Date> = positions.iter().map(|row| row.day("reportDate")).collect::<Result<_>>()?;
        days.sort();
        days.dedup();
        let day = match days[..] {
            [] => to,
            [day] => day,
            _ => return Err(Failure::setup("the Flex query is split by day. Set Breakout by Day to No")),
        };
        // The holdings are saved under this day, so a wrong one would hide those of other days.
        if !(from..=to).contains(&day) {
            return Err(Failure::shape("the dates in IBKR's report do not fit together"));
        }
        let holdings = positions.iter().map(|row| holding(row, &account)).collect::<Result<Vec<_>>>()?;
        once(holdings.iter().map(|holding| &holding.id), "a position")?;

        let sums = ["Order", "SymbolSummary", "AssetSummary", "Lot", "WashSale"];
        let levels = ["ORDER", "SYMBOL_SUMMARY", "ASSET_SUMMARY", "CLOSED_LOT", "WASH_SALE"];
        let (trades, _) = of_level(rows("Trades", "Trade", &sums, "Trades")?, "EXECUTION", &levels)?;
        // Orders and summaries of trades, but not the trades themselves.
        if trades.is_empty() && section("Trades").is_some_and(|node| node.children().any(|row| row.is_element())) {
            return Err(Failure::setup("tick Executions in the options of the Flex query's Trades section"));
        }

        let movements = rows("CashTransactions", "CashTransaction", &[], "Cash Transactions")?;
        let listed = !movements.is_empty();
        let (movements, _) = of_level(movements, "DETAIL", &["SUMMARY"])?;
        if listed && movements.is_empty() {
            return Err(Failure::setup("tick Detail in the options of the Flex query's Cash Transactions section"));
        }

        let cash = rows("CashReport", "CashReportCurrency", &[], "Cash Report")?;
        let listed = !cash.is_empty();
        // One row sums up the others in the base currency, and is not a currency of its own. Any other has to be one.
        let cash: Vec<Row> = cash.into_iter().filter(|row| row.optional("currency") != Some("BASE_SUMMARY")).collect();
        if listed && cash.is_empty() {
            return Err(Failure::setup("turn on the breakout by currency in the Flex query's Cash Report section"));
        }

        let values =
            rows("EquitySummaryInBase", "EquitySummaryByReportDateInBase", &[], "Net Asset Value (NAV) in Base")?;
        // Optional: newer reports name the currency on each day's value.
        let info = statement.children().find(|node| node.has_tag_name("AccountInformation"));
        let info = info.map(|node| Row { node, section: "Account Information" });
        let values = values.iter().map(|row| day_value(row, info.as_ref())).collect::<Result<Vec<_>>>()?;
        let trades = trades.iter().map(|row| trade(row, &account)).collect::<Result<Vec<_>>>()?;
        // One before the period would do no harm, but a later one is not known yet. Settling can be
        // later, and that may be the only date a cash transaction has.
        if values.iter().map(|value| value.day).chain(trades.iter().map(|trade| trade.trade_date)).any(|day| day > to) {
            return Err(Failure::shape("the dates in IBKR's report do not fit together"));
        }
        let base_currency = match values.iter().max_by_key(|value| value.day) {
            Some(newest) => newest.value.currency.clone(),
            None => base_currency(info.as_ref())?,
        };

        let report = Report {
            from,
            to,
            day,
            holdings,
            trades,
            cash: cash.iter().map(cash_held).collect::<Result<_>>()?,
            movements: movements.iter().map(movement).collect::<Result<_>>()?,
            values,
            base_currency,
            account,
        };
        once(report.trades.iter().map(|trade| &trade.id), "a trade")?;
        once(report.movements.iter().map(|movement| &movement.id), "a cash transaction")?;
        once(report.cash.iter().map(|cash| &cash.amount.currency), "a currency's cash")?;
        once(report.values.iter().map(|value| value.day), "a day's account value")?;
        Ok(report)
    }
}

/// The id an IBKR account has here, always the same one in the same database. Answers show it, and there are few enough
/// account numbers to try them all, so it is made with a key that stays in the database.
fn account_id(number: &str, key: &[u8]) -> String {
    let hash = Sha256::new().chain_update(key).chain_update(number).finalize();
    let short: String = hash.iter().take(8).map(|byte| format!("{byte:02x}")).collect();
    format!("ibkr_{short}")
}

/// Something twice in one report would be counted once or twice, and neither can be trusted.
fn once<T: std::hash::Hash + Eq>(ids: impl Iterator<Item = T>, what: &str) -> Result<()> {
    let mut seen = HashSet::new();
    for id in ids {
        if !seen.insert(id) {
            return Err(Failure::shape(format!("IBKR's report has {what} twice")));
        }
    }
    Ok(())
}

type Rows<'a, 'x> = Vec<Row<'a, 'x>>;

/// The rows of one level of detail, or that do not say theirs, and those of the `others`. Any other level is refused:
/// leaving its row out could lose something that no other row has.
fn of_level<'a, 'x>(rows: Rows<'a, 'x>, wanted: &str, others: &[&str]) -> Result<(Rows<'a, 'x>, Rows<'a, 'x>)> {
    let is = |row: &Row, name: &str| row.optional("levelOfDetail").is_none_or(|level| level.eq_ignore_ascii_case(name));
    if let Some(row) = rows.iter().find(|row| !is(row, wanted) && !others.iter().any(|level| is(row, level))) {
        return Err(row.wrong("levelOfDetail"));
    }
    Ok(rows.into_iter().partition(|row| is(row, wanted)))
}

/// Each position once. IBKR can list one as a summary, as its tax lots, or as both.
fn summaries<'a, 'x>(rows: Rows<'a, 'x>) -> Result<Rows<'a, 'x>> {
    let (kept, others) = of_level(rows, "SUMMARY", &["LOT"])?;
    let summed: HashSet<Option<&str>> = kept.iter().map(|row| row.optional("conid")).collect();
    if others.iter().any(|row| !summed.contains(&row.optional("conid"))) {
        return Err(Failure::setup("tick Summary in the options of the Flex query's Open Positions section"));
    }
    Ok(kept)
}

/// The account's base currency, for what does not name one itself. It is never guessed from an exchange rate.
fn base_currency(info: Option<&Row>) -> Result<String> {
    match info.filter(|row| row.optional("currency").is_some()) {
        Some(row) => row.currency("currency"),
        None => Err(Failure::setup(
            "the report does not say the account's base currency. Add the section Account Information to the Flex \
             query, with the field Currency",
        )),
    }
}

fn holding(row: &Row, account: &str) -> Result<Holding> {
    let currency = row.currency("currency")?;
    let average = row.price("costBasisPrice")?;
    let current = row.price("markPrice")?;
    let places = text::decimals(&currency);
    let rounded = |price: &Option<String>| price.as_deref().and_then(|price| minor(price, places));
    Ok(Holding {
        id: row.need("conid")?.to_owned(),
        account: account.to_owned(),
        symbol: row.need("symbol")?.to_owned(),
        name: row.optional("description").map(str::to_owned),
        exchange: row.optional("listingExchange").map(str::to_owned),
        quantity: row.decimal("position")?,
        average_price: rounded(&average),
        current_price: rounded(&current),
        average_price_exact: average,
        current_price_exact: current,
        market_value: row.amount_if_known("positionValue", &currency)?,
        unrealized_pnl: row.amount_if_known("fifoPnlUnrealized", &currency)?,
        value_currency: Some(currency.clone()),
        currency,
        raw: row.raw(),
    })
}

fn trade(row: &Row, account: &str) -> Result<Trade> {
    let currency = row.currency("currency")?;
    let price = row.decimal("tradePrice")?;
    let quantity = row.decimal("quantity")?;
    let fees_currency = match row.ticked("ibCommissionCurrency")? {
        Some(_) => row.currency("ibCommissionCurrency")?,
        None => currency.clone(),
    };
    let rounded = minor(&price, text::decimals(&currency)).ok_or_else(|| row.wrong("tradePrice"))?;
    Ok(Trade {
        id: format!("ibkr_{}", row.need("transactionID")?),
        account: account.to_owned(),
        symbol: row.need("symbol")?.to_owned(),
        name: row.optional("description").map(str::to_owned),
        kind: row.need("buySell")?.to_lowercase(),
        // The kind says which way it went; the row as IBKR gave it keeps the sign.
        quantity: quantity.trim_start_matches('-').to_owned(),
        price: Money { amount: rounded, currency: currency.clone() },
        price_exact: Some(price),
        total_amount: Money { amount: total(row, &currency)?, currency: currency.clone() },
        // Empty when there was none, as for a conversion that IBKR made itself.
        fees: Money {
            amount: row.amount_if_known("ibCommission", &fees_currency)?.unwrap_or(0),
            currency: fees_currency,
        },
        trade_date: row.day("tradeDate")?,
        settlement_date: match row.ticked("settleDateTarget")? {
            Some(_) => Some(row.day("settleDateTarget")?),
            None => None,
        },
        description: None,
        currency,
        raw: row.raw(),
    })
}

/// The money a trade moved. A currency conversion can have it in `proceeds` alone, with `netCash` empty or 0.
fn total(row: &Row, currency: &str) -> Result<i64> {
    let converts = row.ticked("assetCategory")? == Some("CASH");
    // As IBKR wrote it: a very small amount is 0 only once it is rounded.
    let empty = match row.ticked("netCash")? {
        Some(net) => exact(net).is_some_and(|net| !net.bytes().any(|byte| (b'1'..=b'9').contains(&byte))),
        None => true,
    };
    // For any other trade the proceeds are before fees, so they are not what it moved.
    let field = if converts && empty { "proceeds" } else { "netCash" };
    Ok(row.amount(field, currency)?.amount)
}

fn cash_held(row: &Row) -> Result<Cash> {
    let currency = row.currency("currency")?;
    Ok(Cash {
        amount: row.amount("endingCash", &currency)?,
        settled: match row.node.attribute("endingSettledCash") {
            Some(_) => row.amount_if_known("endingSettledCash", &currency)?,
            None => None,
        },
        raw: row.raw(),
    })
}

fn movement(row: &Row) -> Result<Movement> {
    let currency = row.currency("currency")?;
    let dated = ["dateTime", "reportDate", "settleDate"].into_iter().find(|name| row.optional(name).is_some());
    Ok(Movement {
        id: format!("ibkr_{}", row.need("transactionID")?),
        day: row.day(dated.unwrap_or("dateTime"))?,
        kind: row.need("type")?.to_owned(),
        symbol: row.optional("symbol").map(str::to_owned),
        amount: row.amount("amount", &currency)?,
        description: row.optional("description").map(str::to_owned),
        raw: row.raw(),
    })
}

/// Each day in its own currency: the base currency can change.
fn day_value(row: &Row, info: Option<&Row>) -> Result<DayValue> {
    let currency = match row.optional("currency") {
        Some(_) => row.currency("currency")?,
        None => base_currency(info)?,
    };
    Ok(DayValue { day: row.day("reportDate")?, value: row.amount("total", &currency)?, raw: row.raw() })
}

/// One element of the report. IBKR leaves an attribute empty when it has no value, and out when the query does not
/// have that field ticked, which only the owner can change.
struct Row<'a, 'x> {
    node: Node<'a, 'x>,
    section: &'static str,
}

impl Row<'_, '_> {
    fn optional(&self, name: &str) -> Option<&str> {
        self.node.attribute(name).map(str::trim).filter(|value| !value.is_empty())
    }

    /// The field, which has to be in the query but may be empty.
    fn ticked(&self, name: &str) -> Result<Option<&str>> {
        if self.node.attribute(name).is_none() {
            return Err(Failure::setup(format!(
                "the Flex query's {} section lacks the field {name}. Tick Select All there",
                self.section
            )));
        }
        Ok(self.optional(name))
    }

    fn need(&self, name: &str) -> Result<&str> {
        self.ticked(name)?.ok_or_else(|| self.wrong(name))
    }

    fn wrong(&self, name: &str) -> Failure {
        Failure::shape(format!("the field {name} in IBKR's {} is empty, or not in a form this knows", self.section))
    }

    fn currency(&self, name: &str) -> Result<String> {
        let code = self.need(name)?;
        if code.len() != 3 || !code.bytes().all(|byte| byte.is_ascii_alphabetic()) {
            return Err(self.wrong(name));
        }
        Ok(code.to_ascii_lowercase())
    }

    /// `2026-12-24` or `20261224`, with or without a time after it. IBKR can also write `12/24/2026`, which cannot
    /// be told from the day-first form.
    fn day(&self, name: &str) -> Result<Date> {
        let text = self.need(name)?;
        let date = if text.contains('/') {
            None
        } else if text.get(..8).is_some_and(|start| start.bytes().all(|byte| byte.is_ascii_digit())) {
            format!("{}-{}-{}", &text[..4], &text[4..6], &text[6..8]).parse().ok()
        } else {
            text.get(..10).and_then(|start| start.parse().ok())
        };
        date.ok_or_else(|| Failure::setup("set the Flex query's date format to yyyy-MM-dd"))
    }

    fn decimal(&self, name: &str) -> Result<String> {
        exact(self.need(name)?).ok_or_else(|| self.wrong(name))
    }

    /// A price, exactly. Empty when IBKR has none.
    fn price(&self, name: &str) -> Result<Option<String>> {
        match self.ticked(name)? {
            Some(price) => exact(price).map(Some).ok_or_else(|| self.wrong(name)),
            None => Ok(None),
        }
    }

    fn amount(&self, name: &str, currency: &str) -> Result<Money> {
        let amount = self.amount_if_known(name, currency)?.ok_or_else(|| self.wrong(name))?;
        Ok(Money { amount, currency: currency.to_owned() })
    }

    fn amount_if_known(&self, name: &str, currency: &str) -> Result<Option<i64>> {
        let Some(text) = self.ticked(name)? else { return Ok(None) };
        let amount = exact(text).and_then(|text| minor(&text, text::decimals(currency)));
        amount.map(Some).ok_or_else(|| self.wrong(name))
    }

    /// Every field that has a value, as IBKR wrote it, except those that name the account.
    fn raw(&self) -> Value {
        let fields: BTreeMap<&str, &str> = self
            .node
            .attributes()
            .filter(|field| !field.value().is_empty() && !matches!(field.name(), "accountId" | "acctAlias"))
            .map(|field| (field.name(), field.value()))
            .collect();
        serde_json::to_value(fields).expect("text only")
    }
}

/// A number as IBKR writes it, as a plain decimal with every digit kept: `.5` is `0.5`, and `1.2E-5` is `0.000012`.
fn exact(text: &str) -> Option<String> {
    let (number, exponent) = match text.split_once(['e', 'E']) {
        Some((number, exponent)) => (number, exponent.parse::<i32>().ok()?),
        None => (text, 0),
    };
    let (sign, number) = match number.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", number),
    };
    let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
    let digits = format!("{whole}{fraction}");
    if !(1..=40).contains(&digits.len()) || !digits.bytes().all(|b| b.is_ascii_digit()) || exponent.unsigned_abs() > 30
    {
        return None;
    }
    let point = whole.len() as i32 + exponent;
    let padded = if point <= 0 {
        format!("{}{digits}", "0".repeat(1 + point.unsigned_abs() as usize))
    } else {
        format!("{digits}{}", "0".repeat((point as usize).saturating_sub(digits.len())))
    };
    let (whole, fraction) = padded.split_at(point.max(1) as usize);
    let whole = whole.trim_start_matches('0');
    let whole = if whole.is_empty() { "0" } else { whole };
    let sign = if padded.bytes().all(|digit| digit == b'0') { "" } else { sign };
    Some(if fraction.is_empty() { format!("{sign}{whole}") } else { format!("{sign}{whole}.{fraction}") })
}

/// A plain decimal in units of `places` digits after the point, rounded half away from zero, without a float.
fn minor(exact: &str, places: u32) -> Option<i64> {
    let (negative, digits) = exact.strip_prefix('-').map_or((false, exact), |rest| (true, rest));
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    let places = places as usize;
    let kept: String = fraction.chars().chain(std::iter::repeat('0')).take(places).collect();
    let up = fraction.as_bytes().get(places).is_some_and(|digit| *digit >= b'5');
    let value = format!("{whole}{kept}").parse::<i64>().ok()?.checked_add(i64::from(up))?;
    Some(if negative { -value } else { value })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_stay_exact_and_round_without_floats() {
        assert_eq!(exact("1e-2147483648"), None);
        assert_eq!(exact("1e2147483647"), None);
        for (text, plain) in [
            ("12.50", "12.50"),
            ("-3553", "-3553"),
            (".5", "0.5"),
            ("-.5", "-0.5"),
            ("0", "0"),
            ("-0", "0"),
            ("007", "7"),
            ("1.2E-5", "0.000012"),
            ("1.25e2", "125"),
            ("1.25E1", "12.5"),
            ("0.00680792", "0.00680792"),
        ] {
            assert_eq!(exact(text).as_deref(), Some(plain), "{text}");
        }
        for text in ["", "-", ".", "1,234", "1.2.3", "--1", "NaN", "1e", "1e99", "0x10", "1 "] {
            assert_eq!(exact(text), None, "{text}");
        }
        for (text, places, value) in [
            ("356.405", 2, 35_641),
            ("-356.405", 2, -35_641),
            ("356.4049", 2, 35_640),
            ("-0.00680792", 2, -1),
            ("0.004", 2, 0),
            ("12", 2, 1200),
            ("99.5", 0, 100),
            ("1.2345", 3, 1235),
        ] {
            assert_eq!(minor(text, places), Some(value), "{text}");
        }
        assert_eq!(minor("99999999999999999999", 2), None);
    }
}
