//! The pieces every page is made of: escaping, amounts, dates and the frame around a page.
//!
//! Every piece of text from the bank or the settings goes through `esc` before it is part of a page, in text and in
//! attributes alike. Nothing here writes a `style` or `on…` attribute or an inline script: the page's
//! Content-Security-Policy would block them anyway.

use jiff::{Timestamp, civil::Date};

use crate::{query::zone, text};

/// Text made safe for HTML, inside an element or inside a quoted attribute.
pub fn esc(text: &str) -> String {
    let mut safe = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => safe.push_str("&amp;"),
            '<' => safe.push_str("&lt;"),
            '>' => safe.push_str("&gt;"),
            '"' => safe.push_str("&quot;"),
            '\'' => safe.push_str("&#39;"),
            _ => safe.push(c),
        }
    }
    safe
}

/// An amount as the read service gives it, "-1234.50", back in minor units of its currency.
pub fn minor(amount: &str, currency: &str) -> Option<i64> {
    let (negative, digits) = match amount.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, amount),
    };
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    let places = text::decimals(currency) as usize;
    if whole.is_empty() || fraction.len() != places || !format!("{whole}{fraction}").bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let value: i64 = format!("{whole}{fraction}").parse().ok()?;
    Some(if negative { -value } else { value })
}

/// Minor units for people: "$1,234.50", "−$12.00", or "1,234.50 USD" for another currency than the home one.
pub fn show(minor: i64, currency: &str) -> String {
    show_exact(&text::money(minor, currency), currency)
}

/// The same for an exact decimal, such as a price with more digits than the currency has.
pub fn show_exact(exact: &str, currency: &str) -> String {
    let (sign, exact) = exact.strip_prefix('-').map_or(("", exact), |rest| ("−", rest));
    let (whole, fraction) = exact.split_once('.').map_or((exact, None), |(whole, rest)| (whole, Some(rest)));
    let mut grouped = String::new();
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    if let Some(fraction) = fraction {
        grouped = format!("{grouped}.{fraction}");
    }
    if currency == "nzd" { format!("{sign}${grouped}") } else { format!("{sign}{grouped} {}", currency.to_uppercase()) }
}

/// As `show`, with a plus for money in: for flows rather than balances.
pub fn signed(minor: i64, currency: &str) -> String {
    if minor > 0 { format!("+{}", show(minor, currency)) } else { show(minor, currency) }
}

/// An amount in the page: hidden by the privacy switch.
pub fn amount(minor: i64, currency: &str) -> String {
    format!("<span class=\"amt\">{}</span>", esc(&show(minor, currency)))
}

pub fn signed_amount(minor: i64, currency: &str) -> String {
    let class = if minor > 0 { "amt in" } else { "amt" };
    format!("<span class=\"{class}\">{}</span>", esc(&signed(minor, currency)))
}

/// A short whole number for an axis: 900, 2,500, 12K, 1.2M.
pub fn compact(minor: i64, currency: &str) -> String {
    let unit = 10i64.pow(text::decimals(currency));
    let whole = minor / unit.max(1);
    let size = whole.unsigned_abs();
    let short = if size >= 1_000_000 {
        format!("{}M", trim(size as f64 / 1_000_000.0))
    } else if size >= 10_000 {
        format!("{}K", trim(size as f64 / 1_000.0))
    } else {
        show(whole * unit, currency).trim_start_matches(['$', '−']).split('.').next().unwrap_or_default().to_owned()
    };
    if whole < 0 { format!("−{short}") } else { short }
}

fn trim(value: f64) -> String {
    let text = format!("{value:.1}");
    text.trim_end_matches(".0").to_owned()
}

/// "Sat 19 Dec", or with the year when it is not this one.
pub fn day(date: Date, today: Date) -> String {
    if date.year() == today.year() {
        date.strftime("%a %-d %b").to_string()
    } else {
        date.strftime("%-d %b %Y").to_string()
    }
}

pub fn parse_day(text: &str) -> Option<Date> {
    text.parse().ok()
}

/// A moment, in New Zealand time: "19 Dec, 11:00".
pub fn moment(at: &str) -> String {
    match at.parse::<Timestamp>() {
        Ok(at) => at.to_zoned_datetime(zone()).strftime("%-d %b, %H:%M").to_string(),
        Err(_) => "an unknown time".into(),
    }
}

/// How long ago, roughly: "40 minutes ago", "3 hours ago", "2 days ago".
pub fn ago(at: &str, now: Timestamp) -> String {
    let Ok(at) = at.parse::<Timestamp>() else { return "at an unknown time".into() };
    let minutes = now.duration_since(at).as_secs() / 60;
    match minutes {
        ..2 => "just now".into(),
        2..120 => format!("{minutes} minutes ago"),
        120..2880 => format!("{} hours ago", minutes / 60),
        _ => format!("{} days ago", minutes / 1440),
    }
}

/// A state with its word and its sign, never its colour alone.
pub fn status(kind: &str, words: &str) -> String {
    let sign = match kind {
        "good" => "✓",
        "critical" => "✕",
        _ => "!",
    };
    format!(
        "<span class=\"status {kind}\"><span class=\"sign\" aria-hidden=\"true\">{sign}</span> {}</span>",
        esc(words)
    )
}

#[derive(Clone, Copy, PartialEq)]
pub enum Tab {
    Overview,
    Transactions,
    Health,
}

/// A whole page: the bar with the data's age and the privacy switch, then `body`.
pub fn page(title: &str, tab: Tab, as_of: Option<&str>, stale: bool, now: Timestamp, body: &str) -> String {
    let link = |to: Tab, href: &str, name: &str| {
        let current = if to == tab { " aria-current=\"page\"" } else { "" };
        format!("<a href=\"{href}\"{current}>{name}</a>")
    };
    let age = match as_of {
        Some(at) if stale => {
            status("warning", &format!("Data from {} ({}): the sync is behind", moment(at), ago(at, now)))
        }
        Some(at) => format!("<span class=\"age\">Synced {}</span>", esc(&ago(at, now))),
        None => status("warning", "No sync has worked yet"),
    };
    format!(
        "<!doctype html>\n<html lang=\"en-NZ\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <meta name=\"robots\" content=\"noindex, nofollow\">\n<title>{} · Kaylee Finance</title>\n\
         <link rel=\"stylesheet\" href=\"/style.css\">\n<script src=\"/app.js\"></script>\n</head>\n<body>\n\
         <header class=\"bar\">\n<nav>{}{}{}</nav>\n<div class=\"meta\">{age}\
         <button type=\"button\" id=\"privacy\" aria-pressed=\"false\">Hide amounts</button></div>\n</header>\n\
         <main>\n{body}</main>\n</body>\n</html>\n",
        esc(title),
        link(Tab::Overview, "/", "Overview"),
        link(Tab::Transactions, "/transactions", "Transactions"),
        link(Tab::Health, "/health", "Health"),
    )
}

/// A page with a message only: for refusals and errors, which say nothing about the data.
pub fn bare(title: &str, message: &str) -> String {
    format!(
        "<!doctype html>\n<html lang=\"en-NZ\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{}</title>\n\
         <link rel=\"stylesheet\" href=\"/style.css\">\n</head>\n<body>\n<main>\n<h1>{}</h1>\n<p>{}</p>\n</main>\n\
         </body>\n</html>\n",
        esc(title),
        esc(title),
        esc(message)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_escaped_for_elements_and_attributes() {
        assert_eq!(esc("<script>\"a\" & 'b'"), "&lt;script&gt;&quot;a&quot; &amp; &#39;b&#39;");
    }

    #[test]
    fn amounts_go_back_to_minor_units_exactly() {
        assert_eq!(minor("-1234.50", "nzd"), Some(-123450));
        assert_eq!(minor("0.05", "nzd"), Some(5));
        assert_eq!(minor("1200", "jpy"), Some(1200));
        assert_eq!(minor("1.5", "nzd"), None);
        assert_eq!(minor("1e3", "nzd"), None);
        assert_eq!(minor("", "nzd"), None);
    }

    #[test]
    fn amounts_read_well() {
        assert_eq!(show(123456789, "nzd"), "$1,234,567.89");
        assert_eq!(show(-75871, "nzd"), "−$758.71");
        assert_eq!(show(5, "nzd"), "$0.05");
        assert_eq!(show(-1000, "usd"), "−10.00 USD");
        assert_eq!(show(1234, "jpy"), "1,234 JPY");
        assert_eq!(show_exact("6.555", "nzd"), "$6.555");
        assert_eq!(show_exact("-1234.5678", "usd"), "−1,234.5678 USD");
        assert_eq!(signed(520000, "nzd"), "+$5,200.00");
        assert_eq!(compact(250000, "nzd"), "2,500");
        assert_eq!(compact(1250000, "nzd"), "12.5K");
        assert_eq!(compact(-300000000, "nzd"), "−3M");
        assert_eq!(compact(0, "nzd"), "0");
    }
}
