//! The only code that talks to Interactive Brokers. Its Flex Web Service makes a report that the owner defined in
//! IBKR's portal, and hands it over: one GET asks for the report, and a second fetches it once it is ready. There is
//! no call here that trades, moves money or changes a setting, and this client could not make one: the URLs are
//! fixed below, and `tests::the_client_only_ever_sends_get` reads this file to keep it that way.
//!
//! IBKR takes the token in the URL. So a URL is built just before it is sent, never kept, and never part of an error
//! or a log line; reqwest's own errors, which name the URL, are dropped for a few words written here.
//!
//! Pacing: IBKR allows a token 10 requests a minute, so they are 10 s apart. A report that is not ready is asked for
//! again until the run's deadline. A refused token or query stops the run at once.

use std::time::Duration;

use reqwest::StatusCode;
use tokio::time::{Instant, sleep, sleep_until};
use url::Url;

use crate::{
    error::{Failure, Kind, Result},
    log::Log,
    redbark::client::Pace,
    secret::FlexToken,
};

const REQUEST: &str = "https://ndcdyn.interactivebrokers.com/AccountManagement/FlexWebService/SendRequest";
/// Where a report is fetched. IBKR's first answer names one of these; any other address in it is ignored.
const STATEMENTS: &[&str] = &[
    "https://ndcdyn.interactivebrokers.com/AccountManagement/FlexWebService/GetStatement",
    "https://gdcdyn.interactivebrokers.com/AccountManagement/FlexWebService/GetStatement",
    "https://gdcdyn.interactivebrokers.com/Universal/servlet/FlexStatementService.GetStatement",
];
const VERSION: &str = "3";
/// The longest period one report may cover, in days.
pub const MOST_DAYS: i32 = 365;
/// Faults in a row, such as a timeout, before the run gives up. Waiting for a report to be ready is not one.
const MAX_TRIES: u32 = 5;
/// A year of a busy account is a few megabytes.
const MAX_BODY: usize = 64 << 20;

pub struct Client {
    http: reqwest::Client,
    request: Url,
    statement: Url,
    token: FlexToken,
    pace: Pace,
    deadline: Instant,
    last_sent: Option<Instant>,
    log: Log,
    /// Requests sent, for the run's record.
    pub sent: u32,
}

impl Client {
    /// The client for the real IBKR. Nothing outside the tests can point it anywhere else.
    pub fn new(token: FlexToken, deadline: Instant, log: Log) -> Result<Client> {
        let fixed = |url| Url::parse(url).expect("a fixed URL");
        Client::build(fixed(REQUEST), fixed(STATEMENTS[0]), token, Pace::REAL, deadline, log)
    }

    /// The budget starts once the client is there: making one reads the root certificates, which a busy machine does
    /// slowly.
    #[cfg(test)]
    pub fn for_tests(base: &str, token: FlexToken, pace: Pace, budget: Duration, log: Log) -> Client {
        let at = |path: &str| Url::parse(&format!("{base}{path}")).unwrap();
        let mut client =
            Client::build(at("/SendRequest"), at("/GetStatement"), token, pace, Instant::now(), log).unwrap();
        client.deadline = Instant::now() + budget;
        client
    }

    fn build(
        request: Url,
        statement: Url,
        token: FlexToken,
        pace: Pace,
        deadline: Instant,
        log: Log,
    ) -> Result<Client> {
        let http = reqwest::Client::builder()
            .https_only(request.scheme() == "https")
            // A redirect could take the token to another host.
            .redirect(reqwest::redirect::Policy::none())
            .referer(false)
            .connect_timeout(Duration::from_secs(20).min(pace.timeout))
            .user_agent(concat!("kaylee-finance/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|_| Failure::setup("the HTTPS client cannot start"))?;
        Ok(Client { http, request, statement, token, pace, deadline, last_sent: None, log, sent: 0 })
    }

    /// The report of `query`, over the last `days` days, as XML.
    pub async fn report(&mut self, query: &str, days: i32) -> Result<String> {
        let days = days.clamp(1, MOST_DAYS).to_string();
        let request = self.request.clone();
        let (code, url) = match self.ask(&request, query, Some(&days)).await? {
            Answer::Ready { code, url } => (code, statement_url(&self.statement, url.as_deref())),
            Answer::Report(_) => return Err(Failure::shape("IBKR answered the request with something else")),
        };
        match self.ask(&url, &code, None).await? {
            Answer::Report(xml) => Ok(xml),
            Answer::Ready { .. } => Err(Failure::shape("IBKR answered with another reference instead of the report")),
        }
    }

    /// Sends one question until it has an answer, waiting while IBKR says that it is not ready.
    async fn ask(&mut self, url: &Url, query: &str, days: Option<&str>) -> Result<Answer> {
        let mut faults = 0;
        loop {
            self.keep_gap().await?;
            self.sent += 1;
            let (failure, wait) = match self.try_once(url, query, days).await {
                Ok(answer) => return Ok(answer),
                Err(Retry::Never(failure)) => return Err(failure),
                Err(Retry::NotReady(failure)) => (failure, 30),
                Err(Retry::Fault(failure)) => {
                    faults += 1;
                    if faults == MAX_TRIES {
                        return Err(failure);
                    }
                    (failure, 10 << faults)
                }
            };
            let wait = self.pace.second * wait;
            if Instant::now() + wait > self.deadline {
                return Err(failure);
            }
            self.log.line(format!("ibkr: {}, asking again", failure.code));
            sleep(wait).await;
        }
    }

    async fn try_once(&self, url: &Url, query: &str, days: Option<&str>) -> Result<Answer, Retry> {
        let mut url = url.clone();
        url.query_pairs_mut().append_pair("t", self.token.text()).append_pair("q", query).append_pair("v", VERSION);
        if let Some(days) = days {
            url.query_pairs_mut().append_pair("p", days);
        }
        // To the last byte, so that no answer holds the run, and the lock, past its deadline.
        let left = self.deadline.saturating_duration_since(Instant::now());
        let mut response = match self.http.get(url).timeout(self.pace.timeout.min(left)).send().await {
            Ok(response) => response,
            Err(error) => {
                let code = if error.is_timeout() { "timeout" } else { "network" };
                return Err(Retry::Fault(Failure::new(Kind::Network, code, "IBKR could not be reached")));
            }
        };
        let status = response.status();
        if status != StatusCode::OK {
            let failure = Failure::new(Kind::Ibkr, "ibkr_http", format!("IBKR answered {}", status.as_u16()));
            let passing = status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS;
            return Err(if passing { Retry::Fault(failure) } else { Retry::Never(failure) });
        }
        let mut body = Vec::new();
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) if body.len() + chunk.len() <= MAX_BODY => body.extend_from_slice(&chunk),
                Ok(Some(_)) => return Err(Retry::Never(Failure::shape("IBKR's answer is too large"))),
                Ok(None) => break,
                Err(_) => {
                    let failure = Failure::new(Kind::Network, "cut_off", "IBKR's answer was cut off");
                    return Err(Retry::Fault(failure));
                }
            }
        }
        read(body, &self.token)
    }

    /// At least 10 s between requests, and none once the deadline has passed.
    async fn keep_gap(&mut self) -> Result<()> {
        let next = self.last_sent.map_or_else(Instant::now, |last| last + self.pace.second * 10);
        // Not worth the wait if it would end too late. And it can end later than it should.
        if next < self.deadline {
            sleep_until(next).await;
        }
        if next.max(Instant::now()) >= self.deadline {
            return Err(Failure::new(Kind::Deadline, "deadline", "the run's time is up"));
        }
        self.last_sent = Some(Instant::now());
        Ok(())
    }
}

#[derive(Debug)]
enum Answer {
    /// The report is being made: its reference code, and where IBKR says to fetch it.
    Ready {
        code: String,
        url: Option<String>,
    },
    Report(String),
}

#[derive(Debug)]
enum Retry {
    Never(Failure),
    /// IBKR is still making the report, or its data for the day is not in yet.
    NotReady(Failure),
    /// A timeout, a dropped connection or a server error.
    Fault(Failure),
}

/// The address IBKR gave, if it is one of the fixed ones; otherwise the usual one.
fn statement_url(usual: &Url, given: Option<&str>) -> Url {
    given
        .and_then(|given| STATEMENTS.iter().find(|known| **known == given.trim()))
        .map_or_else(|| usual.clone(), |known| Url::parse(known).expect("a fixed URL"))
}

fn read(body: Vec<u8>, token: &FlexToken) -> Result<Answer, Retry> {
    let bad = |why: &str| Retry::Never(Failure::shape(why));
    let text = String::from_utf8(body).map_err(|_| bad("IBKR's answer is not text"))?;
    // The XML error can quote the document, so it is dropped.
    let xml = roxmltree::Document::parse(&text).map_err(|_| {
        bad("IBKR's answer is not XML. In the Flex query, under Delivery Configuration, set the format to XML")
    })?;
    let root = xml.root_element();
    match root.tag_name().name() {
        "FlexQueryResponse" => {
            // What a report says is saved and shown, so the token must not be in it.
            let has = |text: &str| token.is_in(text);
            let inside = |node: roxmltree::Node| {
                node.attributes().any(|field| has(field.value())) || node.text().is_some_and(has)
            };
            // As it came, which has the names too, and as it is read, where a character can be written as a number.
            if has(&text) || xml.descendants().any(inside) {
                return Err(bad("IBKR's report has the token in it, so it is not saved"));
            }
            drop(xml);
            Ok(Answer::Report(text))
        }
        "FlexStatementResponse" => {
            let field = |name: &str| {
                let found = root.children().find(|node| node.tag_name().name().eq_ignore_ascii_case(name));
                found.and_then(|node| node.text()).map(str::trim).filter(|text| !text.is_empty())
            };
            if let Some(code) = field("ErrorCode") {
                return Err(refusal(code));
            }
            match (field("Status"), field("ReferenceCode")) {
                (Some("Success"), Some(code))
                    if code.len() <= 64 && code.bytes().all(|byte| byte.is_ascii_alphanumeric()) =>
                {
                    Ok(Answer::Ready { code: code.into(), url: field("Url").map(str::to_owned) })
                }
                _ => Err(bad("IBKR's answer has neither a report nor a reason")),
            }
        }
        _ => Err(bad("IBKR's answer is not a Flex report")),
    }
}

/// What one of IBKR's error codes means here. Its message is not kept: only the number, if it is one.
fn refusal(code: &str) -> Retry {
    let number = if (1..=6).contains(&code.len()) { code.parse::<u32>().ok() } else { None };
    let Some(number) = number else {
        return Retry::Never(Failure::new(Kind::Ibkr, "unrecognised", "IBKR refused, without a code this knows"));
    };
    let code = format!("ibkr_{number}");
    let never = |kind, why: &str| Retry::Never(Failure::new(kind, &code, why));
    match number {
        1012 => never(Kind::Auth, "the IBKR token has expired. Make a new one and install it"),
        1015 => never(Kind::Auth, "IBKR does not know the token. Making a new one ends the one before"),
        1013 => never(Kind::Auth, "the IBKR token is limited to another IP address"),
        1011 => never(Kind::Auth, "the Flex Web Service is not turned on in IBKR"),
        1010 | 1014 | 1016 | 1020 => never(
            Kind::Setup,
            "IBKR refused the request for the Flex query. Check [ibkr] query_id in finance.toml, and that the token \
             was copied whole",
        ),
        // Not generated yet, some of the day's data is not in, the server is busy, or too many requests.
        1001 | 1004..=1009 | 1018 | 1019 | 1021 => {
            Retry::NotReady(Failure::new(Kind::Ibkr, &code, "IBKR did not have the report ready in time"))
        }
        _ => never(Kind::Ibkr, "IBKR could not give the report"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_client_only_ever_sends_get() {
        let source = include_str!("client.rs");
        let code = source.split("#[cfg(test)]\nmod tests").next().unwrap();
        for method in [".post(", ".put(", ".patch(", ".delete(", ".head(", ".request(", "Method::"] {
            assert!(!code.contains(method), "client.rs uses {method}");
        }
        assert_eq!(code.matches(".get(url").count(), 1, "one place sends, and it sends GET");
        assert_eq!(code.matches("token.text()").count(), 1, "one place reads the token");
    }

    #[test]
    fn only_ibkrs_own_addresses_are_followed() {
        let usual = Url::parse(STATEMENTS[0]).unwrap();
        assert_eq!(statement_url(&usual, Some(STATEMENTS[2])).as_str(), STATEMENTS[2]);
        for given in [
            None,
            Some("https://evil.example/AccountManagement/FlexWebService/GetStatement"),
            Some("http://ndcdyn.interactivebrokers.com/AccountManagement/FlexWebService/GetStatement"),
            Some("https://ndcdyn.interactivebrokers.com.evil.example/AccountManagement/FlexWebService/GetStatement"),
            Some("https://ndcdyn.interactivebrokers.com/AccountManagement/Other"),
        ] {
            assert_eq!(statement_url(&usual, given), usual, "{given:?}");
        }
    }

    #[test]
    fn an_answer_is_a_reference_a_report_or_a_refusal_without_its_text() {
        let answer = |body: &str| read(body.as_bytes().to_vec(), &FlexToken::new("111122223333").unwrap());
        let response = |inner: &str| format!("<FlexStatementResponse timestamp='x'>{inner}</FlexStatementResponse>");
        let ready = response("<Status>Success</Status><ReferenceCode>123</ReferenceCode><url>https://x</url>");
        assert!(matches!(answer(&ready), Ok(Answer::Ready { code, url: Some(_) }) if code == "123"));
        assert!(matches!(answer("<FlexQueryResponse/>"), Ok(Answer::Report(_))));

        let refused = |code: &str| {
            let said = format!("<Status>Fail</Status><ErrorCode>{code}</ErrorCode><ErrorMessage>SECRET</ErrorMessage>");
            answer(&response(&said)).unwrap_err()
        };
        assert!(matches!(refused("1012"), Retry::Never(f) if f.kind == Kind::Auth && f.code == "ibkr_1012"));
        assert!(matches!(refused("1014"), Retry::Never(f) if f.kind == Kind::Setup));
        // What the real IBKR answers for a token it does not know, so the token has to be named too.
        assert!(matches!(refused("1020"), Retry::Never(f) if f.kind == Kind::Setup && f.to_string().contains("token")));
        assert!(matches!(refused("1019"), Retry::NotReady(_)));
        assert!(matches!(refused("SECRET"), Retry::Never(f) if f.code == "unrecognised"));
        for body in ["", "a,b,c\nSECRET", "<html>SECRET</html>", "<!DOCTYPE x [<!ENTITY a \"SECRET\">]><x>&a;</x>"] {
            assert!(matches!(answer(body), Err(Retry::Never(f)) if !f.to_string().contains("SECRET")), "{body}");
        }
    }
}
