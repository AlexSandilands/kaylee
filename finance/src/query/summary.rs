//! `summary`: what came in and went out over a period, per account and in all, spending by category and by payee,
//! and the same for the period just before it. Money moving between two included accounts (a transfer to savings,
//! paying the card) is a transfer, not spending: it stays in each account's own figures and is left out of the rest.
//! Currencies are never converted, so every sum is per currency.

use std::collections::{BTreeMap, HashMap, HashSet};

use jiff::{Span, civil::Date};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Answer, Ctx, Refused, chosen, included, into_map, range,
    transactions::{Row, posted},
};
use crate::text::money;

/// How far apart, in days, the two sides of one transfer may be posted.
const TRANSFER_DAYS: i32 = 3;
const MOST_CATEGORIES: usize = 25;
const MOST_PAYEES: usize = 10;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Summary {
    from: String,
    to: String,
    #[serde(default)]
    accounts: Vec<String>,
}

/// The ids of rows that are one side of a transfer: a debit in one account and a credit of the same amount and
/// currency in another, at most `TRANSFER_DAYS` apart. Each row pairs once, with the nearest date.
pub fn transfers(rows: &[Row]) -> HashSet<String> {
    let mut credits: HashMap<(i64, &str), Vec<usize>> = HashMap::new();
    for (index, row) in rows.iter().enumerate().filter(|(_, row)| row.amount > 0) {
        credits.entry((row.amount, row.currency.as_str())).or_default().push(index);
    }
    let mut paired = HashSet::new();
    for debit in rows.iter().filter(|row| row.amount < 0) {
        let Some(candidates) = credits.get_mut(&(debit.amount.saturating_neg(), debit.currency.as_str())) else {
            continue;
        };
        let best = candidates
            .iter()
            .enumerate()
            .filter(|(_, index)| rows[**index].account != debit.account)
            .map(|(at, index)| (at, (rows[*index].date - debit.date).get_days().abs()))
            .filter(|(_, apart)| *apart <= TRANSFER_DAYS)
            .min_by_key(|(_, apart)| *apart);
        if let Some((at, _)) = best {
            let credit = candidates.remove(at);
            paired.insert(debit.id.clone());
            paired.insert(rows[credit].id.clone());
        }
    }
    paired
}

#[derive(Default, Clone, Copy)]
struct Flow {
    money_in: i64,
    money_out: i64,
    count: usize,
}

impl Flow {
    fn add(&mut self, amount: i64) {
        if amount >= 0 {
            self.money_in = self.money_in.saturating_add(amount);
        } else {
            self.money_out = self.money_out.saturating_add(amount);
        }
        self.count += 1;
    }

    fn json(&self, currency: &str) -> Value {
        json!({
            "currency": currency,
            "in": money(self.money_in, currency),
            "out": money(self.money_out, currency),
            "net": money(self.money_in.saturating_add(self.money_out), currency),
            "count": self.count,
        })
    }
}

#[derive(Default)]
struct Period {
    accounts: BTreeMap<(String, String), Flow>,
    totals: BTreeMap<String, Flow>,
    /// Spending, as positive sums, by currency and then name.
    categories: BTreeMap<(String, String), (i64, usize)>,
    payees: BTreeMap<(String, String), (i64, usize)>,
    transfers: usize,
}

fn period(rows: &[Row], transfers: &HashSet<String>, accounts: &HashSet<&str>, from: Date, to: Date) -> Period {
    let mut sums = Period::default();
    for row in rows.iter().filter(|row| row.date >= from && row.date <= to && accounts.contains(row.account.as_str())) {
        sums.accounts.entry((row.account.clone(), row.currency.clone())).or_default().add(row.amount);
        if transfers.contains(&row.id) {
            sums.transfers += 1;
            continue;
        }
        sums.totals.entry(row.currency.clone()).or_default().add(row.amount);
        if row.amount < 0 {
            let spent = row.amount.saturating_neg();
            for (map, name) in [(&mut sums.categories, row.category.clone()), (&mut sums.payees, row.payee())] {
                let entry = map.entry((row.currency.clone(), name)).or_default();
                entry.0 = entry.0.saturating_add(spent);
                entry.1 += 1;
            }
        }
    }
    sums
}

fn spent(sums: &Period, currency: &str) -> i64 {
    sums.totals.get(currency).map_or(0, |flow| flow.money_out.saturating_neg())
}

pub fn summary(ctx: &Ctx, ask: Summary) -> Answer {
    let (from, to) = range(&ask.from, &ask.to)?;
    let chosen = chosen(ctx.conn, &ask.accounts)?;
    let names: HashSet<&str> = chosen.iter().map(|account| account.id.as_str()).collect();
    let days = (to - from).get_days();
    // Dates at the ends of the calendar are refused, not a panic.
    let out = |_| Refused("a date is out of range".into());
    let previous_to = from.yesterday().map_err(out)?;
    let previous_from = previous_to.checked_sub(Span::new().days(days)).map_err(out)?;
    // Every included account, and a few days either side, to find both sides of each transfer.
    let margin = Span::new().days(TRANSFER_DAYS);
    let rows = posted(
        ctx.conn,
        &included(ctx.conn)?,
        previous_from.checked_sub(margin).map_err(out)?,
        to.checked_add(margin).map_err(out)?,
    )?;
    let transfers = transfers(&rows);
    let now = period(&rows, &transfers, &names, from, to);
    let before = period(&rows, &transfers, &names, previous_from, previous_to);

    let accounts: Vec<Value> = now
        .accounts
        .iter()
        .map(|((id, currency), flow)| {
            let mut value = flow.json(currency);
            let account = chosen.iter().find(|account| account.id == *id).expect("a chosen account");
            value["id"] = json!(id);
            value["name"] = json!(account.name);
            value["role"] = json!(account.role);
            value
        })
        .collect();
    let currencies: Vec<&String> =
        now.totals.keys().chain(before.totals.keys()).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
    let spending: Vec<Value> = currencies
        .iter()
        .map(|currency| {
            let (this, last) = (spent(&now, currency), spent(&before, currency));
            json!({
                "currency": currency,
                "spent": money(this, currency),
                "previous": money(last, currency),
                "change": money(this.saturating_sub(last), currency),
            })
        })
        .collect();
    let ranked = |map: &BTreeMap<(String, String), (i64, usize)>, most: usize, key: &str| {
        let mut list: Vec<_> = map.iter().collect();
        list.sort_by(|a, b| b.1.0.cmp(&a.1.0).then_with(|| a.0.cmp(b.0)));
        list.into_iter()
            .take(most)
            .map(|((currency, name), (sum, count))| {
                let mut value = json!({ "currency": currency, "spent": money(*sum, currency), "count": count });
                value[key] = json!(name);
                if key == "category" {
                    let last = before.categories.get(&(currency.clone(), name.clone())).map_or(0, |entry| entry.0);
                    value["previous"] = json!(money(last, currency));
                }
                value
            })
            .collect::<Vec<_>>()
    };

    Ok(into_map(json!({
        "from": from.to_string(),
        "to": to.to_string(),
        "previous_period": { "from": previous_from.to_string(), "to": previous_to.to_string() },
        "accounts": accounts,
        "totals": now.totals.iter().map(|(currency, flow)| flow.json(currency)).collect::<Vec<_>>(),
        "previous_totals": before.totals.iter().map(|(currency, flow)| flow.json(currency)).collect::<Vec<_>>(),
        "spending": spending,
        "categories": ranked(&now.categories, MOST_CATEGORIES, "category"),
        "top_payees": ranked(&now.payees, MOST_PAYEES, "payee"),
        "transfers_left_out": now.transfers,
    })))
}
