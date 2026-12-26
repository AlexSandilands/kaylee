//! The three pages. Each draws only from `query::answer`, the fixed questions Kaylee's tools ask too, so the dashboard
//! and the tools always agree and nothing here reads a table itself.
//!
//! The overview answers, from the top: am I OK and can I trust this (today, and the data's age); what costs money if
//! missed (cards); where the money is (accounts, then investments); where it goes (cash flow, categories,
//! subscriptions).

use std::{collections::HashMap, fmt::Write};

use jiff::{ToSpan, civil::Date};
use serde_json::{Map, Value, json};

use super::{
    charts::{self, Month, Share},
    html::{self, Tab, amount, day, esc, minor, moment, signed_amount, status},
};
use crate::query::{self, Ctx, Refused};

const HOME: &str = "nzd";
/// The transactions on one page of the search.
const PAGE: usize = 100;
const CATEGORIES: usize = 8;
/// The newest trades and cash movements shown for an account.
const TRADES: usize = 10;

type Drawn = Result<String, Refused>;

fn ask(ctx: &Ctx, question: Value) -> Result<Map<String, Value>, Refused> {
    query::answer(ctx, &question)
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

/// An amount field of an answer, in minor units, if it is there and in that currency.
fn money(value: &Value, key: &str, currency: &str) -> Option<i64> {
    value[key].as_str().and_then(|amount| minor(amount, currency))
}

/// A price, which can have more digits than an amount.
fn price(value: &Value, key: &str, currency: &str) -> Option<String> {
    let shown = value[key].as_str()?;
    Some(match minor(shown, currency) {
        Some(price) => amount(price, currency),
        None => format!("<span class=\"amt\">{}</span>", esc(&html::show_exact(shown, currency))),
    })
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// The totals of a summary in the home currency: in, out (as a size) and net.
fn home_totals(summary: &Map<String, Value>) -> (i64, i64) {
    list(&summary["totals"]).iter().find(|total| total["currency"] == HOME).map_or((0, 0), |total| {
        (money(total, "in", HOME).unwrap_or(0), money(total, "out", HOME).unwrap_or(0).saturating_neg())
    })
}

fn first_of_month(date: Date) -> Date {
    date.first_of_month()
}

fn role_name(role: &str) -> &str {
    match role {
        "everyday" => "Everyday",
        "savings" => "Savings",
        "card" => "Card",
        "brokerage" => "Investments",
        _ => "Account",
    }
}

fn section(id: &str, title: &str, body: &str) -> String {
    format!(
        "<section class=\"card\" aria-labelledby=\"{id}\">\n<h2 id=\"{id}\">{}</h2>\n{body}</section>\n",
        esc(title)
    )
}

pub fn overview(ctx: &Ctx) -> Drawn {
    let today = ctx.today();
    let accounts = ask(ctx, json!({ "query": "accounts" }))?;
    let as_of = accounts["as_of"].as_str().map(str::to_owned);
    let stale = accounts["stale"].as_bool().unwrap_or(true);
    let month_start = first_of_month(today);
    let this_month = ask(ctx, json!({ "query": "summary", "from": month_start.to_string(), "to": today.to_string() }))?;
    let health = ask(ctx, json!({ "query": "health" }))?;

    let mut body = String::new();
    let problems = list(&health["problems"]).len();
    if problems > 0 {
        let words = if problems == 1 { "1 problem".to_owned() } else { format!("{problems} problems") };
        let _ =
            writeln!(body, "<p class=\"notice\">{} <a href=\"/health\">See Health</a></p>", status("warning", &words));
    }
    body.push_str(&today_section(&accounts, &this_month));
    body.push_str(&section("cards", "Cards", &cards(ctx, today)?));
    body.push_str(&section("accounts", "Accounts", &accounts_list(ctx, &accounts, today)?));
    if list(&accounts["accounts"]).iter().any(|account| account["role"] == "brokerage") {
        body.push_str(&section("investments", "Investments", &investments(ctx, today)?));
    }
    body.push_str(&section("cash-flow", "Cash flow", &cash_flow(ctx, today)?));
    body.push_str(&section("categories", "Spending by category", &categories(ctx, &this_month, today)?));
    body.push_str(&section("subscriptions", "Subscriptions and bills", &subscriptions(ctx, today)?));
    Ok(html::page("Overview", Tab::Overview, as_of.as_deref(), stale, ctx.now, &body))
}

/// Cash less what is owed on cards, in the home currency, and how this month is going.
fn today_section(accounts: &Map<String, Value>, this_month: &Map<String, Value>) -> String {
    let (mut cash, mut owed, mut elsewhere) = (0i64, 0i64, false);
    for account in list(&accounts["accounts"]) {
        let balance = &account["balance"];
        if balance.is_null() {
            continue;
        }
        if balance["currency"] != HOME {
            elsewhere = true;
            continue;
        }
        let current = money(balance, "current", HOME).unwrap_or(0);
        match text(account, "role") {
            "everyday" | "savings" => cash += current,
            "card" => owed += current,
            _ => {}
        }
    }
    let (money_in, money_out) = home_totals(this_month);
    let mut tiles = format!(
        "<div class=\"hero\"><div class=\"label\">Cash less card balances</div>\
         <div class=\"figure\">{}</div></div>\n<div class=\"tiles\">\
         <div class=\"tile\"><div class=\"label\">Cash</div><div class=\"value\">{}</div>\
         <div class=\"sub\">Everyday and savings</div></div>\
         <div class=\"tile\"><div class=\"label\">Card balances</div><div class=\"value\">{}</div></div>\
         <div class=\"tile\"><div class=\"label\">This month so far</div><div class=\"value\">{}</div>\
         <div class=\"sub\">{} in, {} out, transfers left out</div></div></div>\n",
        amount(cash + owed, HOME),
        amount(cash, HOME),
        amount(owed, HOME),
        signed_amount(money_in - money_out, HOME),
        amount(money_in, HOME),
        amount(money_out, HOME),
    );
    if elsewhere {
        tiles.push_str("<p class=\"note\">Accounts in other currencies are not in these totals.</p>\n");
    }
    section("today", "Today", &tiles)
}

fn cards(ctx: &Ctx, today: Date) -> Drawn {
    let answer = ask(ctx, json!({ "query": "cards" }))?;
    let cards = list(&answer["cards"]);
    if cards.is_empty() {
        return Ok("<p class=\"note\">No card is synced.</p>\n".into());
    }
    let mut out = String::from("<div class=\"cards\">\n");
    for card in cards {
        let currency = text(card, "currency");
        let mut facts = String::new();
        let mut row = |name: &str, value: String| {
            let _ = write!(facts, "<dt>{}</dt><dd>{value}</dd>", esc(name));
        };
        if let Some(balance) = money(card, "balance", currency) {
            row("Balance", amount(balance, currency));
        }
        if let Some(available) = money(card, "available_credit", currency) {
            row("Available credit", amount(available, currency));
        }
        let mut signs = Vec::new();
        if let Some(due) = card["due_date"].as_str().and_then(html::parse_day) {
            let days = card["days_until_due"].as_i64().unwrap_or(0);
            let when = match days {
                0 => "today".to_owned(),
                1 => "tomorrow".to_owned(),
                _ => format!("in {days} days"),
            };
            row("Next due", format!("{} ({})", esc(&day(due, today)), esc(&when)));
            if days <= 3 {
                signs.push(status("warning", &format!("Due {when}")));
            }
        }
        let statement = &card["statement"];
        let mut owing = None;
        if !statement.is_null() {
            let estimate = money(statement, "estimated_balance", currency).unwrap_or(0);
            let paid = money(statement, "paid_since", currency).unwrap_or(0);
            owing = Some((estimate.saturating_neg() - paid).max(0));
            let closed = statement["closed_on"].as_str().and_then(html::parse_day);
            row(
                "Last statement",
                format!(
                    "{} <span class=\"muted\">estimated, closed {}</span>",
                    amount(estimate, currency),
                    esc(&closed.map_or("on an unknown day".into(), |closed| day(closed, today)))
                ),
            );
            row("Paid since", amount(paid, currency));
        }
        let payer = &card["pays_from"];
        if !payer.is_null() {
            let payer_currency = text(payer, "currency");
            let available = money(payer, "available", payer_currency);
            row(
                "Paid from",
                format!(
                    "{}{}",
                    esc(text(payer, "name")),
                    available.map_or(String::new(), |available| format!(
                        ", {} available",
                        amount(available, payer_currency)
                    ))
                ),
            );
            let name = text(payer, "name");
            match cover(owing, available, payer_currency == currency) {
                Some(Cover::Short) => {
                    signs.push(status("critical", &format!("{name} may be short for this statement")))
                }
                Some(Cover::Enough) => signs.push(status("good", &format!("Enough in {name} for this statement"))),
                None => {}
            }
        }
        let notes: String = list(&card["notes"])
            .iter()
            .filter_map(Value::as_str)
            .map(|note| format!("<li>{}</li>", esc(note)))
            .collect();
        let _ = writeln!(
            out,
            "<article class=\"item\"><h3>{}</h3>{}<dl>{facts}</dl>{}</article>",
            esc(text(card, "name")),
            if signs.is_empty() { String::new() } else { format!("<p class=\"signs\">{}</p>", signs.join(" ")) },
            if notes.is_empty() { String::new() } else { format!("<ul class=\"notes\">{notes}</ul>") }
        );
    }
    out.push_str("</div>\n");
    Ok(out)
}

#[derive(Debug, PartialEq)]
enum Cover {
    Enough,
    Short,
}

/// Whether the paying account holds what the last statement still owes. Only in one currency: amounts in two
/// cannot be compared, so then nothing is claimed either way.
fn cover(owing: Option<i64>, available: Option<i64>, same_currency: bool) -> Option<Cover> {
    match (owing, available) {
        (Some(owing), Some(available)) if same_currency && owing > 0 => {
            Some(if owing > available { Cover::Short } else { Cover::Enough })
        }
        _ => None,
    }
}

fn accounts_list(ctx: &Ctx, accounts: &Map<String, Value>, today: Date) -> Drawn {
    const DAYS: i64 = 90;
    let from = today.checked_sub((DAYS - 1).days()).map_err(|_| Refused("a date out of range".into()))?;
    let history = ask(ctx, json!({ "query": "balances", "from": from.to_string(), "to": today.to_string() }))?;
    let mut out = String::from("<ul class=\"accounts\">\n");
    // A brokerage has no balance: it is under Investments.
    for account in list(&accounts["accounts"]).iter().filter(|account| account["role"] != "brokerage") {
        let balance = &account["balance"];
        let currency = balance["currency"].as_str().unwrap_or(text(account, "currency"));
        let current = money(balance, "current", currency);
        let available = money(balance, "available", currency).filter(|available| Some(*available) != current);
        let days = list(&history["accounts"])
            .iter()
            .find(|other| other["id"] == account["id"])
            .map(|other| list(&other["days"]))
            .unwrap_or_default();
        let points: Vec<(i64, i64)> = days
            .iter()
            .filter(|point| point["currency"] == currency)
            .filter_map(|point| {
                let date = point["date"].as_str().and_then(html::parse_day)?;
                Some(((date - from).get_days() as i64, money(point, "current", currency)?))
            })
            .collect();
        let _ = writeln!(
            out,
            "<li><div class=\"who\"><span class=\"name\">{}</span><span class=\"muted\">{}{}</span></div>\
             <div class=\"spark-box\">{}</div><div class=\"num\">{}{}</div></li>",
            esc(text(account, "name")),
            role_name(text(account, "role")),
            balance["observed_at"].as_str().map_or(String::new(), |at| format!(", seen {}", esc(&moment(at)))),
            charts::sparkline(&points, DAYS - 1, currency, "Balance"),
            current.map_or("<span class=\"muted\">No balance yet</span>".into(), |current| amount(current, currency)),
            available.map_or(String::new(), |available| format!(
                "<div class=\"muted\">{} available</div>",
                amount(available, currency)
            )),
        );
    }
    out.push_str("</ul>\n");
    Ok(out)
}

/// Each brokerage account: what it is worth and has gained, per currency, its value over 90 days, what it holds,
/// and its recent trades. One read from IBKR also has its whole value, its cash, and its dividends and fees.
fn investments(ctx: &Ctx, today: Date) -> Drawn {
    const DAYS: i64 = 90;
    let from = today.checked_sub((DAYS - 1).days()).map_err(|_| Refused("a date out of range".into()))?;
    let answer = ask(ctx, json!({ "query": "holdings", "from": from.to_string(), "to": today.to_string() }))?;
    let mut out = String::from(
        "<p class=\"note\">Read once a day. Each currency apart; only an account's whole value is converted, by the \
         broker. A gain is against the average price paid.</p>\n",
    );
    for account in list(&answer["accounts"]) {
        let _ = writeln!(
            out,
            "<article class=\"holdings\"><h3>{}</h3><p class=\"muted\">{}</p>",
            esc(text(account, "name")),
            account["day"]
                .as_str()
                .and_then(html::parse_day)
                .map_or("Nothing read yet".into(), |seen| format!("As of {}", esc(&day(seen, today)))),
        );
        // The day of something else in the account, when that is not the day of the holdings.
        let own_day = |seen: &Value| {
            let seen = seen.as_str().filter(|seen| account["day"].as_str() != Some(*seen));
            seen.and_then(html::parse_day).map_or(String::new(), |seen| format!(", {}", day(seen, today)))
        };
        let totals = list(&account["totals"]);
        let values = list(&account["account_value"]);
        if !totals.is_empty() || !values.is_empty() {
            out.push_str("<div class=\"tiles\">");
            if let Some(newest) = values.last() {
                let currency = text(newest, "currency");
                let seen = own_day(&newest["date"]);
                let points: Vec<(i64, i64)> = values
                    .iter()
                    .filter(|point| point["currency"] == currency)
                    .filter_map(|point| {
                        let date = point["date"].as_str().and_then(html::parse_day)?;
                        Some(((date - from).get_days() as i64, money(point, "value", currency)?))
                    })
                    .collect();
                let _ = write!(
                    out,
                    "<div class=\"tile\"><div class=\"label\">Whole account, in {}</div><div class=\"value\">{}</div>\
                     <div class=\"sub\">Holdings and cash{}</div>{}</div>",
                    esc(&currency.to_uppercase()),
                    amount(money(newest, "value", currency).unwrap_or(0), currency),
                    esc(&seen),
                    charts::sparkline(&points, DAYS - 1, currency, "Value"),
                );
            }
            for total in totals {
                let currency = text(total, "currency");
                // A day that lacks the value of a holding would be a fall that never was.
                let points: Vec<(i64, i64)> = list(&account["history"])
                    .iter()
                    .filter(|point| point["currency"] == currency && point["holdings_without_value"] == 0)
                    .filter_map(|point| {
                        let date = point["date"].as_str().and_then(html::parse_day)?;
                        Some(((date - from).get_days() as i64, money(point, "market_value", currency)?))
                    })
                    .collect();
                let _ = write!(
                    out,
                    "<div class=\"tile\"><div class=\"label\">Worth, in {}</div><div class=\"value\">{}</div>\
                     {}<div class=\"sub\">{}</div>{}{}</div>",
                    esc(&currency.to_uppercase()),
                    money(total, "market_value", currency).map_or("Not known".into(), |value| amount(value, currency)),
                    left_out(&total["holdings_without_value"], "value"),
                    money(total, "unrealized_pnl", currency).map_or("Gain not known".into(), |gain| format!(
                        "{} unrealized",
                        signed_amount(gain, currency)
                    )),
                    left_out(&total["holdings_without_pnl"], "gain"),
                    // Its last point is called the value now, which is not known in full.
                    if total["holdings_without_value"] == 0 {
                        charts::sparkline(&points, DAYS - 1, currency, "Value")
                    } else {
                        String::new()
                    },
                );
            }
            out.push_str("</div>\n");
        }
        let holdings = list(&account["holdings"]);
        if holdings.is_empty() && !account["day"].is_null() {
            out.push_str("<p class=\"note\">It held nothing.</p>\n");
        }
        if !holdings.is_empty() {
            out.push_str(
                "<div class=\"scroll\"><table class=\"rows\"><thead><tr><th scope=\"col\">Holding</th>\
                 <th scope=\"col\" class=\"num\">Value</th></tr></thead><tbody>\n",
            );
            for holding in holdings {
                let currency = holding["value_currency"].as_str().unwrap_or(text(holding, "currency"));
                let price =
                    price(holding, "current_price", currency).map_or(String::new(), |price| format!(" at {price}"));
                let name = holding["name"].as_str().map_or(String::new(), |name| format!(", {}", esc(name)));
                let _ = writeln!(
                    out,
                    "<tr><th scope=\"row\">{}<div class=\"muted\">{}{price}{name}</div></th><td class=\"num\">{}{}\
                     </td></tr>",
                    esc(text(holding, "symbol")),
                    esc(text(holding, "quantity")),
                    money(holding, "market_value", currency)
                        .map_or("<span class=\"muted\">Value not known</span>".into(), |value| amount(value, currency)),
                    money(holding, "unrealized_pnl", currency).map_or(
                        "<div class=\"muted\">Gain not known</div>".into(),
                        |gain| format!("<div class=\"muted\">{}</div>", signed_amount(gain, currency))
                    ),
                );
            }
            out.push_str("</tbody></table></div>\n");
        }
        let cash = list(&account["cash"]);
        if !cash.is_empty() {
            let rows: String = cash
                .iter()
                .map(|cash| {
                    let currency = text(cash, "currency");
                    format!(
                        "<tr><th scope=\"row\">{}</th><td class=\"num\">{}</td></tr>\n",
                        esc(&currency.to_uppercase()),
                        amount(money(cash, "amount", currency).unwrap_or(0), currency),
                    )
                })
                .collect();
            let _ = writeln!(
                out,
                "<div class=\"scroll\"><table class=\"rows\"><thead><tr><th scope=\"col\">Cash{}</th>\
                 <th scope=\"col\" class=\"num\">Amount</th></tr></thead><tbody>\n{rows}</tbody></table></div>",
                esc(&own_day(&account["cash_day"])),
            );
        }
        let trades = list(&account["trades"]);
        if !trades.is_empty() {
            let rows: String = trades.iter().take(TRADES).map(|trade| trade_row(trade, today)).collect();
            out.push_str(&recent("Recent trades", trades.len(), account["more_trades"] == true, &rows));
        }
        let movements = list(&account["cash_movements"]);
        if !movements.is_empty() {
            let rows: String = movements.iter().take(TRADES).map(|movement| movement_row(movement, today)).collect();
            out.push_str(&recent(
                "Dividends, fees and deposits",
                movements.len(),
                account["more_cash_movements"] == true,
                &rows,
            ));
        }
        out.push_str("</article>\n");
    }
    Ok(out)
}

/// A warning under a total that lacks some holdings, as the broker did not give their value or gain.
fn left_out(holdings: &Value, what: &str) -> String {
    match holdings.as_u64().unwrap_or(0) {
        0 => String::new(),
        1 => format!("<div class=\"sub\">{}</div>", status("warning", &format!("1 holding has no known {what}"))),
        some => {
            format!("<div class=\"sub\">{}</div>", status("warning", &format!("{some} holdings have no known {what}")))
        }
    }
}

/// The newest rows of a list, folded away. `more` says that the answer left some out, so its count is not all.
fn recent(title: &str, there: usize, more: bool, rows: &str) -> String {
    let plus = if more { "+" } else { "" };
    format!(
        "<details><summary>{} ({}{})</summary><div class=\"scroll\"><table class=\"rows\">\
         <tbody>{rows}</tbody></table></div></details>\n",
        esc(title),
        there.min(TRADES),
        if there > TRADES { format!(" of {there}{plus} in 90 days") } else { String::new() },
    )
}

/// The broker writes amounts into the description, such as a dividend per share, so it is hidden with them.
fn movement_row(movement: &Value, today: Date) -> String {
    let currency = text(movement, "currency");
    let symbol = movement["symbol"].as_str().map_or(String::new(), |symbol| format!(" {}", esc(symbol)));
    format!(
        "<tr><td class=\"date\">{}</td><th scope=\"row\">{}{symbol}<div class=\"muted amt\">{}</div></th>\
         <td class=\"num\">{}</td></tr>\n",
        movement["date"].as_str().and_then(html::parse_day).map_or(String::new(), |date| esc(&day(date, today))),
        esc(text(movement, "type")),
        esc(text(movement, "description")),
        money(movement, "amount", currency).map_or(String::new(), |moved| signed_amount(moved, currency)),
    )
}

/// The quantity of a currency conversion is an amount of money, so every trade's is hidden with the amounts.
fn trade_row(trade: &Value, today: Date) -> String {
    let price_currency = text(trade, "price_currency");
    let total_currency = text(trade, "total_currency");
    let fees_currency = text(trade, "fees_currency");
    let fees = money(trade, "fees", fees_currency)
        .filter(|fees| *fees != 0)
        .map_or(String::new(), |fees| format!(", fees {}", amount(fees.saturating_abs(), fees_currency)));
    format!(
        "<tr><td class=\"date\">{}</td><th scope=\"row\">{} {}<div class=\"muted\"><span class=\"amt\">{}</span>{}{fees}</div></th>\
         <td class=\"num\">{}</td></tr>\n",
        trade["date"].as_str().and_then(html::parse_day).map_or(String::new(), |date| esc(&day(date, today))),
        esc(&cadence(text(trade, "type"))),
        esc(text(trade, "symbol")),
        esc(text(trade, "quantity")),
        price(trade, "price", price_currency).map_or(String::new(), |price| format!(" at {price}")),
        money(trade, "total_amount", total_currency)
            .map_or(String::new(), |total| signed_amount(total, total_currency)),
    )
}

/// Twelve months of money in and out, this one so far, with transfers between the owner's accounts left out.
fn cash_flow(ctx: &Ctx, today: Date) -> Drawn {
    let mut months = Vec::new();
    for back in (0..12).rev() {
        let start =
            first_of_month(today).checked_sub(back.months()).map_err(|_| Refused("a date out of range".into()))?;
        let end = if back == 0 { today } else { start.last_of_month() };
        let summary = ask(ctx, json!({ "query": "summary", "from": start.to_string(), "to": end.to_string() }))?;
        let (money_in, money_out) = home_totals(&summary);
        let mut name = start.strftime("%B %Y").to_string();
        if back == 0 {
            name.push_str(", so far");
        }
        months.push(Month { label: start.strftime("%b").to_string(), name, money_in, money_out });
    }
    Ok(format!(
        "<p class=\"note\">In New Zealand dollars. Transfers between your own accounts are left out.</p>\n{}",
        charts::cash_flow(&months, HOME)
    ))
}

fn categories(ctx: &Ctx, this_month: &Map<String, Value>, today: Date) -> Drawn {
    let start = first_of_month(today);
    let before = start.checked_sub(3.months()).map_err(|_| Refused("a date out of range".into()))?;
    let last = start.yesterday().map_err(|_| Refused("a date out of range".into()))?;
    let earlier = ask(ctx, json!({ "query": "summary", "from": before.to_string(), "to": last.to_string() }))?;
    let average = |name: &str| {
        list(&earlier["categories"])
            .iter()
            .find(|category| category["currency"] == HOME && category["category"] == name)
            .and_then(|category| money(category, "spent", HOME))
            .map_or(0, |sum| sum / 3)
    };
    let rows: Vec<Share> = list(&this_month["categories"])
        .iter()
        .filter(|category| category["currency"] == HOME)
        .take(CATEGORIES)
        .map(|category| {
            let name = text(category, "category").to_owned();
            Share { now: money(category, "spent", HOME).unwrap_or(0), average: average(&name), name }
        })
        .collect();
    if rows.is_empty() {
        return Ok("<p class=\"note\">Nothing spent this month yet.</p>\n".into());
    }
    let now_words = format!("So far in {}", today.strftime("%B"));
    let average_words = format!("A month on average, {} to {}", before.strftime("%B"), last.strftime("%B"));
    Ok(charts::spending(&rows, HOME, &now_words, &average_words))
}

fn subscriptions(ctx: &Ctx, today: Date) -> Drawn {
    let answer = ask(ctx, json!({ "query": "subscriptions", "include_stopped": true }))?;
    let found = list(&answer["subscriptions"]);
    if found.is_empty() {
        return Ok("<p class=\"note\">No payments that recur were found.</p>\n".into());
    }
    let mut out = String::from(
        "<p class=\"note\">Found from the transactions, so these are estimates.</p>\n<div class=\"scroll\"><table>\
         <thead><tr><th scope=\"col\">Payee</th><th scope=\"col\" class=\"num\">Typical</th>\
         <th scope=\"col\">Next</th><th scope=\"col\" class=\"num\">A year</th></tr></thead><tbody>\n",
    );
    let mut stopped = Vec::new();
    for item in found {
        if item["status"] == "stopped" {
            stopped.push(item);
            continue;
        }
        out.push_str(&subscription_row(item, today));
    }
    out.push_str("</tbody></table></div>\n");
    let totals: Vec<String> = list(&answer["annual_totals"])
        .iter()
        .filter_map(|total| {
            let currency = text(total, "currency");
            Some(amount(money(total, "annual_cost", currency)?, currency))
        })
        .collect();
    if !totals.is_empty() {
        let _ = writeln!(out, "<p class=\"total\">About {} a year, for those still going.</p>", totals.join(" and "));
    }
    if !stopped.is_empty() {
        let rows: String = stopped.iter().map(|item| subscription_row(item, today)).collect();
        let _ = writeln!(
            out,
            "<details><summary>Stopped in the past year ({})</summary><div class=\"scroll\"><table><tbody>{rows}\
             </tbody></table></div></details>",
            stopped.len()
        );
    }
    Ok(out)
}

fn subscription_row(item: &Value, today: Date) -> String {
    let currency = text(item, "currency");
    let changes: Vec<String> = list(&item["changes"])
        .iter()
        .filter_map(Value::as_str)
        .map(|change| match change {
            "price_rise" => status("warning", "Price rise"),
            "price_drop" => status("good", "Price drop"),
            "new" => "<span class=\"badge\">New</span>".into(),
            _ => String::new(),
        })
        .collect();
    let next = match item["next_expected"].as_str().and_then(html::parse_day) {
        Some(next) => esc(&day(next, today)),
        None => item["last_date"]
            .as_str()
            .and_then(html::parse_day)
            .map_or(String::new(), |last| format!("Stopped, last {}", esc(&day(last, today)))),
    };
    format!(
        "<tr><th scope=\"row\">{}<div class=\"muted\">{}{}, {}</div>{}</th><td class=\"num\">{}</td>\
         <td class=\"date\">{next}</td><td class=\"num\">{}</td></tr>\n",
        esc(text(item, "payee")),
        esc(&cadence(text(item, "cadence"))),
        if item["amount"] == "varies" { ", amount varies" } else { "" },
        esc(text(item, "account_name")),
        changes.join(" "),
        money(item, "typical_amount", currency).map_or(String::new(), |typical| amount(typical, currency)),
        money(item, "annual_cost", currency).map_or(String::new(), |cost| amount(cost, currency)),
    )
}

fn cadence(name: &str) -> String {
    let mut words = name.to_owned();
    if let Some(first) = words.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    words
}

/// The search: every filter is a GET parameter, checked by the read service as the tool's are.
pub fn transactions(ctx: &Ctx, filters: &HashMap<String, String>) -> Drawn {
    let today = ctx.today();
    let accounts = ask(ctx, json!({ "query": "accounts" }))?;
    let given = |key: &str| filters.get(key).map(|value| value.trim()).filter(|value| !value.is_empty());
    let default_from = today.checked_sub(29.days()).unwrap_or(today).to_string();
    let from = given("from").map_or(default_from, str::to_owned);
    let to = given("to").map_or(today.to_string(), str::to_owned);
    let mut question = json!({ "query": "transactions", "from": from, "to": to, "limit": PAGE });
    if let Some(account) = given("account") {
        question["accounts"] = json!([account]);
    }
    for (param, key) in [("text", "text"), ("min", "min_amount"), ("max", "max_amount"), ("cursor", "cursor")] {
        if let Some(value) = given(param) {
            question[key] = json!(value);
        }
    }
    if let Some(direction) = given("direction").filter(|direction| matches!(*direction, "in" | "out")) {
        question["direction"] = json!(direction);
    }
    let pending = given("pending").is_some();
    if pending {
        question["include_pending"] = json!(true);
    }

    let mut body = filter_form(&accounts, filters, &from, &to, pending);
    match ask(ctx, question) {
        Err(Refused(why)) => {
            let _ = writeln!(body, "<p class=\"notice\">{}</p>", status("warning", &format!("Not searched: {why}")));
        }
        Ok(answer) => {
            let pending_rows = list(&answer["pending"]);
            if !pending_rows.is_empty() {
                body.push_str(&section("pending", "Pending", &rows_table(pending_rows, today)));
            }
            let rows = list(&answer["transactions"]);
            let mut found = if rows.is_empty() {
                "<p class=\"note\">Nothing matches.</p>\n".to_owned()
            } else {
                rows_table(rows, today)
            };
            if let Some(cursor) = answer["next_cursor"].as_str() {
                let mut next = url::form_urlencoded::Serializer::new(String::new());
                let mut keys: Vec<_> = filters.keys().filter(|key| key.as_str() != "cursor").collect();
                keys.sort();
                for key in keys {
                    if ["from", "to", "account", "text", "min", "max", "direction", "pending"].contains(&key.as_str()) {
                        next.append_pair(key, &filters[key]);
                    }
                }
                next.append_pair("cursor", cursor);
                let _ = writeln!(
                    found,
                    "<p><a class=\"more\" href=\"/transactions?{}\">Older</a></p>",
                    esc(&next.finish())
                );
            }
            body.push_str(&section("found", "Transactions", &found));
        }
    }
    Ok(html::page(
        "Transactions",
        Tab::Transactions,
        accounts["as_of"].as_str(),
        accounts["stale"].as_bool().unwrap_or(true),
        ctx.now,
        &body,
    ))
}

fn filter_form(
    accounts: &Map<String, Value>,
    filters: &HashMap<String, String>,
    from: &str,
    to: &str,
    pending: bool,
) -> String {
    let value = |key: &str| esc(filters.get(key).map(String::as_str).unwrap_or_default());
    let chosen = filters.get("account").map(String::as_str).unwrap_or_default();
    let mut options = String::from("<option value=\"\">All accounts</option>");
    // A brokerage has trades, not transactions.
    for account in list(&accounts["accounts"]).iter().filter(|account| account["role"] != "brokerage") {
        let id = text(account, "id");
        let selected = if id == chosen { " selected" } else { "" };
        let _ = write!(options, "<option value=\"{}\"{selected}>{}</option>", esc(id), esc(text(account, "name")));
    }
    let direction = filters.get("direction").map(String::as_str).unwrap_or_default();
    let pick = |want: &str| if direction == want { " selected" } else { "" };
    format!(
        "<form class=\"filters card\" method=\"get\" action=\"/transactions\" role=\"search\">\n\
         <label>From <input type=\"date\" name=\"from\" value=\"{}\"></label>\n\
         <label>To <input type=\"date\" name=\"to\" value=\"{}\"></label>\n\
         <label>Account <select name=\"account\">{options}</select></label>\n\
         <label>Words <input type=\"search\" name=\"text\" maxlength=\"100\" value=\"{}\"></label>\n\
         <label>Way <select name=\"direction\"><option value=\"\">In and out</option>\
         <option value=\"in\"{}>In</option><option value=\"out\"{}>Out</option></select></label>\n\
         <label>At least <input type=\"text\" inputmode=\"decimal\" name=\"min\" size=\"8\" value=\"{}\"></label>\n\
         <label>At most <input type=\"text\" inputmode=\"decimal\" name=\"max\" size=\"8\" value=\"{}\"></label>\n\
         <label class=\"check\"><input type=\"checkbox\" name=\"pending\" value=\"1\"{}> Pending too</label>\n\
         <button type=\"submit\">Search</button>\n</form>\n",
        esc(from),
        esc(to),
        value("text"),
        pick("in"),
        pick("out"),
        value("min"),
        value("max"),
        if pending { " checked" } else { "" },
    )
}

fn rows_table(rows: &[Value], today: Date) -> String {
    // Three columns, so a phone shows the amount without scrolling; the category goes under the payee.
    let mut out = String::from(
        "<div class=\"scroll\"><table class=\"rows\"><thead><tr><th scope=\"col\">Date</th>\
         <th scope=\"col\">Payee</th><th scope=\"col\" class=\"num\">Amount</th></tr></thead><tbody>\n",
    );
    for row in rows {
        let currency = text(row, "currency");
        let merchant = row["merchant"].as_str();
        let description = row["description"].as_str();
        let payee = merchant.or(description).unwrap_or("Unnamed");
        // The bank's own words only when they say more than the payee does.
        let detail = match (merchant, description) {
            (Some(merchant), Some(description)) if !merchant.eq_ignore_ascii_case(description) => {
                format!("<div class=\"muted\">{}</div>", esc(description))
            }
            _ => String::new(),
        };
        let date = row["date"].as_str().and_then(html::parse_day).map_or(String::new(), |date| day(date, today));
        let _ = writeln!(
            out,
            "<tr><td class=\"date\">{}</td><td>{}<div class=\"muted\">{}, {}</div>{}</td>\
             <td class=\"num\">{}</td></tr>",
            esc(&date),
            esc(payee),
            esc(row["category"].as_str().unwrap_or("uncategorised")),
            esc(text(row, "account_name")),
            detail,
            money(row, "amount", currency).map_or(String::new(), |amount| signed_amount(amount, currency)),
        );
    }
    out.push_str("</tbody></table></div>\n");
    out
}

/// The read service writes its problems to go inside a sentence; on their own they start with a capital.
fn sentence(words: &str) -> String {
    let mut chars = words.chars();
    chars.next().map_or(String::new(), |first| first.to_uppercase().chain(chars).collect())
}

pub fn health(ctx: &Ctx) -> Drawn {
    let today = ctx.today();
    let answer = ask(ctx, json!({ "query": "health" }))?;
    let mut body = String::new();

    let problems: Vec<&str> = list(&answer["problems"]).iter().filter_map(Value::as_str).collect();
    let state = if problems.is_empty() {
        format!("<p>{}</p>\n", status("good", "All well"))
    } else {
        let items: String =
            problems.iter().map(|problem| format!("<li>{}</li>", status("critical", &sentence(problem)))).collect();
        format!("<ul class=\"problems\">{items}</ul>\n")
    };
    body.push_str(&section("state", "State", &state));

    let mut syncs = String::from("<dl class=\"facts\">");
    // Each brokerage run only if it reads something: without such an account it has no news to show. The IBKR account
    // is in the answer only once a run has worked, so before that the settings say it.
    let reads = |kind: &str| {
        if kind == "ibkr" && ctx.settings.ibkr_account().is_some() {
            return true;
        }
        let brokerages =
            list(&answer["accounts"]).iter().filter(|account| account.get("holdings_fetched_at").is_some());
        brokerages.into_iter().any(|account| text(account, "id").starts_with("ibkr_") == (kind == "ibkr"))
    };
    let kinds = [
        ("regular", "Last regular sync"),
        ("reread", "Last reread"),
        ("backfill", "Backfill"),
        ("holdings", "Last holdings"),
        ("ibkr", "Last IBKR report"),
    ];
    for (kind, name) in kinds.into_iter().filter(|(kind, _)| !matches!(*kind, "holdings" | "ibkr") || reads(kind)) {
        let at = answer["last_good_sync"][kind].as_str();
        let _ = write!(
            syncs,
            "<dt>{name}</dt><dd>{}</dd>",
            at.map_or("never".into(), |at| format!("{} ({})", esc(&moment(at)), esc(&html::ago(at, ctx.now))))
        );
    }
    let expiry = |on: &str, left: &str| match (answer[on].as_str().and_then(html::parse_day), answer[left].as_i64()) {
        (Some(on), Some(left)) if left < 0 => status("critical", &format!("Expired on {}", day(on, today))),
        (Some(on), Some(left)) if left <= 30 => status("warning", &format!("Expires {} ({left} days)", day(on, today))),
        (Some(on), Some(left)) => format!("{} ({left} days)", esc(&day(on, today))),
        _ => "<span class=\"muted\">Not written down in finance.toml</span>".into(),
    };
    let key = expiry("key_expires_on", "key_days_left");
    let token = if reads("ibkr") {
        format!("<dt>IBKR token</dt><dd>{}</dd>", expiry("ibkr_token_expires_on", "ibkr_token_days_left"))
    } else {
        String::new()
    };
    let backup = answer["newest_backup"]
        .as_str()
        .and_then(html::parse_day)
        .map_or_else(|| status("warning", "There is no backup"), |on| esc(&day(on, today)));
    let _ = writeln!(
        syncs,
        "<dt>Redbark key</dt><dd>{key}</dd>{token}<dt>Newest backup</dt><dd>{backup}</dd>\
         <dt>Pending transactions</dt><dd>{}</dd><dt>Dropped by the bank</dt><dd>{}</dd></dl>",
        answer["pending_transactions"].as_i64().unwrap_or(0),
        answer["vanished_transactions"].as_i64().unwrap_or(0),
    );
    body.push_str(&section("syncs", "Syncs, key and backups", &syncs));

    let mut runs = String::from(
        "<div class=\"scroll\"><table><thead><tr><th scope=\"col\">Run</th><th scope=\"col\">Started</th>\
         <th scope=\"col\">Outcome</th></tr></thead><tbody>",
    );
    for run in list(&answer["recent_runs"]) {
        let outcome = text(run, "outcome");
        let shown = match outcome {
            "ok" => status("good", "Worked"),
            "partial" => status("warning", "Partly"),
            "failed" => status("critical", &format!("Failed ({})", text(run, "error_code"))),
            _ => status("warning", "Did not finish"),
        };
        let _ = write!(
            runs,
            "<tr><td>{}</td><td>{}</td><td>{shown}</td></tr>",
            esc(text(run, "kind")),
            esc(&moment(text(run, "started_at"))),
        );
    }
    runs.push_str("</tbody></table></div>\n");
    body.push_str(&section("runs", "Recent runs", &runs));

    let mut accounts = String::from(
        "<div class=\"scroll\"><table><thead><tr><th scope=\"col\">Account</th><th scope=\"col\">Last read</th>\
         <th scope=\"col\">State</th></tr></thead><tbody>",
    );
    for account in list(&answer["accounts"]) {
        // A brokerage has no balance; its holdings are read once a day.
        let (at, what) = match account["holdings_fetched_at"].as_str() {
            Some(at) => (Some(at), ", holdings"),
            None => (account["balance_observed_at"].as_str(), ""),
        };
        let seen = at.map_or("never".into(), |at| format!("{}{what}", html::ago(at, ctx.now)));
        let state = if account["stale"] == true { status("warning", "Old") } else { status("good", "Current") };
        let _ =
            write!(accounts, "<tr><td>{}</td><td>{}</td><td>{state}</td></tr>", esc(text(account, "name")), esc(&seen));
    }
    accounts.push_str("</tbody></table></div>\n");
    body.push_str(&section("freshness", "Accounts", &accounts));
    Ok(html::page(
        "Health",
        Tab::Health,
        answer["as_of"].as_str(),
        answer["stale"].as_bool().unwrap_or(true),
        ctx.now,
        &body,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_that_was_cut_short_says_that_there_are_more() {
        assert!(recent("Trades", 3, false, "").contains("Trades (3)"));
        assert!(recent("Trades", 12, false, "").contains("Trades (10 of 12 in 90 days)"));
        assert!(recent("Trades", 500, true, "").contains("Trades (10 of 500+ in 90 days)"));
    }

    #[test]
    fn a_card_is_covered_only_when_both_amounts_are_in_one_currency() {
        assert_eq!(cover(Some(50_000), Some(80_000), true), Some(Cover::Enough));
        assert_eq!(cover(Some(50_000), Some(10_000), true), Some(Cover::Short));
        assert_eq!(cover(Some(50_000), Some(0), false), None);
        assert_eq!(cover(Some(50_000), Some(80_000), false), None);
        assert_eq!(cover(Some(0), Some(80_000), true), None);
        assert_eq!(cover(None, Some(80_000), true), None);
    }
}
