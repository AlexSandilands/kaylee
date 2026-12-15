//! The visible text of an HTML message. It works on tags rather than on a full page tree, and leaves out what
//! the usual kinds of styling hide. `text` reads the rest of the message.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    sync::LazyLock,
};

use html5ever::{
    LocalName,
    tokenizer::{
        BufferQueue, Tag, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts, states::RawKind,
    },
};
use regex::Regex;

use super::text::{clean, last_chars};

const MAX_LINK: usize = 200;

const SKIPPED: [&str; 4] = ["script", "style", "template", "title"];
#[rustfmt::skip]
const BLOCKS: [&str; 28] = [
    "address", "article", "blockquote", "br", "div", "dl", "dt", "dd", "footer", "h1", "h2", "h3", "h4", "h5",
    "h6", "header", "hr", "li", "ol", "p", "pre", "section", "table", "tr", "ul", "main", "nav", "figure",
];
const VOID: [&str; 14] =
    ["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track", "wbr", "param"];

/// Any property can have these values.
const GENERAL: [&str; 5] = ["inherit", "initial", "unset", "revert", "revert-layer"];
#[rustfmt::skip]
const DISPLAYS: [&str; 28] = [
    "none", "block", "inline", "inline-block", "flex", "inline-flex", "grid", "inline-grid", "contents", "flow-root",
    "list-item", "table", "inline-table", "table-row", "table-cell", "table-caption", "table-column",
    "table-row-group", "table-column-group", "table-header-group", "table-footer-group", "ruby", "-webkit-box",
    "-webkit-inline-box", "-webkit-flex", "-webkit-inline-flex", "run-in", "math",
];
#[rustfmt::skip]
const UNITS: [&str; 24] = [
    "", "%", "px", "pt", "pc", "in", "cm", "mm", "q", "em", "rem", "ex", "ch", "lh", "rlh", "ic", "cap", "vw", "vh",
    "vmin", "vmax", "svh", "lvh", "dvh",
];
const NAMED_SIZES: [&str; 8] = ["xx-small", "x-small", "small", "medium", "large", "x-large", "xx-large", "xxx-large"];

static SIZE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?)([a-z%]*)$").expect("valid pattern"));
static COMMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)/\*.*?(\*/|\z)").expect("valid pattern"));
static LINE_ENDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[ \t]*\n[ \t]*").expect("valid pattern"));

pub(super) fn read_html(html: &str) -> Page {
    let input = BufferQueue::default();
    input.push_back(html.into());
    let tokenizer = Tokenizer::new(Page::default(), TokenizerOpts::default());
    let _ = tokenizer.feed(&input);
    tokenizer.end();
    tokenizer.sink.close(0);
    let page = tokenizer.sink;
    for text in [&page.out, &page.all] {
        text.replace_with(|text| LINE_ENDS.replace_all(text, "\n").into_owned());
    }
    page
}

/// Collects the visible text. This works on tags rather than on a full page tree, because building
/// the tree can take hours for a message that is made to be slow.
#[derive(Default)]
pub(super) struct Page {
    pub(super) out: RefCell<String>,
    /// Like `out`, and with the hidden text.
    pub(super) all: RefCell<String>,
    pub(super) left_out: Cell<bool>,
    /// How many pieces of text and pictures were shown.
    shown: Cell<usize>,
    open: RefCell<Vec<Element>>,
    /// How many of each are open. Without it, every stray end tag would search all of `open`.
    counts: RefCell<HashMap<LocalName, usize>>,
}

impl Element {
    /// Pictures and line breaks show here, whatever the size of the text.
    fn has_room(&self) -> bool {
        !self.skipped && !self.hidden
    }

    fn is_shown(&self) -> bool {
        self.has_room() && !self.tiny
    }
}

struct Element {
    name: LocalName,
    /// Not part of the text, such as a script, or inside such a thing.
    skipped: bool,
    /// Hidden itself, or inside something hidden.
    hidden: bool,
    /// Too small to see. Unlike the others, something inside can undo this with a size of its own.
    tiny: bool,
    /// `Page::shown` at its start.
    shown_before: usize,
    link: Option<String>,
}

impl TokenSink for Page {
    type Handle = ();

    fn process_token(&self, token: Token, _: u64) -> TokenSinkResult<()> {
        match token {
            Token::TagToken(tag) if tag.kind == TagKind::StartTag => return self.start(tag),
            Token::TagToken(tag) => self.end(&tag.name),
            Token::CharacterTokens(text) => self.text(&text),
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

impl Page {
    fn is_shown(&self) -> bool {
        self.open.borrow().last().is_none_or(Element::is_shown)
    }

    /// Between words or lines. Blocks inside something tiny still start on a new line.
    fn gap(&self, gap: char) {
        self.all.borrow_mut().push(gap);
        if self.open.borrow().last().is_none_or(Element::has_room) {
            self.out.borrow_mut().push(gap);
        }
    }

    fn start(&self, tag: Tag) -> TokenSinkResult<()> {
        let name = &*tag.name;
        if name == "head" {
            // Its end tag is optional, and nothing in it but `SKIPPED` can have text.
            return TokenSinkResult::Continue;
        }
        let is_block = BLOCKS.contains(&name);
        // These end without an end tag when the next one starts.
        let ends_last = |last: &Element| match &*last.name {
            "p" => is_block && name != "br",
            "li" | "dt" | "dd" | "tr" | "td" | "th" => *last.name == *name,
            _ => false,
        };
        if self.open.borrow().last().is_some_and(ends_last) {
            let last = self.open.borrow().len() - 1;
            self.close(last);
        }
        if is_block {
            self.gap('\n');
        }
        let attribute = |name: &str| tag.attrs.iter().find(|attribute| &*attribute.name.local == name);
        let style = attribute("style").map(|style| Style::new(&style.value)).unwrap_or_default();
        let hides = name == "noscript" || attribute("hidden").is_some() || style.hides();
        if VOID.contains(&name) {
            if name == "img" && !hides && self.open.borrow().last().is_none_or(Element::has_room) {
                self.shown.update(|count| count + 1);
            }
            return TokenSinkResult::Continue;
        }
        let (skipped, hidden, tiny) =
            self.open.borrow().last().map_or((false, false, false), |last| (last.skipped, last.hidden, last.tiny));
        let sized = name == "font" && attribute("size").is_some();
        let link = attribute("href").filter(|_| name == "a").and_then(|href| link_target(&href.value));
        *self.counts.borrow_mut().entry(tag.name.clone()).or_default() += 1;
        self.open.borrow_mut().push(Element {
            name: tag.name.clone(),
            skipped: skipped || SKIPPED.contains(&name),
            hidden: hidden || hides,
            tiny: style.is_tiny(tiny && !sized),
            shown_before: self.shown.get(),
            link,
        });
        // What is inside these is not markup, up to their end tag.
        match name {
            "script" => TokenSinkResult::RawData(RawKind::ScriptData),
            "style" => TokenSinkResult::RawData(RawKind::Rawtext),
            "title" | "textarea" => TokenSinkResult::RawData(RawKind::Rcdata),
            _ => TokenSinkResult::Continue,
        }
    }

    fn end(&self, name: &LocalName) {
        if self.counts.borrow().get(name).is_none_or(|count| *count == 0) {
            return;
        }
        let start = self.open.borrow().iter().rposition(|element| element.name == *name);
        self.close(start.expect("counted as open"));
        match &**name {
            "td" | "th" => self.gap(' '),
            name if BLOCKS.contains(&name) => self.gap('\n'),
            _ => {}
        }
    }

    /// Close every element from this one on.
    fn close(&self, start: usize) {
        for element in self.open.borrow_mut().drain(start..).rev() {
            let shown = element.is_shown() || self.shown.get() > element.shown_before;
            *self.counts.borrow_mut().entry(element.name).or_default() -= 1;
            if let Some(link) = element.link.filter(|_| shown) {
                self.out.borrow_mut().push_str(&format!(" <{link}>"));
            }
        }
    }

    fn text(&self, text: &str) {
        if self.open.borrow().last().is_some_and(|element| element.skipped) {
            return;
        }
        add(&mut self.all.borrow_mut(), text);
        if self.is_shown() {
            add(&mut self.out.borrow_mut(), text);
            self.shown.update(|count| count + usize::from(!text.trim().is_empty()));
        } else if !self.left_out.get() && !is_padding(text) {
            self.left_out.set(true);
        }
    }
}

/// Newsletters fill up their preview line with these.
fn is_padding(text: &str) -> bool {
    clean(text).chars().all(|c| c.is_whitespace() || matches!(c, '\u{34f}' | '\u{200c}' | '\u{200d}'))
}

fn add(out: &mut String, text: &str) {
    for c in text.chars() {
        match c.is_whitespace() {
            true if out.ends_with([' ', '\n']) => {}
            true => out.push(' '),
            false => out.push(c),
        }
    }
}

/// The properties in a `style` attribute that count, and whether they are `!important`.
#[derive(Default)]
struct Style(HashMap<String, (String, bool)>);

impl Style {
    fn new(style: &str) -> Self {
        let style = COMMENT.replace_all(style, "").to_lowercase();
        let mut properties = Style::default();
        for (name, value) in style.split(';').filter_map(|property| property.split_once(':')) {
            let (value, important) = match value.split_once('!') {
                Some((value, mark)) if mark.trim() == "important" => (value, true),
                Some(_) => continue,
                None => (value, false),
            };
            match (name.trim(), value.trim()) {
                ("font", value) => properties.set("font-size", font_size(value), important),
                (name, value) => properties.set(name, value, important),
            }
        }
        properties
    }

    /// As in a browser, the last value that is valid wins, and `!important` ones go first.
    fn set(&mut self, name: &str, value: &str, important: bool) {
        let outranked = !important && self.0.get(name).is_some_and(|(_, important)| *important);
        if !outranked && is_valid(name, value) {
            self.0.insert(name.to_owned(), (value.to_owned(), important));
        }
    }

    fn get(&self, name: &str) -> &str {
        self.0.get(name).map_or("", |(value, _)| value)
    }

    /// The usual ways to hide text. Rules in a style sheet, and text in the colour of its background,
    /// are not recognized.
    fn hides(&self) -> bool {
        let is = |name: &str, test: fn(f32) -> bool| size(self.get(name)).is_some_and(|(number, _)| test(number));
        let colour = self.get("color");
        let no_room = ["height", "max-height", "width", "max-width"].iter().any(|name| is(name, |n| n == 0.0));
        self.get("display") == "none"
            || ["hidden", "collapse"].contains(&self.get("visibility"))
            || is("opacity", |n| n < 0.1)
            || colour == "transparent"
            || colour.starts_with("rgba(")
                && colour.trim_end_matches([')', ' ']).rsplit([',', '/']).next().is_some_and(is_zero)
            || ["left", "right", "top", "text-indent"].iter().any(|name| is(name, |n| n <= -100.0))
            // Smaller ones are part of ordinary layouts.
            || ["margin-left", "margin-top"].iter().any(|name| is(name, |n| n <= -1000.0))
            || no_room && self.get("overflow") == "hidden"
    }

    /// `outside` is whether the text around this is. Sizes such as 2em are multiples of that.
    fn is_tiny(&self, outside: bool) -> bool {
        let value = self.get("font-size");
        match size(value) {
            Some((0.0, _)) => true,
            Some((number, "px" | "pt")) => number <= 1.0,
            Some((_, "em" | "ex" | "ch" | "%")) => outside,
            Some(_) => false,
            // Any other value is one that cannot be worked out here, so the text is shown.
            None => outside && ["", "inherit", "unset", "revert", "revert-layer", "smaller", "larger"].contains(&value),
        }
    }
}

/// Only for the properties used here, and not for colours.
fn is_valid(name: &str, value: &str) -> bool {
    let is_size = || value.contains('(') || size(value).is_some_and(|(_, unit)| UNITS.contains(&unit));
    GENERAL.contains(&value)
        || match name {
            "display" => DISPLAYS.contains(&value),
            "visibility" => ["visible", "hidden", "collapse"].contains(&value),
            "overflow" => ["visible", "hidden", "clip", "scroll", "auto"].contains(&value),
            "font-size" => {
                NAMED_SIZES.contains(&value)
                    || ["smaller", "larger"].contains(&value)
                    || is_size() && !value.starts_with('-')
            }
            "opacity" | "text-indent" => is_size(),
            "left" | "right" | "top" | "margin-left" | "margin-top" | "height" | "width" => {
                is_size() || value == "auto"
            }
            "max-height" | "max-width" => is_size() || value == "none",
            _ => !value.is_empty(),
        }
}

/// The size in a `font` property, such as `bold 12px/1.5 Arial`. Without a font after it, it is not valid.
fn font_size(font: &str) -> &str {
    if GENERAL.contains(&font) {
        return font;
    }
    let is_size = |word: &&str| {
        NAMED_SIZES.contains(word) || size(word).is_some_and(|(number, unit)| !unit.is_empty() || number == 0.0)
    };
    let (sizes, _) = font.rsplit_once(char::is_whitespace).unwrap_or_default();
    sizes.split_whitespace().filter_map(|word| word.split('/').next()).find(is_size).unwrap_or(if font.contains('(') {
        font
    } else {
        ""
    })
}

/// The number and unit of 12px, .5em or 0.
fn size(value: &str) -> Option<(f32, &str)> {
    let (_, [number, unit]) = SIZE.captures(value)?.extract();
    Some((number.parse().ok()?, unit))
}

fn is_zero(number: &str) -> bool {
    number.trim().trim_end_matches('%').parse() == Ok(0.0)
}

/// Where a link goes, as written, whatever it is; only the site, when it is a long tracking link.
/// None for a link within the message.
fn link_target(href: &str) -> Option<String> {
    // Browsers leave these out too.
    let href: String = href.chars().filter(|c| !c.is_control()).collect();
    let href = href.trim();
    if href.is_empty() || href.starts_with('#') {
        return None;
    }
    if href.chars().count() <= MAX_LINK {
        return Some(href.to_owned());
    }
    let (scheme, rest) = href.split_once(':').unwrap_or(("", href));
    if !["", "http", "https"].contains(&scheme.to_lowercase().as_str()) {
        return Some(format!("{}...", href.chars().take(MAX_LINK).collect::<String>()));
    }
    let site = rest.trim_start_matches(['/', '\\']).split(['/', '\\', '?', '#']).next()?;
    // What comes before an @ is not the site, but can look like one.
    let site = site.rsplit('@').next()?;
    Some(format!("{scheme}://{}/...", last_chars(site, MAX_LINK)).trim_start_matches(':').to_owned())
}
