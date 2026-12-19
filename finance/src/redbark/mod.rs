//! Redbark's API, read only: `client.rs` sends the requests, and this file reads the answers into the few fields the
//! sync needs. Each item's whole JSON is kept as well (`raw`), so fields Redbark adds later are not lost.
//!
//! The shapes follow Redbark's documentation of version `2026-10-01.wattle`. Anything required that is missing or of
//! the wrong type fails the run, and the database keeps what it had.

pub mod client;

use jiff::civil::Date;
use serde::Deserialize;
use serde_json::Value;

use crate::error::{Failure, Result};

#[cfg(test)]
pub use client::Pace;
pub use client::{Client, Endpoint};

/// The scopes the key may hold. A key that can do more is refused: Kaylee only reads.
pub const READ_SCOPES: &[&str] = &["data:read", "account:read", "connections:read"];
/// The scopes the sync needs.
pub const NEEDED_SCOPES: &[&str] = &["data:read", "connections:read"];

/// A Redbark account id, checked before it goes into a URL.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AccountId(String);

impl AccountId {
    pub fn new(id: &str) -> Option<AccountId> {
        is_account_id(id).then(|| AccountId(id.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// `acct_` and up to 40 letters and digits. Redbark documents 22.
pub fn is_account_id(id: &str) -> bool {
    id.strip_prefix("acct_")
        .is_some_and(|rest| (1..=40).contains(&rest.len()) && rest.bytes().all(|byte| byte.is_ascii_alphanumeric()))
}

/// Amounts are integers in minor units: 4250 is 42.50. Negative is money out. Never converted between currencies.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Money {
    pub amount: i64,
    pub currency: String,
}

impl Money {
    fn checked(self) -> Result<Money> {
        if self.currency.len() != 3 || !self.currency.bytes().all(|byte| byte.is_ascii_alphabetic()) {
            return Err(Failure::shape("a currency is not three letters"));
        }
        Ok(Money { amount: self.amount, currency: self.currency.to_ascii_lowercase() })
    }
}

/// `GET /v2/me`: who the key belongs to, and what it may do.
#[derive(Debug)]
pub struct Me {
    pub plan: Option<String>,
    pub timezone: Option<String>,
    pub scopes: Vec<String>,
    pub legacy: bool,
    pub api_version: Option<String>,
}

impl Me {
    pub fn read(value: &Value) -> Result<Me> {
        #[derive(Deserialize)]
        struct Key {
            scopes: Vec<String>,
            legacy: bool,
        }
        #[derive(Deserialize)]
        struct View {
            plan: Option<String>,
            timezone: Option<String>,
            api_version: Option<String>,
            key: Option<Key>,
        }
        let view: View = read(value, "the answer of /v2/me")?;
        let Some(key) = view.key else {
            return Err(Failure::setup("Redbark says this is not an API key (no key in /v2/me)"));
        };
        Ok(Me {
            plan: view.plan,
            timezone: view.timezone,
            api_version: view.api_version,
            scopes: key.scopes,
            legacy: key.legacy,
        })
    }

    /// Refuses a key that can write, or that cannot read what the sync needs. Says which scopes, never the key.
    pub fn check_scopes(&self) -> Result<()> {
        if self.legacy {
            return Err(Failure::setup("the Redbark key is a legacy key. Make a new one with read scopes only"));
        }
        let extra: Vec<_> = self.scopes.iter().filter(|scope| !READ_SCOPES.contains(&scope.as_str())).collect();
        if !extra.is_empty() {
            let extra: Vec<_> = extra.iter().map(|scope| printable(scope)).collect();
            return Err(Failure::setup(format!(
                "the Redbark key has scopes beyond reading ({}). Make a new one with only {}",
                extra.join(", "),
                READ_SCOPES.join(", ")
            )));
        }
        let missing: Vec<_> =
            NEEDED_SCOPES.iter().filter(|scope| !self.scopes.iter().any(|held| held == *scope)).collect();
        if !missing.is_empty() {
            let missing: Vec<_> = missing.iter().map(|scope| scope.to_string()).collect();
            return Err(Failure::setup(format!("the Redbark key lacks {}", missing.join(", "))));
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct Connection {
    pub id: String,
    pub provider: Option<String>,
    pub institution: Option<String>,
    pub status: Option<String>,
    pub raw: Value,
}

impl Connection {
    pub fn read(value: Value) -> Result<Connection> {
        #[derive(Deserialize)]
        struct Institution {
            name: Option<String>,
        }
        #[derive(Deserialize)]
        struct View {
            id: String,
            provider: Option<String>,
            institution: Option<Institution>,
            status: Option<String>,
        }
        let view: View = read(&value, "a connection")?;
        let institution = view.institution.and_then(|institution| institution.name);
        Ok(Connection { id: view.id, provider: view.provider, institution, status: view.status, raw: value })
    }
}

#[derive(Debug)]
pub struct Account {
    pub id: AccountId,
    pub connection: Option<String>,
    pub name: String,
    pub nickname: Option<String>,
    pub kind: Option<String>,
    /// `banking` or `brokerage`. A brokerage account has holdings and trades instead of balances and transactions.
    pub category: Option<String>,
    pub currency: Option<String>,
    /// `available`, `syncing` or `unavailable`.
    pub status: Option<String>,
    pub raw: Value,
}

impl Account {
    pub fn read(value: Value) -> Result<Account> {
        #[derive(Deserialize)]
        struct View {
            id: String,
            connection: Option<String>,
            name: String,
            nickname: Option<String>,
            #[serde(rename = "type")]
            kind: Option<String>,
            category: Option<String>,
            currency: Option<String>,
            status: Option<String>,
        }
        let view: View = read(&value, "an account")?;
        let id = AccountId::new(&view.id).ok_or_else(|| Failure::shape("an account id is not acct_ and letters"))?;
        // Given out as it is, so it must be a currency code. One that is not is dropped rather than failing the run:
        // every account is listed, even those the settings leave out.
        let currency = view.currency.as_deref().and_then(|text| currency(text).ok());
        Ok(Account {
            id,
            connection: view.connection,
            name: view.name,
            nickname: view.nickname,
            kind: view.kind,
            category: view.category,
            currency,
            status: view.status,
            raw: value,
        })
    }

    pub fn is_called(&self, name: &str) -> bool {
        self.name == name || self.nickname.as_deref() == Some(name)
    }
}

#[derive(Debug)]
pub struct Balance {
    pub account: String,
    pub current: Option<Money>,
    pub available: Option<Money>,
    pub currency: Option<String>,
    /// When Redbark read it. None for a `stored` balance, whose age nobody knows.
    pub observed_at: Option<jiff::Timestamp>,
    /// `fresh`, `stale`, `stored` or `unavailable`.
    pub freshness: Option<String>,
    pub raw: Value,
}

impl Balance {
    pub fn read(value: Value) -> Result<Balance> {
        #[derive(Deserialize)]
        struct View {
            account: String,
            current: Option<Money>,
            available: Option<Money>,
            currency: Option<String>,
            observed_at: Option<String>,
            freshness: Option<String>,
        }
        let view: View = read(&value, "a balance")?;
        let observed_at = match view.observed_at {
            Some(text) => Some(text.parse().map_err(|_| Failure::shape("a balance's observed_at is not a time"))?),
            None => None,
        };
        let current = view.current.map(Money::checked).transpose()?;
        let available = view.available.map(Money::checked).transpose()?;
        let currency = view.currency.map(|currency| currency.to_ascii_lowercase());
        // One currency column is stored for both amounts, so they must agree with it and each other.
        let mut currencies: Vec<&str> = [current.as_ref(), available.as_ref()]
            .into_iter()
            .flatten()
            .map(|money| money.currency.as_str())
            .chain(currency.as_deref())
            .collect();
        currencies.dedup();
        if currencies.len() > 1 {
            return Err(Failure::shape("a balance's amounts are in more than one currency"));
        }
        Ok(Balance {
            account: view.account,
            current,
            available,
            currency,
            observed_at,
            freshness: view.freshness,
            raw: value,
        })
    }
}

#[derive(Debug)]
pub struct Transaction {
    pub id: String,
    pub account: String,
    pub pending: bool,
    /// The day it happened, in the time zone of the Redbark account.
    pub date: Date,
    pub post_date: Option<Date>,
    pub amount: Money,
    pub description: Option<String>,
    pub merchant: Option<String>,
    /// The owner's category in Redbark (`cat_…`), if any.
    pub category: Option<String>,
    /// The bank's own category, as JSON text: Redbark does not document its type.
    pub provider_category: Option<String>,
    pub direction: Option<String>,
    pub raw: Value,
}

impl Transaction {
    /// Redbark documents `status` as a string without listing its values. `pending` and `posted` are what its
    /// pending filter implies. Any other value fails the run rather than being guessed at, and names the value.
    pub fn read(value: Value) -> Result<Transaction> {
        #[derive(Deserialize)]
        struct View {
            id: String,
            account: String,
            status: String,
            date: String,
            post_date: Option<String>,
            amount: Money,
            description: Option<String>,
            merchant_name: Option<String>,
            category: Option<String>,
            provider_category: Option<Value>,
            direction: Option<String>,
        }
        let view: View = read(&value, "a transaction")?;
        if !crate::text::usable_id(&view.id) {
            return Err(Failure::shape("a transaction has no usable id"));
        }
        let pending = match view.status.as_str() {
            "pending" => true,
            "posted" => false,
            other => {
                return Err(Failure::shape(format!(
                    "a transaction has status {:?}, which this version does not know",
                    printable(other)
                )));
            }
        };
        let date = view.date.parse().map_err(|_| Failure::shape("a transaction's date is not YYYY-MM-DD"))?;
        let post_date = match view.post_date {
            Some(text) => Some(text.parse().map_err(|_| Failure::shape("a transaction's post_date is not a date"))?),
            None => None,
        };
        let provider_category = match view.provider_category {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) => Some(text),
            Some(other) => Some(other.to_string()),
        };
        Ok(Transaction {
            id: view.id,
            account: view.account,
            pending,
            date,
            post_date,
            amount: view.amount.checked()?,
            description: view.description,
            merchant: view.merchant_name,
            category: view.category,
            provider_category,
            direction: view.direction,
            raw: value,
        })
    }
}

/// One position of a brokerage account, as Redbark has it now. The four amounts share one currency, or it is refused.
#[derive(Debug)]
pub struct Holding {
    pub id: String,
    pub account: String,
    pub symbol: String,
    pub name: Option<String>,
    pub exchange: Option<String>,
    pub currency: String,
    /// Exactly as Redbark gives it: a decimal, never turned into a float.
    pub quantity: String,
    pub average_price: Option<i64>,
    pub current_price: Option<i64>,
    pub market_value: Option<i64>,
    pub unrealized_pnl: Option<i64>,
    pub value_currency: Option<String>,
    pub raw: Value,
}

impl Holding {
    pub fn read(value: Value) -> Result<Holding> {
        #[derive(Deserialize)]
        struct View {
            id: String,
            account: String,
            symbol: String,
            name: Option<String>,
            exchange: Option<String>,
            currency: String,
            quantity: String,
            average_price: Option<Money>,
            current_price: Option<Money>,
            market_value: Option<Money>,
            unrealized_pnl: Option<Money>,
        }
        let view: View = read(&value, "a holding")?;
        if !crate::text::usable_id(&view.id) || !crate::text::usable_id(&view.symbol) {
            return Err(Failure::shape("a holding has no usable id or symbol"));
        }
        let quantity =
            decimal(&view.quantity).ok_or_else(|| Failure::shape("a holding's quantity is not a decimal"))?;
        let checked = |money: Option<Money>| money.map(Money::checked).transpose();
        let average_price = checked(view.average_price)?;
        let current_price = checked(view.current_price)?;
        let market_value = checked(view.market_value)?;
        let unrealized_pnl = checked(view.unrealized_pnl)?;
        let currencies: Vec<String> = [&average_price, &current_price, &market_value, &unrealized_pnl]
            .into_iter()
            .flatten()
            .map(|money| money.currency.clone())
            .collect();
        let value_currency = currencies.first().cloned();
        if currencies.iter().any(|other| Some(other) != value_currency.as_ref()) {
            return Err(Failure::shape("a holding's amounts are in more than one currency"));
        }
        Ok(Holding {
            id: view.id,
            account: view.account,
            symbol: view.symbol,
            name: view.name,
            exchange: view.exchange,
            currency: currency(&view.currency)?,
            quantity,
            average_price: average_price.map(|money| money.amount),
            current_price: current_price.map(|money| money.amount),
            market_value: market_value.map(|money| money.amount),
            unrealized_pnl: unrealized_pnl.map(|money| money.amount),
            value_currency,
            raw: value,
        })
    }
}

/// One executed trade of a brokerage account. Redbark does not list the values of `type`, so it is kept as given.
#[derive(Debug)]
pub struct Trade {
    pub id: String,
    pub account: String,
    pub symbol: String,
    pub name: Option<String>,
    pub kind: String,
    pub quantity: String,
    pub currency: String,
    pub price: Money,
    pub total_amount: Money,
    pub fees: Money,
    pub trade_date: Date,
    pub settlement_date: Option<Date>,
    pub description: Option<String>,
    pub raw: Value,
}

impl Trade {
    pub fn read(value: Value) -> Result<Trade> {
        #[derive(Deserialize)]
        struct View {
            id: String,
            account: String,
            symbol: String,
            name: Option<String>,
            #[serde(rename = "type")]
            kind: String,
            quantity: String,
            currency: String,
            price: Money,
            total_amount: Money,
            fees: Money,
            trade_date: String,
            settlement_date: Option<String>,
            description: Option<String>,
        }
        let view: View = read(&value, "a trade")?;
        if !crate::text::usable_id(&view.id) || !crate::text::usable_id(&view.symbol) {
            return Err(Failure::shape("a trade has no usable id or symbol"));
        }
        let quantity = decimal(&view.quantity).ok_or_else(|| Failure::shape("a trade's quantity is not a decimal"))?;
        let trade_date = day(&view.trade_date).ok_or_else(|| Failure::shape("a trade's trade_date is not a date"))?;
        let settlement_date = match view.settlement_date {
            Some(text) => Some(day(&text).ok_or_else(|| Failure::shape("a trade's settlement_date is not a date"))?),
            None => None,
        };
        Ok(Trade {
            id: view.id,
            account: view.account,
            symbol: view.symbol,
            name: view.name,
            kind: printable(&view.kind),
            quantity,
            currency: currency(&view.currency)?,
            price: view.price.checked()?,
            total_amount: view.total_amount.checked()?,
            fees: view.fees.checked()?,
            trade_date,
            settlement_date,
            description: view.description,
            raw: value,
        })
    }
}

/// A decimal such as `12`, `-3.5` or `0.000125`, as text: quantities are kept exactly. None for anything else.
pub fn decimal(text: &str) -> Option<String> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, "0"));
    let all_digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    (text.len() <= 40 && all_digits(whole) && all_digits(fraction)).then(|| text.to_owned())
}

/// `YYYY-MM-DD`, or the date of an RFC 3339 time: Redbark does not say which a trade's dates are.
fn day(text: &str) -> Option<Date> {
    if let Ok(day) = text.parse::<Date>() {
        return Some(day);
    }
    // An RFC 3339 time: its own date, as Redbark wrote it, not moved to another time zone.
    text.parse::<jiff::Timestamp>().ok()?;
    text.get(..10)?.parse().ok()
}

fn currency(text: &str) -> Result<String> {
    if text.len() != 3 || !text.bytes().all(|byte| byte.is_ascii_alphabetic()) {
        return Err(Failure::shape("a currency is not three letters"));
    }
    Ok(text.to_ascii_lowercase())
}

fn read<T: for<'de> Deserialize<'de>>(value: &Value, what: &str) -> Result<T> {
    // serde's message can quote a value, so only where it went wrong is kept.
    T::deserialize(value).map_err(|why| {
        let field = why.to_string();
        let field = field.split_once('`').and_then(|(_, rest)| rest.split_once('`')).map(|(name, _)| name);
        match field {
            Some(name) if name.bytes().all(|byte| byte.is_ascii_lowercase() || byte == b'_') => {
                Failure::shape(format!("{what} from Redbark is not as documented (field {name})"))
            }
            _ => Failure::shape(format!("{what} from Redbark is not as documented")),
        }
    })
}

/// A short code-like value from Redbark, safe to show: letters, digits, `:` `_` `-`, at most 40.
fn printable(text: &str) -> String {
    text.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '-')).take(40).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn me(scopes: &[&str], legacy: bool) -> Me {
        Me::read(
            &json!({ "plan": "developer", "key": { "id": "key_1", "name": "k", "scopes": scopes, "legacy": legacy } }),
        )
        .unwrap()
    }

    #[test]
    fn only_a_read_only_key_is_accepted() {
        assert!(me(&["data:read", "connections:read"], false).check_scopes().is_ok());
        assert!(me(&["data:read", "connections:read", "account:read"], false).check_scopes().is_ok());
        let said = me(&["data:read", "connections:read", "keys:write"], false).check_scopes().unwrap_err();
        assert!(said.to_string().contains("beyond reading (keys:write)"), "{said}");
        let said = me(&["data:read"], false).check_scopes().unwrap_err();
        assert!(said.to_string().contains("lacks connections:read"), "{said}");
        assert!(me(&["data:read", "connections:read"], true).check_scopes().is_err());
        assert!(Me::read(&json!({ "plan": "developer", "key": null })).is_err());
    }

    #[test]
    fn a_transaction_with_an_unknown_status_fails_and_names_it() {
        let mut value = json!({
            "id": "txn_ak_1", "account": "acct_A", "status": "posted", "date": "2026-12-01",
            "amount": { "amount": -4250, "currency": "NZD" }, "merchant_name": "Shop",
        });
        let transaction = Transaction::read(value.clone()).unwrap();
        assert_eq!(transaction.amount, Money { amount: -4250, currency: "nzd".into() });
        assert!(!transaction.pending);
        value["status"] = json!("authorised");
        assert!(Transaction::read(value).unwrap_err().to_string().contains("\"authorised\""));
    }

    #[test]
    fn shape_errors_name_the_field_but_never_a_value() {
        let value = json!({ "id": "txn_1", "account": "acct_A", "status": "posted", "date": "2026-12-01",
            "amount": { "amount": "SECRET 42.50", "currency": "nzd" } });
        let said = Transaction::read(value).unwrap_err().to_string();
        assert!(!said.contains("SECRET"), "{said}");
        assert!(said.contains("a transaction from Redbark is not as documented"), "{said}");
    }

    #[test]
    fn an_id_that_would_hide_or_reorder_text_is_refused() {
        let with = |id: &str| {
            json!({ "id": id, "account": "acct_A", "status": "posted", "date": "2026-12-01",
                "amount": { "amount": -4250, "currency": "NZD" } })
        };
        assert!(Transaction::read(with("plaid:abc.def= 1")).is_ok());
        for bad in ["", "txn\u{202E}1", "txn\n1", "txn\u{E0041}", &"x".repeat(201)] {
            let said = Transaction::read(with(bad)).unwrap_err().to_string();
            assert!(said.contains("no usable id"), "{bad:?}: {said}");
        }
    }

    #[test]
    fn an_accounts_currency_is_a_code_or_nothing() {
        let with = |currency: &str| {
            Account::read(json!({ "id": "acct_A", "name": "A", "currency": currency })).unwrap().currency
        };
        assert_eq!(with("NZD"), Some("nzd".into()));
        assert_eq!(with("NZ\u{202E}"), None);
        assert_eq!(with("<script>"), None);
    }

    #[test]
    fn account_ids_are_checked_before_they_reach_a_url() {
        assert!(is_account_id("acct_9Lk2Mn4pQr6sTu8vWx1yZb"));
        for bad in ["", "acct_", "acct_a/b", "acct_a&b=c", "conn_1", "acct_ä", &format!("acct_{}", "a".repeat(41))] {
            assert!(!is_account_id(bad), "{bad}");
        }
    }
}
