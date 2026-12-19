//! The charts, as SVG drawn on the server. They are laid out in percentages rather than scaled with a viewBox, so
//! that text keeps its size on a phone. Each chart has its numbers in a table too, and a tooltip on hover and focus.
//! Colours come from classes in style.css: in is blue and out is orange, the first two slots of a palette checked
//! for colour blindness in light and dark.

use std::fmt::Write;

use super::html::{compact, esc, show};

/// One month of the cash-flow chart. `money_out` is a size, not negative.
pub struct Month {
    pub label: String,
    pub name: String,
    pub money_in: i64,
    pub money_out: i64,
}

/// The top of the axis and the ticks below it: 0 and up to four round steps, in minor units.
fn ticks(highest: i64, currency: &str) -> (i64, Vec<i64>) {
    let unit = 10f64.powi(crate::text::decimals(currency) as i32);
    let whole = (highest.max(1) as f64 / unit).max(1.0);
    let rough = whole / 4.0;
    let size = 10f64.powf(rough.log10().floor());
    let step = [1.0, 2.0, 2.5, 5.0, 10.0].iter().map(|m| m * size).find(|step| *step >= rough).unwrap_or(size * 10.0);
    let step = (step.max(1.0) * unit).round() as i64;
    let count = (highest.max(1) + step - 1) / step;
    (count * step, (0..=count).map(|n| n * step).collect())
}

fn percent(value: i64, top: i64) -> f64 {
    if top <= 0 { 0.0 } else { (value as f64 / top as f64 * 100.0).clamp(0.0, 100.0) }
}

/// A column with a 4px rounded end and a square foot, `nudge` px from the centre of its slot.
fn column(svg: &mut String, class: &str, centre: f64, nudge: i32, height: f64, plot_px: f64) {
    if height <= 0.0 {
        return;
    }
    let top = 100.0 - height;
    let _ = write!(
        svg,
        "<rect class=\"{class}\" x=\"{centre:.2}%\" y=\"{top:.2}%\" width=\"10\" height=\"{height:.2}%\" rx=\"4\" \
         transform=\"translate({nudge} 0)\"/>"
    );
    if height * plot_px / 100.0 > 4.0 {
        let _ = write!(
            svg,
            "<rect class=\"{class}\" x=\"{centre:.2}%\" y=\"100%\" width=\"10\" height=\"4\" \
             transform=\"translate({nudge} -4)\"/>"
        );
    }
}

/// Money in and out by month: pairs of columns on one axis, a legend, and the same numbers in a table.
pub fn cash_flow(months: &[Month], currency: &str) -> String {
    const PLOT: f64 = 150.0;
    const LEFT: f64 = 10.0;
    let highest = months.iter().map(|month| month.money_in.max(month.money_out)).max().unwrap_or(0);
    let (top, ticks) = ticks(highest, currency);
    let slot = (100.0 - LEFT) / months.len().max(1) as f64;
    let mut plot = String::new();
    for tick in &ticks {
        let y = 100.0 - percent(*tick, top);
        let _ = write!(
            plot,
            "<line class=\"grid\" x1=\"{LEFT}%\" x2=\"100%\" y1=\"{y:.2}%\" y2=\"{y:.2}%\"/>\
             <text class=\"tick\" x=\"0\" y=\"{y:.2}%\" dy=\"4\">{}</text>",
            esc(&compact(*tick, currency))
        );
    }
    let mut labels = String::new();
    for (index, month) in months.iter().enumerate() {
        let centre = LEFT + (index as f64 + 0.5) * slot;
        column(&mut plot, "bar in", centre, -11, percent(month.money_in, top), PLOT);
        column(&mut plot, "bar out", centre, 1, percent(month.money_out, top), PLOT);
        let _ = write!(labels, "<text class=\"label\" x=\"{centre:.2}%\" y=\"182\">{}</text>", esc(&month.label));
    }
    let _ = write!(plot, "<line class=\"axis\" x1=\"{LEFT}%\" x2=\"100%\" y1=\"100%\" y2=\"100%\"/>");
    // The hit areas go last, over the columns, and are as wide as the month.
    for (index, month) in months.iter().enumerate() {
        let x = LEFT + index as f64 * slot;
        let tip =
            format!("{} in\n{} out\n{}", show(month.money_in, currency), show(month.money_out, currency), month.name);
        let _ = write!(
            plot,
            "<rect class=\"hit\" x=\"{x:.2}%\" y=\"0\" width=\"{slot:.2}%\" height=\"100%\" tabindex=\"0\" \
             data-tip=\"{}\" aria-label=\"{}\"/>",
            esc(&tip),
            esc(&tip.replace('\n', ", "))
        );
    }
    let mut table = String::from(
        "<table><thead><tr><th scope=\"col\">Month</th><th scope=\"col\" class=\"num\">In</th>\
         <th scope=\"col\" class=\"num\">Out</th><th scope=\"col\" class=\"num\">Net</th></tr></thead><tbody>",
    );
    for month in months.iter().rev() {
        let _ = write!(
            table,
            "<tr><th scope=\"row\">{}</th><td class=\"num amt\">{}</td><td class=\"num amt\">{}</td>\
             <td class=\"num amt\">{}</td></tr>",
            esc(&month.name),
            esc(&show(month.money_in, currency)),
            esc(&show(month.money_out, currency)),
            esc(&super::html::signed(month.money_in - month.money_out, currency)),
        );
    }
    table.push_str("</tbody></table>");
    format!(
        "<figure class=\"chart\">\n<div class=\"legend\"><span><span class=\"key in\"></span>Money in</span>\
         <span><span class=\"key out\"></span>Money out</span></div>\n\
         <svg class=\"columns\" width=\"100%\" height=\"190\" role=\"img\" aria-label=\"Money in and out by month. \
         The table has the numbers.\"><svg y=\"12\" width=\"100%\" height=\"{PLOT}\" overflow=\"visible\">{plot}</svg>\
         {labels}</svg>\n<details><summary>Table</summary>{table}</details>\n</figure>\n"
    )
}

/// One row of spending by category: so far this period, and the average to compare with.
pub struct Share {
    pub name: String,
    pub now: i64,
    pub average: i64,
}

/// Bars across, one a row, with the average as a dashed mark on each.
pub fn spending(rows: &[Share], currency: &str, now_words: &str, average_words: &str) -> String {
    let top = rows.iter().map(|row| row.now.max(row.average)).max().unwrap_or(0);
    let mut list = String::new();
    for row in rows {
        let width = percent(row.now, top);
        let mark = percent(row.average, top);
        let tip = format!("{}\n{}\n{} on average", show(row.now, currency), row.name, show(row.average, currency));
        let mut bar = String::new();
        if width > 0.0 {
            let _ =
                write!(bar, "<rect class=\"bar now\" x=\"0\" y=\"3\" width=\"{width:.2}%\" height=\"12\" rx=\"4\"/>");
            if width > 3.0 {
                bar.push_str("<rect class=\"bar now\" x=\"0\" y=\"3\" width=\"4\" height=\"12\"/>");
            }
        }
        if row.average > 0 {
            let _ = write!(bar, "<line class=\"ref\" x1=\"{mark:.2}%\" x2=\"{mark:.2}%\" y1=\"0\" y2=\"18\"/>");
        }
        let _ = write!(
            list,
            "<li tabindex=\"0\" data-tip=\"{}\"><span class=\"name\">{}</span>\
             <svg class=\"track\" width=\"100%\" height=\"18\" aria-hidden=\"true\">{bar}</svg>\
             <span class=\"value amt\">{}</span></li>",
            esc(&tip),
            esc(&row.name),
            esc(&show(row.now, currency)),
        );
    }
    let mut table = format!(
        "<table><thead><tr><th scope=\"col\">Category</th><th scope=\"col\" class=\"num\">{}</th>\
         <th scope=\"col\" class=\"num\">{}</th></tr></thead><tbody>",
        esc(now_words),
        esc(average_words)
    );
    for row in rows {
        let _ = write!(
            table,
            "<tr><th scope=\"row\">{}</th><td class=\"num amt\">{}</td><td class=\"num amt\">{}</td></tr>",
            esc(&row.name),
            esc(&show(row.now, currency)),
            esc(&show(row.average, currency))
        );
    }
    table.push_str("</tbody></table>");
    format!(
        "<figure class=\"chart\">\n<div class=\"legend\"><span><span class=\"key now\"></span>{}</span>\
         <span><span class=\"key ref\"></span>{}</span></div>\n<ol class=\"hbars\">{list}</ol>\n\
         <details><summary>Table</summary>{table}</details>\n</figure>\n",
        esc(now_words),
        esc(average_words)
    )
}

/// A balance over time, for a row of the accounts list: a 2px line on a light wash, and a dot at today.
/// `points` are (day number from the start, balance in minor units), oldest first.
pub fn sparkline(points: &[(i64, i64)], days: i64, currency: &str, what: &str) -> String {
    if points.len() < 2 {
        return "<span class=\"spark-none\">Not enough days yet</span>".into();
    }
    let low = points.iter().map(|point| point.1).min().unwrap_or(0);
    let high = points.iter().map(|point| point.1).max().unwrap_or(0);
    let span = (high - low).max(1) as f64;
    let x = |day: i64| day as f64 / days.max(1) as f64 * 96.0;
    // A flat line sits in the middle.
    let y = |value: i64| if high == low { 20.0 } else { 36.0 - (value - low) as f64 / span * 32.0 };
    let mut line = String::new();
    for (index, (day, value)) in points.iter().enumerate() {
        let _ = write!(line, "{}{:.2} {:.2} ", if index == 0 { "M" } else { "L" }, x(*day), y(*value));
    }
    let (first_day, _) = points[0];
    let (last_day, last) = points[points.len() - 1];
    let wash = format!("{line}L{:.2} 40 L{:.2} 40 Z", x(last_day), x(first_day));
    let tip = format!("{} now\nLowest {}, highest {}", show(last, currency), show(low, currency), show(high, currency));
    format!(
        "<svg class=\"spark chart\" width=\"100%\" height=\"40\" tabindex=\"0\" data-tip=\"{}\" role=\"img\" \
         aria-label=\"{}\"><svg width=\"100%\" height=\"100%\" viewBox=\"0 0 100 40\" preserveAspectRatio=\"none\">\
         <path class=\"wash\" d=\"{wash}\"/><path class=\"line\" d=\"{}\" vector-effect=\"non-scaling-stroke\"/></svg>\
         <circle class=\"dot\" cx=\"{:.2}%\" cy=\"{:.2}%\" r=\"4\"/></svg>",
        esc(&tip),
        esc(&format!("{what} over {} days: {}", days + 1, tip.replace('\n', ", "))),
        line.trim_end(),
        x(last_day),
        y(last) / 40.0 * 100.0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_axis_has_round_steps_that_cover_the_highest() {
        assert_eq!(ticks(520000, "nzd"), (600000, vec![0, 200000, 400000, 600000]));
        assert_eq!(ticks(123, "nzd"), (200, vec![0, 100, 200]));
        assert_eq!(ticks(0, "nzd").1[0], 0);
        assert_eq!(ticks(9_000_000, "jpy"), (10_000_000, vec![0, 2_500_000, 5_000_000, 7_500_000, 10_000_000]));
    }

    #[test]
    fn untrusted_names_are_escaped_in_text_and_tooltips() {
        let rows = [Share { name: "<img src=x onerror=alert(1)>\"".into(), now: 1000, average: 500 }];
        let drawn = spending(&rows, "nzd", "This month", "Average");
        assert!(!drawn.contains("<img") && !drawn.contains("\"\""), "{drawn}");
        assert!(drawn.contains("&lt;img src=x onerror=alert(1)&gt;&quot;"));
    }

    #[test]
    fn nothing_spent_draws_no_bar() {
        let drawn = spending(&[Share { name: "A".into(), now: 0, average: 0 }], "nzd", "a", "b");
        assert!(!drawn.contains("<rect") && !drawn.contains("class=\"ref\""));
        let months = [Month { label: "Dec".into(), name: "December".into(), money_in: 0, money_out: 0 }];
        assert!(!cash_flow(&months, "nzd").contains("class=\"bar"));
    }
}
