//! Text and money as the read service gives them out.
//!
//! Descriptions, merchant names and categories are written by outsiders: a shop can put almost anything in what the
//! bank shows. So they leave here as data, without control or direction characters that could hide or reorder text,
//! and cut short. Money stays in exact integers until this turns it into a decimal string, never a float.

/// Untrusted text, made safe to show: no control characters, no invisible or direction-changing ones, runs of space
/// made one, and at most `MAX_CHARS` characters.
pub fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(MAX_CHARS * 4));
    let mut count = 0;
    let mut space = false;
    for c in text.chars() {
        if c.is_whitespace() || c.is_control() {
            space = !out.is_empty();
            continue;
        }
        if is_hidden(c) {
            continue;
        }
        if count + usize::from(space) + 1 > MAX_CHARS {
            out.push('…');
            break;
        }
        if space {
            out.push(' ');
            count += 1;
            space = false;
        }
        out.push(c);
        count += 1;
    }
    out
}

pub const MAX_CHARS: usize = 200;

/// Characters that show nothing, or change the direction of the text around them.
fn is_hidden(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}' | '\u{180B}'..='\u{180F}'
        | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{3164}' | '\u{FE00}'..='\u{FE0F}'
        | '\u{FEFF}' | '\u{FFA0}' | '\u{FFF0}'..='\u{FFFB}' | '\u{E0000}'..='\u{E0FFF}')
}

/// Untrusted text that may be missing. Empty after cleaning counts as missing.
pub fn clean_opt(text: Option<&str>) -> Option<String> {
    text.map(clean).filter(|text| !text.is_empty())
}

/// How many digits a currency has after the point. Most have 2.
pub fn decimals(currency: &str) -> u32 {
    if NO_DECIMALS.contains(&currency) {
        0
    } else if THREE_DECIMALS.contains(&currency) {
        3
    } else {
        2
    }
}

/// Currencies whose minor unit is the whole unit, and those with three decimals. Every other has two.
pub const NO_DECIMALS: &[&str] = &[
    "bif", "clp", "djf", "gnf", "isk", "jpy", "kmf", "krw", "pyg", "rwf", "ugx", "uyi", "vnd", "vuv", "xaf", "xof",
    "xpf",
];
pub const THREE_DECIMALS: &[&str] = &["bhd", "iqd", "jod", "kwd", "lyd", "omr", "tnd"];

/// Minor units as an exact decimal string: 4250 nzd is "42.50", -5 is "-0.05". Negative is money out.
pub fn money(minor: i64, currency: &str) -> String {
    let places = decimals(currency);
    let sign = if minor < 0 { "-" } else { "" };
    let whole = minor.unsigned_abs();
    if places == 0 {
        return format!("{sign}{whole}");
    }
    let unit = 10u64.pow(places);
    format!("{sign}{}.{:0width$}", whole / unit, whole % unit, width = places as usize)
}

/// A price with every digit it has, and at least the currency's own: "21.05000" usd is "21.05", "285.5" is "285.50".
pub fn price(exact: &str, currency: &str) -> String {
    let places = decimals(currency) as usize;
    let (whole, fraction) = exact.split_once('.').unwrap_or((exact, ""));
    let fraction = format!("{:0<places$}", fraction.trim_end_matches('0'));
    if fraction.is_empty() { whole.to_owned() } else { format!("{whole}.{fraction}") }
}

/// A decimal amount the caller gave, such as "20" or "20.5", in thousandths of a unit (20500), so that it fits a
/// currency with 0, 2 or 3 decimals alike. Only digits and one point: no sign, no exponent, nothing a float could
/// round.
pub fn parse_amount(text: &str) -> Option<i64> {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let digits = |part: &str, most: usize| part.len() <= most && part.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || !digits(whole, 12) || !digits(fraction, 3) || (text.contains('.') && fraction.is_empty()) {
        return None;
    }
    let thousandths = format!("{fraction:0<3}");
    Some(whole.parse::<i64>().ok()? * 1000 + thousandths.parse::<i64>().ok()?)
}

/// SQL for a row's amount in thousandths of a unit, as `parse_amount` gives the caller's. Built only from the
/// lists above, which are fixed in the code, never from anything a caller sends.
pub fn thousandths_sql(amount: &str) -> String {
    let list = |codes: &[&str]| codes.iter().map(|code| format!("'{code}'")).collect::<Vec<_>>().join(", ");
    format!(
        "({amount} * CASE WHEN currency IN ({}) THEN 1000 WHEN currency IN ({}) THEN 1 ELSE 10 END)",
        list(NO_DECIMALS),
        list(THREE_DECIMALS)
    )
}

/// What a category reads as. Redbark gives the owner's own category as an id, and the bank's as JSON it does not
/// document: a name in that JSON, or the text itself, is used if there is one.
pub fn category(category: Option<&str>, provider: Option<&str>) -> String {
    let from_provider = provider.and_then(|text| match serde_json::from_str::<serde_json::Value>(text) {
        Ok(serde_json::Value::Object(object)) => object.get("name").and_then(|name| name.as_str()).map(str::to_owned),
        Ok(serde_json::Value::String(name)) => Some(name),
        Ok(_) => None,
        Err(_) => Some(text.to_owned()),
    });
    from_provider
        .or(category.map(str::to_owned))
        .map(|name| clean(&name))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "uncategorised".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostile_text_is_flattened_and_cut() {
        assert_eq!(clean("  CORNER\tCAFE\r\n\u{1b}[31m  AKL "), "CORNER CAFE [31m AKL");
        assert_eq!(clean("pay\u{202E}evil\u{200B}\u{2066}x\u{E0041}"), "payevilx");
        assert_eq!(clean("\u{0}\u{7}"), "");
        let long = clean(&"ab ".repeat(500));
        assert_eq!(long.chars().count(), MAX_CHARS + 1);
        assert!(long.ends_with('…'));
        assert_eq!(clean_opt(Some(" \u{200B} ")), None);
    }

    #[test]
    fn money_is_exact() {
        assert_eq!(money(4250, "nzd"), "42.50");
        assert_eq!(money(-5, "nzd"), "-0.05");
        assert_eq!(money(0, "usd"), "0.00");
        assert_eq!(money(-1234, "jpy"), "-1234");
        assert_eq!(money(1_234_567, "kwd"), "1234.567");
        assert_eq!(money(i64::MIN, "nzd"), "-92233720368547758.08");
    }

    #[test]
    fn amounts_the_caller_gives() {
        assert_eq!(parse_amount("20"), Some(20_000));
        assert_eq!(parse_amount("20.5"), Some(20_500));
        assert_eq!(parse_amount("0.07"), Some(70));
        assert_eq!(parse_amount("1.234"), Some(1_234));
        for wrong in ["", "-1", "1e3", "1.", ".5", "1.2345", "NaN", "12345678901234", " 1"] {
            assert_eq!(parse_amount(wrong), None, "{wrong:?}");
        }
    }

    #[test]
    fn categories() {
        assert_eq!(category(None, Some(r#"{"name":"Groceries","id":"x"}"#)), "Groceries");
        assert_eq!(category(Some("cat_1"), Some("\"Fuel\"")), "Fuel");
        assert_eq!(category(Some("cat_1"), None), "cat_1");
        assert_eq!(category(None, Some("Dining")), "Dining");
        assert_eq!(category(None, Some("[1]")), "uncategorised");
        assert_eq!(category(None, None), "uncategorised");
    }
}
