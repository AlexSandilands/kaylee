//! `subscriptions`: payments that come back at a steady rhythm for about the same amount. Worked out from the posted
//! rows each time it is asked, so it is never out of date.
//!
//! Payments are grouped by payee (letters only, so dates and reference numbers in a description do not split a
//! group) and currency. A group is recurring when at least 80% of the gaps between its payments fit one cadence, and
//! at least 80% of its amounts are within 20% of their median. Weekly and fortnightly ones must be nearly the same
//! each time (80% within 2%): a varying amount every week is shopping, such as groceries or fuel, not a bill. Monthly
//! and rarer ones may vary, as a power bill does, and say so. Transfers between included accounts never count.

use std::collections::BTreeMap;

use jiff::{Span, civil::Date};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Answer, Ctx, included, into_map,
    summary::transfers,
    transactions::{Row, posted},
};
use crate::text::money;

/// How far back payments are read: two years and a bit, so a yearly one shows twice.
const LOOKBACK_DAYS: i64 = 800;

struct Cadence {
    name: &'static str,
    /// The gaps, in days, that fit it.
    gaps: std::ops::RangeInclusive<i32>,
    /// How far to the next one.
    step: fn() -> Span,
    /// The fewest payments that make it recurring.
    fewest: usize,
    per_year: i64,
    /// Days past the expected date before it counts as stopped.
    grace: i64,
}

const CADENCES: &[Cadence] = &[
    Cadence { name: "weekly", gaps: 5..=9, step: || Span::new().days(7), fewest: 4, per_year: 52, grace: 4 },
    Cadence { name: "fortnightly", gaps: 12..=16, step: || Span::new().days(14), fewest: 4, per_year: 26, grace: 5 },
    Cadence { name: "monthly", gaps: 26..=35, step: || Span::new().months(1), fewest: 3, per_year: 12, grace: 10 },
    Cadence { name: "quarterly", gaps: 80..=102, step: || Span::new().months(3), fewest: 3, per_year: 4, grace: 20 },
    Cadence { name: "yearly", gaps: 350..=380, step: || Span::new().years(1), fewest: 2, per_year: 1, grace: 30 },
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Subscriptions {
    /// Also those that seem to have stopped in the past year.
    #[serde(default)]
    include_stopped: bool,
}

/// The payee as a grouping key: lowercase letters and single spaces, at most four words.
fn key(payee: &str) -> String {
    let letters: String = payee.chars().map(|c| if c.is_alphabetic() { c.to_ascii_lowercase() } else { ' ' }).collect();
    letters.split_whitespace().take(4).collect::<Vec<_>>().join(" ")
}

fn median(values: &mut [i64]) -> i64 {
    values.sort_unstable();
    values[values.len() / 2]
}

/// Four out of five.
fn most(fit: usize, all: usize) -> bool {
    fit * 5 >= all * 4
}

/// What one group of payments says, if it is recurring. `since` is the first day read.
fn recurring(rows: &[&Row], today: Date, since: Date) -> Option<Value> {
    let gaps: Vec<i32> = rows.windows(2).map(|pair| (pair[1].date - pair[0].date).get_days()).collect();
    let mut sorted = gaps.clone();
    sorted.sort_unstable();
    let middle = *sorted.get(sorted.len() / 2)?;
    let cadence = CADENCES.iter().find(|cadence| cadence.gaps.contains(&middle))?;
    if rows.len() < cadence.fewest || !most(gaps.iter().filter(|gap| cadence.gaps.contains(gap)).count(), gaps.len()) {
        return None;
    }
    let mut sizes: Vec<i64> = rows.iter().map(|row| row.amount.saturating_neg()).collect();
    let middle_size = median(&mut sizes.clone());
    let near = sizes.iter().filter(|size| (**size - middle_size).abs().saturating_mul(5) <= middle_size).count();
    if middle_size <= 0 || !most(near, sizes.len()) {
        return None;
    }
    let fixed = most(
        sizes.iter().filter(|size| (**size - middle_size).abs().saturating_mul(50) <= middle_size).count(),
        sizes.len(),
    );
    if !fixed && cadence.per_year > 12 {
        return None;
    }
    let last = rows.last()?;
    let typical = median(&mut sizes.split_off(sizes.len().saturating_sub(3)));
    let next = last.date.checked_add((cadence.step)()).ok()?;
    let stopped = (today - next).get_days() as i64 > cadence.grace;
    let currency = &last.currency;
    let mut changes = Vec::new();
    let mut previous_amount = None;
    if let [.., before, _] = rows {
        let (then, now) = (before.amount.saturating_neg(), last.amount.saturating_neg());
        // More than 1% either way.
        if (now - then).saturating_mul(100).abs() > then {
            changes.push(if now > then { "price_rise" } else { "price_drop" });
            previous_amount = Some(money(then, currency));
        }
    }
    let first = rows[0].date;
    // A first payment within one cadence of the first day read may only be where the reading starts: older
    // payments are outside it, so it is not called new. Without that, every yearly one would be new for ever.
    let cut_off = (first - since).get_days() <= *cadence.gaps.end();
    if !cut_off && rows.len() <= cadence.fewest + 1 && (today - first).get_days() <= cadence.gaps.end() * 4 {
        changes.push("new");
    }
    Some(json!({
        "payee": last.payee(),
        "account": last.account,
        "cadence": cadence.name,
        "currency": currency,
        "typical_amount": money(typical, currency),
        "amount": if fixed { "fixed" } else { "varies" },
        "last_amount": money(last.amount.saturating_neg(), currency),
        "previous_amount": previous_amount,
        "annual_cost": money(typical.saturating_mul(cadence.per_year), currency),
        "first_date": first.to_string(),
        "last_date": last.date.to_string(),
        "next_expected": (!stopped).then(|| next.to_string()),
        "payments": rows.len(),
        "status": if stopped { "stopped" } else { "active" },
        "changes": changes,
        "_annual": typical.saturating_mul(cadence.per_year),
    }))
}

pub fn subscriptions(ctx: &Ctx, ask: Subscriptions) -> Answer {
    let today = ctx.today();
    let accounts = included(ctx.conn)?;
    let from = today.checked_sub(Span::new().days(LOOKBACK_DAYS)).expect("in range");
    let rows = posted(ctx.conn, &accounts, from, today)?;
    let transfers = transfers(&rows);
    let mut groups: BTreeMap<(String, String), Vec<&Row>> = BTreeMap::new();
    for row in rows.iter().filter(|row| row.amount < 0 && !transfers.contains(&row.id)) {
        let key = key(&row.payee());
        if !key.is_empty() {
            groups.entry((key, row.currency.clone())).or_default().push(row);
        }
    }
    let mut found: Vec<Value> = groups.values().filter_map(|rows| recurring(rows, today, from)).collect();
    // Stopped ones only if asked, and only those that stopped within the year.
    found.retain(|item| {
        item["status"] == "active"
            || (ask.include_stopped
                && item["last_date"]
                    .as_str()
                    .and_then(|day| day.parse::<Date>().ok())
                    .is_some_and(|last| (today - last).get_days() <= 365))
    });
    found.sort_by_key(|item| std::cmp::Reverse(item["_annual"].as_i64().unwrap_or(0)));
    let mut totals: BTreeMap<String, i64> = BTreeMap::new();
    for item in &mut found {
        let annual = item["_annual"].as_i64().unwrap_or(0);
        if item["status"] == "active" {
            let currency = item["currency"].as_str().unwrap_or_default().to_owned();
            *totals.entry(currency).or_default() += annual;
        }
        let name = accounts.iter().find(|account| item["account"] == account.id.as_str()).map(|a| a.name.clone());
        item["account_name"] = json!(name);
        item.as_object_mut().expect("an object").remove("_annual");
    }
    let totals: Vec<Value> = totals
        .iter()
        .map(|(currency, sum)| json!({ "currency": currency, "annual_cost": money(*sum, currency) }))
        .collect();
    Ok(into_map(json!({ "subscriptions": found, "annual_totals": totals, "since": from.to_string() })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(date: &str, amount: i64, payee: &str) -> Row {
        Row {
            id: format!("txn_{date}_{amount}"),
            account: "acct_A".into(),
            date: date.parse().unwrap(),
            amount,
            currency: "nzd".into(),
            description: None,
            merchant: Some(payee.into()),
            category: "uncategorised".into(),
        }
    }

    fn check(rows: &[Row], today: &str) -> Option<Value> {
        let today: Date = today.parse().unwrap();
        recurring(&rows.iter().collect::<Vec<_>>(), today, today - Span::new().days(LOOKBACK_DAYS))
    }

    #[test]
    fn a_monthly_payment_with_a_price_rise() {
        let rows = [
            row("2026-08-03", -2299, "Streamflix"),
            row("2026-09-03", -2299, "Streamflix"),
            row("2026-10-03", -2299, "Streamflix"),
            row("2026-11-03", -2299, "Streamflix"),
            row("2026-12-03", -2499, "Streamflix"),
        ];
        let found = check(&rows, "2026-12-19").unwrap();
        assert_eq!(found["cadence"], "monthly");
        assert_eq!(found["typical_amount"], "22.99");
        assert_eq!(found["annual_cost"], "275.88");
        assert_eq!(found["next_expected"], "2027-01-03");
        assert_eq!(found["changes"], json!(["price_rise"]));
        assert_eq!(found["previous_amount"], "22.99");
        assert_eq!(found["status"], "active");
    }

    #[test]
    fn a_new_one_and_a_stopped_one() {
        let new = [row("2026-10-19", -999, "Gym"), row("2026-11-19", -999, "Gym"), row("2026-12-19", -999, "Gym")];
        assert_eq!(check(&new, "2026-12-19").unwrap()["changes"], json!(["new"]));
        let stopped = [row("2026-01-05", -999, "Gym"), row("2026-02-05", -999, "Gym"), row("2026-03-05", -999, "Gym")];
        let found = check(&stopped, "2026-12-19").unwrap();
        assert_eq!(found["status"], "stopped");
        assert_eq!(found["next_expected"], Value::Null);
    }

    #[test]
    fn yearly_weekly_and_what_is_not_recurring() {
        let yearly = [row("2024-12-10", -12000, "Domain"), row("2025-12-10", -12000, "Domain")];
        assert_eq!(check(&yearly, "2026-01-01").unwrap()["cadence"], "yearly");
        // Paid for years: the first payment read is where the reading starts, so it is not new.
        let old = [
            row("2024-10-01", -12000, "Domain"),
            row("2025-10-01", -12000, "Domain"),
            row("2026-10-01", -12000, "Domain"),
        ];
        assert_eq!(check(&old, "2026-12-19").unwrap()["changes"], json!([]));
        let weekly: Vec<Row> = (0..6).map(|week| row(&format!("2026-11-{:02}", 1 + week * 5), -500, "x")).collect();
        assert!(check(&weekly, "2026-12-01").is_some());
        // Too few, amounts all over the place, and no steady rhythm.
        assert!(check(&[row("2026-10-01", -999, "a"), row("2026-11-01", -999, "a")], "2026-11-02").is_none());
        let wild = [row("2026-09-01", -1000, "a"), row("2026-10-01", -9000, "a"), row("2026-11-01", -300, "a")];
        assert!(check(&wild, "2026-11-02").is_none());
        let random = [row("2026-01-01", -999, "a"), row("2026-01-20", -999, "a"), row("2026-04-02", -999, "a")];
        assert!(check(&random, "2026-05-01").is_none());
    }

    #[test]
    fn payees_group_without_numbers() {
        assert_eq!(key("STREAMFLIX 0312 AUCKLAND NZ ref 9"), "streamflix auckland nz ref");
        assert_eq!(key("1234"), "");
    }

    fn payments(amounts: &[i64], days_apart: i32) -> Vec<Row> {
        let start = jiff::civil::date(2026, 1, 5);
        amounts
            .iter()
            .enumerate()
            .map(|(at, amount)| Row {
                id: format!("txn_{at}"),
                account: "acct_1".into(),
                date: start.checked_add(Span::new().days(days_apart * at as i32)).unwrap(),
                amount: -amount,
                currency: "nzd".into(),
                description: None,
                merchant: Some("Payee".into()),
                category: "uncategorised".into(),
            })
            .collect()
    }

    #[test]
    fn weekly_spending_that_varies_is_shopping_but_a_monthly_bill_may_vary() {
        let today = jiff::civil::date(2026, 3, 1);
        let since = jiff::civil::date(2024, 1, 1);
        let shop = payments(&[15_000, 15_400, 14_800, 15_900, 15_200, 15_600], 7);
        assert!(recurring(&shop.iter().collect::<Vec<_>>(), today, since).is_none());
        let plan = payments(&[1_299; 6], 7);
        let plan = recurring(&plan.iter().collect::<Vec<_>>(), today, since).unwrap();
        assert_eq!((plan["cadence"].as_str(), plan["amount"].as_str()), (Some("weekly"), Some("fixed")));
        let power = payments(&[18_000, 21_000, 19_500, 17_200], 30);
        let power = recurring(&power.iter().collect::<Vec<_>>(), jiff::civil::date(2026, 5, 1), since).unwrap();
        assert_eq!((power["cadence"].as_str(), power["amount"].as_str()), (Some("monthly"), Some("varies")));
    }
}
