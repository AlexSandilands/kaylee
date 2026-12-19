//! Made-up data in Redbark's shapes: the five accounts the owner chose, by name, with invented transactions, and one
//! business account that must never be fetched. Nothing here is real.

use jiff::{ToSpan, civil::Date};
use serde_json::{Value, json};

pub const SAVINGS: &str = "acct_JointSav01";
pub const STREAMLINE: &str = "acct_Streamline01";
pub const COIN_BAG: &str = "acct_CoinBag01";
pub const VAULT: &str = "acct_Vault01";
pub const VISA: &str = "acct_Visa01";
pub const BUSINESS: &str = "acct_Business01";

pub const SETTINGS: &str = r#"
[redbark]
key_expires_on = "2027-12-19"

[[account]]
name = "Joint Savings"
role = "savings"

[[account]]
name = "Joint Streamline"
role = "everyday"

[[account]]
name = "The Coin Bag"
role = "savings"

[[account]]
name = "The Vault"
role = "savings"

[[account]]
name = "Visa Platinum Rewards"
role = "card"
"#;

pub fn me(scopes: &[&str]) -> Value {
    json!({
        "id": "acc_Fake01", "object": "account", "email": null, "name": null, "first_name": null, "last_name": null,
        "plan": "developer", "status": "active",
        "entitlements": { "api_access": true, "brokerage": false },
        "limits": { "connections": 6, "accounts": 24, "syncs": -1, "destinations": -1 },
        "usage": { "connections": 2, "accounts": 6, "brokerage_connections": 0 },
        "timezone": "Pacific/Auckland", "api_version": "2026-10-01.wattle",
        "key": { "id": "key_Fake01", "name": "kaylee", "scopes": scopes, "legacy": false },
        "livemode": true
    })
}

pub fn connections() -> Vec<Value> {
    ["conn_Bank01", "conn_Business01"]
        .iter()
        .map(|id| {
            json!({ "id": id, "object": "connection", "provider": "akahu", "category": "banking",
                "institution": { "id": "inst_ak_bank", "name": "Example Bank", "logo": null }, "status": "active",
                "consent": null, "accounts": null, "account_count": 3, "last_refreshed_at": "2026-12-18T20:00:00.000Z",
                "metadata": null, "livemode": true, "created": "2025-01-01T00:00:00.000Z",
                "updated": "2026-12-18T20:00:00.000Z" })
        })
        .collect()
}

pub fn account(id: &str, name: &str, kind: &str, connection: &str) -> Value {
    json!({ "id": id, "object": "account_item", "connection": connection, "provider": "akahu", "category": "banking",
        "name": name, "nickname": null, "type": kind,
        "institution": { "id": "inst_ak_bank", "name": "Example Bank", "logo": null },
        "account_number": "****0000", "currency": "nzd", "status": "available",
        "last_updated_at": "2026-12-18T20:00:00.000Z", "livemode": true,
        "created": "2025-01-01T00:00:00.000Z", "updated": "2026-12-18T20:00:00.000Z" })
}

pub fn accounts() -> Vec<Value> {
    vec![
        account(SAVINGS, "Joint Savings", "savings", "conn_Bank01"),
        account(STREAMLINE, "Joint Streamline", "transaction", "conn_Bank01"),
        account(COIN_BAG, "The Coin Bag", "savings", "conn_Bank01"),
        account(VAULT, "The Vault", "savings", "conn_Bank01"),
        account(VISA, "Visa Platinum Rewards", "credit_card", "conn_Bank01"),
        account(BUSINESS, "Business Cheque", "transaction", "conn_Business01"),
    ]
}

pub fn balances() -> Vec<Value> {
    let ids = [SAVINGS, STREAMLINE, COIN_BAG, VAULT, VISA, BUSINESS];
    ids.iter()
        .zip([2_500_000i64, 312_345, 4_200, 1_000_000, -84_321, 99_999_999])
        .map(|(id, amount)| {
            json!({ "object": "balance", "account": id, "current": { "amount": amount, "currency": "nzd" },
                "available": { "amount": amount, "currency": "nzd" }, "currency": "nzd",
                "observed_at": "2026-12-18T21:00:00.000Z", "freshness": "fresh", "livemode": true })
        })
        .collect()
}

pub fn transaction(id: &str, account: &str, day: Date, amount: i64, currency: &str, what: &str, status: &str) -> Value {
    let post_date = (status == "posted").then(|| day.to_string());
    json!({ "id": id, "object": "transaction", "account": account, "status": status, "date": day.to_string(),
        "datetime": null, "post_date": post_date, "post_datetime": null, "value_date": null, "value_datetime": null,
        "description": what.to_uppercase(), "reference": null, "extended_description": null, "payer": null,
        "payee": null, "amount": { "amount": amount, "currency": currency },
        "direction": if amount < 0 { "debit" } else { "credit" }, "provider_category": null, "category": null,
        "merchant_name": what, "merchant_category_code": null, "livemode": true })
}

/// About two years of transactions up to 2026-12-18, and two pending on the last day.
pub fn transactions() -> Vec<Value> {
    let mut rows = Vec::new();
    let mut add = |account: &str, day: Date, amount: i64, currency: &str, what: &str| {
        let id = format!("txn_ak_{}_{}_{}", &account[5..], day.strftime("%Y%m%d"), rows.len());
        rows.push(transaction(&id, account, day, amount, currency, what, "posted"));
    };
    let mut month = jiff::civil::date(2025, 1, 1);
    let last = jiff::civil::date(2026, 12, 18);
    while month <= last {
        let on = |day: i8| jiff::civil::date(month.year(), month.month(), day);
        add(STREAMLINE, on(15), 520_000, "nzd", "Employer Ltd");
        add(STREAMLINE, on(3), -2_299, "nzd", "Streamflix");
        add(STREAMLINE, on(20), -60_000, "nzd", "Transfer to savings");
        for week in [2, 9, 16, 23] {
            if on(week) <= last {
                add(STREAMLINE, on(week), -15_000 - i64::from(week) * 37, "nzd", "Fresh Grocer");
            }
        }
        add(SAVINGS, on(20), 60_000, "nzd", "Transfer from everyday");
        add(SAVINGS, on(28), 1_234, "nzd", "Interest");
        add(VISA, on(5), -499, "usd", "Cloud Storage Inc");
        add(VISA, on(11), -8_450, "nzd", "Fuel Stop");
        add(VISA, on(25), 80_000, "nzd", "Payment received");
        if month.month() % 3 == 0 {
            add(COIN_BAG, on(10), 2_000, "nzd", "Round up");
        }
        add(BUSINESS, on(12), -1_000_000, "nzd", "Business supplier");
        month += 1.month();
    }
    rows.retain(|row| row["date"].as_str().unwrap() <= "2026-12-18");
    let today = jiff::civil::date(2026, 12, 18);
    rows.push(transaction("txn_ak_pending_cafe", STREAMLINE, today, -650, "nzd", "Corner Cafe", "pending"));
    rows.push(transaction("txn_ak_pending_fuel", VISA, today, -9_000, "nzd", "Fuel Stop", "pending"));
    rows
}
