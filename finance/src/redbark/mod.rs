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
            currency: Option<String>,
            status: Option<String>,
        }
        let view: View = read(&value, "an account")?;
        let id = AccountId::new(&view.id).ok_or_else(|| Failure::shape("an account id is not acct_ and letters"))?;
        let currency = view.currency.map(|currency| currency.to_ascii_lowercase());
        Ok(Account {
            id,
            connection: view.connection,
            name: view.name,
            nickname: view.nickname,
            kind: view.kind,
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
        Ok(Balance {
            account: view.account,
            current: view.current.map(Money::checked).transpose()?,
            available: view.available.map(Money::checked).transpose()?,
            currency: view.currency.map(|currency| currency.to_ascii_lowercase()),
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
        if view.id.is_empty() || view.id.len() > 200 {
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
    fn account_ids_are_checked_before_they_reach_a_url() {
        assert!(is_account_id("acct_9Lk2Mn4pQr6sTu8vWx1yZb"));
        for bad in ["", "acct_", "acct_a/b", "acct_a&b=c", "conn_1", "acct_ä", &format!("acct_{}", "a".repeat(41))] {
            assert!(!is_account_id(bad), "{bad}");
        }
    }
}
