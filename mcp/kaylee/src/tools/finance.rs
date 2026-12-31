//! The finance tools: questions for Kaylee Finance's read service about the owner's bank accounts. They only
//! read. Nothing in Kaylee, the read service or the Redbark client can move money or change anything at a bank.
//!
//! Each tool sends its parameters as they are, under the names the service takes, and the service checks them
//! again: this side only shapes the question.

use rmcp::{
    handler::server::wrapper::Parameters,
    schemars::{self, JsonSchema},
    tool, tool_router,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{Answer, Kaylee, answer};
use crate::Result;

#[derive(Deserialize, Serialize, JsonSchema)]
pub struct Range {
    /// First day, YYYY-MM-DD, New Zealand time
    pub from: String,
    /// Last day, YYYY-MM-DD, counted too; at most 366 days after from
    pub to: String,
    /// Account ids from kaylee_finance_accounts; all included accounts if left out
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub struct Transactions {
    /// First day, YYYY-MM-DD, New Zealand time
    pub from: String,
    /// Last day, YYYY-MM-DD, counted too; at most 366 days after from
    pub to: String,
    /// Account ids from kaylee_finance_accounts; all included accounts if left out
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<String>,
    /// Words to find in the description or merchant, any case; at most 100 characters
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Smallest size of the amount, either way, such as "20" or "20.50"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_amount: Option<String>,
    /// Largest size of the amount, either way
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_amount: Option<String>,
    /// "in" for money in, "out" for money out; both if left out
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direction: Option<String>,
    /// Also the transactions not yet posted, given apart on the first page
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_pending: bool,
    /// next_cursor of the previous page
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// How many, 1 to 500; 100 if left out
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub struct Holdings {
    /// First day for the trades and the value history, YYYY-MM-DD, New Zealand time; give it with to, or leave
    /// both out for the last 90 days
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// Last day, counted too; the holdings are as of the newest daily snapshot on or before it
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// Brokerage account ids from kaylee_finance_accounts; all of them if left out
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub struct Subscriptions {
    /// Also those that seem to have stopped in the past year
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_stopped: bool,
}

/// A question with no parameters.
#[derive(Serialize)]
struct Nothing {}

/// The question for one query kind: its parameters, and `query`.
pub fn question(kind: &str, params: impl Serialize) -> Value {
    let mut fields = match serde_json::to_value(params) {
        Ok(Value::Object(fields)) => fields,
        _ => Map::new(),
    };
    fields.insert("query".into(), kind.into());
    Value::Object(fields)
}

impl Kaylee {
    async fn ask_finance(&self, kind: &str, params: impl Serialize) -> Result<Value> {
        self.finance()?.ask(question(kind, params)).await
    }
}

// None of these writes, here or at a bank.
#[tool_router(router = finance_tools, vis = "pub(super)")]
impl Kaylee {
    /// List the owner's bank accounts that Kaylee Finance includes: id, name, kind (everyday, savings, card,
    /// brokerage), currency and the newest balance seen.
    #[tool(annotations(read_only_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn kaylee_finance_accounts(&self) -> Answer {
        answer("kaylee_finance_accounts", self.ask_finance("accounts", Nothing {})).await
    }

    /// The balance of each account at the end of each day in a range, from the syncs. Days with no sync are left
    /// out, not guessed.
    #[tool(annotations(read_only_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn kaylee_finance_balances(&self, Parameters(range): Parameters<Range>) -> Answer {
        answer("kaylee_finance_balances", self.ask_finance("balances", range)).await
    }

    /// Find transactions, newest first, by date range, account, text, amount and direction. Pages with
    /// next_cursor.
    #[tool(annotations(read_only_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn kaylee_finance_transactions(&self, Parameters(ask): Parameters<Transactions>) -> Answer {
        answer("kaylee_finance_transactions", self.ask_finance("transactions", ask)).await
    }

    /// Money in, money out and spending by category and payee over a range, beside the range just before it.
    /// Transfers between the owner's own accounts are left out of spending.
    #[tool(annotations(read_only_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn kaylee_finance_summary(&self, Parameters(range): Parameters<Range>) -> Answer {
        answer("kaylee_finance_summary", self.ask_finance("summary", range)).await
    }

    /// Payments that recur (subscriptions, bills): cadence, typical amount, cost a year, next expected date and
    /// price changes. Found from the transactions, so they are estimates.
    #[tool(annotations(read_only_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn kaylee_finance_subscriptions(&self, Parameters(ask): Parameters<Subscriptions>) -> Answer {
        answer("kaylee_finance_subscriptions", self.ask_finance("subscriptions", ask)).await
    }

    /// Each credit card: balance, available credit, next due date (moved past weekends and New Zealand holidays),
    /// an estimate of the last statement, and the account that pays it.
    #[tool(annotations(read_only_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn kaylee_finance_cards(&self) -> Answer {
        answer("kaylee_finance_cards", self.ask_finance("cards", Nothing {})).await
    }

    /// What each brokerage account holds (quantity, prices, market value, unrealized gain or loss), its value
    /// each day, and its trades over a range, newest first. Per currency; nothing is converted. A null value or
    /// gain is not known, not zero: if a total's holdings_without_value or holdings_without_pnl, or a day's
    /// holdings_without_value, is above 0, that sum lacks as many holdings, so say it is incomplete. An account read
    /// from Interactive Brokers also has its cash, its dividends, tax, fees and deposits, and account_value: what
    /// all of it was worth each day, in its base currency as IBKR converted it. `day` is the day the holdings are
    /// of, usually the last trading day, and `cash_day` the day of the cash.
    #[tool(annotations(read_only_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn kaylee_finance_holdings(&self, Parameters(ask): Parameters<Holdings>) -> Answer {
        answer("kaylee_finance_holdings", self.ask_finance("holdings", ask)).await
    }

    /// Whether Kaylee Finance's data is current: the last good syncs, recent runs, stale accounts, when the
    /// Redbark key and the IBKR token expire, and the newest backup.
    #[tool(annotations(read_only_hint = true, idempotent_hint = true, open_world_hint = false))]
    async fn kaylee_finance_health(&self) -> Answer {
        answer("kaylee_finance_health", self.ask_finance("health", Nothing {})).await
    }
}
