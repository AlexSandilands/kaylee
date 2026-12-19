//! `cards`: each card's balance, its next and last due dates, its statement, and the account its payment comes from.
//! This is what the owner's reminders read: a few days before the due date, whether the paying account has enough;
//! the day after, whether the payment landed.
//!
//! Redbark's documentation shows no due date or statement balance for a card, so they come from finance.toml: the
//! due day moves to the next business day in New Zealand, and the statement balance is worked out as the balance now
//! less what posted since the statement closed. That is an estimate, and the answer says so.

use jiff::civil::{Date, date};
use rusqlite::{OptionalExtension, params};
use serde_json::json;

use super::{Account, Answer, Ctx, Nothing, holidays, included, into_map};
use crate::{
    settings::{AccountSetting, Role},
    text::{self, money},
};

/// `day` of a month, or its last day if the month is shorter.
fn day_in(year: i16, month: i8, day: i8) -> Date {
    let first = date(year, month, 1);
    date(year, month, day.min(first.days_in_month()))
}

/// The first of the month `step` months from the month of `day`.
fn month_from(day: Date, step: i32) -> (i16, i8) {
    let index = i32::from(day.year()) * 12 + i32::from(day.month()) - 1 + step;
    ((index.div_euclid(12)) as i16, (index.rem_euclid(12) + 1) as i8)
}

/// The next due date on or after today, and the last one before it, each moved to a business day.
pub fn due_dates(today: Date, due_day: i8) -> (Date, Date) {
    let candidates: Vec<Date> = (-2..=1)
        .map(|step| {
            let (year, month) = month_from(today, step);
            holidays::business_day_from(day_in(year, month, due_day))
        })
        .collect();
    let next = candidates.iter().copied().filter(|day| *day >= today).min().expect("next month's is after today");
    let last = candidates.iter().copied().filter(|day| *day < today).max().expect("two months ago is before today");
    (next, last)
}

/// The day the last statement closed: on or before today. Not moved for holidays: banks close statements anyway.
pub fn statement_closed(today: Date, statement_day: i8) -> Date {
    let this = day_in(today.year(), today.month(), statement_day);
    if this <= today {
        return this;
    }
    let (year, month) = month_from(today, -1);
    day_in(year, month, statement_day)
}

/// The settings of a card, matched as the sync matched it: by id, or else by name or nickname.
fn setting<'a>(ctx: &'a Ctx, card: &Account) -> Option<&'a AccountSetting> {
    let cards = || ctx.settings.accounts.iter().filter(|setting| setting.role == Role::Card);
    cards().find(|setting| setting.id.as_deref() == Some(card.id.as_str())).or_else(|| {
        cards().find(|setting| {
            setting.id.is_none()
                && (text::clean(&setting.name) == card.name || Some(text::clean(&setting.name)) == card.nickname)
        })
    })
}

/// The newest balance of an account.
/// Current, available, currency and when it was seen.
type Balance = (Option<i64>, Option<i64>, String, String);

fn newest_balance(ctx: &Ctx, id: &str) -> Answer<Option<Balance>> {
    Ok(ctx
        .conn
        .query_row(
            "SELECT current, available, currency, observed_at FROM balance_snapshots WHERE account_id = ?1
             ORDER BY observed_at DESC LIMIT 1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?)
}

pub fn cards(ctx: &Ctx, _: Nothing) -> Answer {
    let today = ctx.today();
    let accounts = included(ctx.conn)?;
    let mut list = Vec::new();
    for card in accounts.iter().filter(|account| account.role == "card") {
        let setting = setting(ctx, card);
        let balance = newest_balance(ctx, &card.id)?;
        let currency = balance.as_ref().map(|(_, _, currency, _)| currency.clone());
        let show = |amount: i64| money(amount, currency.as_deref().unwrap_or("nzd"));
        let mut notes: Vec<String> = Vec::new();

        let due = setting.and_then(|setting| setting.due_day).map(|day| due_dates(today, day));
        if due.is_none() {
            notes.push("no due_day for this card in finance.toml, so no due date".into());
        }
        if let Some((next, _)) = due
            && (6..=7).contains(&next.month())
            && !holidays::knows_year(next.year())
        {
            notes.push(format!(
                "Matariki {} is not in the holiday table, so the due date may be a day early",
                next.year()
            ));
        }

        let statement = match (setting.and_then(|setting| setting.statement_day), &balance) {
            (Some(day), Some((Some(current), _, currency, _))) => {
                let closed = statement_closed(today, day);
                let (since, paid): (i64, i64) = ctx.conn.query_row(
                    "SELECT coalesce(sum(amount), 0), coalesce(sum(CASE WHEN amount > 0 THEN amount END), 0)
                     FROM transactions WHERE account_id = ?1 AND vanished_at IS NULL AND date > ?2 AND currency = ?3",
                    params![card.id, closed.to_string(), currency],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?;
                Some(json!({
                    "closed_on": closed.to_string(),
                    "estimated_balance": show(current.saturating_sub(since)),
                    "estimated": true,
                    "paid_since": show(paid),
                }))
            }
            (Some(_), _) => {
                notes.push("no balance yet, so no statement estimate".into());
                None
            }
            (None, _) => None,
        };

        let pays_from = match setting.and_then(|setting| setting.pays_from.as_deref()) {
            Some(name) => {
                let name = text::clean(name);
                match accounts.iter().find(|account| account.name == name || account.nickname.as_ref() == Some(&name)) {
                    Some(payer) => {
                        let payer_balance = newest_balance(ctx, &payer.id)?;
                        let mut value = payer.brief();
                        value["available"] =
                            json!(payer_balance.as_ref().and_then(|(current, available, currency, _)| {
                                available.or(*current).map(|amount| money(amount, currency))
                            }));
                        value["currency"] = json!(payer_balance.map(|(_, _, currency, _)| currency));
                        Some(value)
                    }
                    None => {
                        notes.push("the pays_from account is not one Kaylee syncs".into());
                        None
                    }
                }
            }
            None => None,
        };

        list.push(json!({
            "id": card.id,
            "name": card.name,
            "currency": currency,
            "balance": balance.as_ref().and_then(|(current, _, _, _)| current.map(show)),
            "available_credit": balance.as_ref().and_then(|(_, available, _, _)| available.map(show)),
            "balance_observed_at": balance.as_ref().map(|(_, _, _, at)| at),
            "due_date": due.map(|(next, _)| next.to_string()),
            "last_due_date": due.map(|(_, last)| last.to_string()),
            "days_until_due": due.map(|(next, _)| (next - today).get_days()),
            "due_date_source": due.map(|_| "finance.toml"),
            "statement": statement,
            "pays_from": pays_from,
            "notes": notes,
        }));
    }
    Ok(into_map(json!({ "today": today.to_string(), "cards": list })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(text: &str) -> Date {
        text.parse().unwrap()
    }

    #[test]
    fn the_next_due_date_moves_to_a_business_day() {
        // The 20th of December 2026 is a Sunday.
        assert_eq!(due_dates(d("2026-12-19"), 20), (d("2026-12-21"), d("2026-11-20")));
        assert_eq!(due_dates(d("2026-12-21"), 20), (d("2026-12-21"), d("2026-11-20")));
        assert_eq!(due_dates(d("2026-12-22"), 20), (d("2027-01-20"), d("2026-12-21")));
        // The 25th on Christmas: past Boxing Day, observed on Monday the 28th, to Tuesday.
        assert_eq!(due_dates(d("2026-12-24"), 25).0, d("2026-12-29"));
    }

    #[test]
    fn a_due_day_past_the_months_end_and_into_the_next_month() {
        assert_eq!(due_dates(d("2027-02-10"), 31).0, d("2027-03-01"));
        // 31 January 2027 is a Sunday, so January's due date is 1 February: still ahead on that day.
        assert_eq!(due_dates(d("2027-02-01"), 31), (d("2027-02-01"), d("2026-12-31")));
        assert_eq!(due_dates(d("2028-02-15"), 30).0, d("2028-02-29"));
    }

    #[test]
    fn the_statement_closes_on_its_day() {
        assert_eq!(statement_closed(d("2026-12-19"), 25), d("2026-11-25"));
        assert_eq!(statement_closed(d("2026-12-25"), 25), d("2026-12-25"));
        assert_eq!(statement_closed(d("2027-03-10"), 30), d("2027-02-28"));
        assert_eq!(statement_closed(d("2027-01-05"), 31), d("2026-12-31"));
    }

    #[test]
    fn months_count_across_years() {
        assert_eq!(month_from(d("2026-01-15"), -2), (2025, 11));
        assert_eq!(month_from(d("2026-12-15"), 1), (2027, 1));
    }
}
