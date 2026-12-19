//! The only code that talks to Redbark. It can send GET requests and nothing else, and only to the paths in
//! `ALLOWED`, on the host of `BASE`. Redbark has no endpoint that moves money, and this client could not call one
//! if it had: there is one `get`, the URL is built from an `Endpoint` or checked page link, and `allowed` checks it
//! again just before sending. `tests::the_client_only_ever_sends_get` reads this file to keep it that way.
//!
//! Retries: 429 and 503 wait for `Retry-After`, or back off from 2 s to 5 min with jitter, up to 5 tries. 401 and 403
//! stop at once. Nothing waits past the run's deadline. One request is in flight at a time, with a gap between them.

use std::time::Duration;

use jiff::civil::Date;
use reqwest::{
    StatusCode,
    header::{AUTHORIZATION, HeaderValue, RETRY_AFTER},
};
use serde_json::Value;
use tokio::time::{Instant, sleep};
use url::Url;

use crate::{
    error::{Failure, Kind, Result},
    log::Log,
    redbark::AccountId,
    secret::Secret,
};

pub const BASE: &str = "https://api.redbark.com/v2";
/// Required on every request. A new version is a change to this code, after reading what changed.
pub const VERSION: &str = "2026-10-01.wattle";
const MAX_TRIES: u32 = 5;
/// Redbark's largest page is 100 rows; this is far above any answer it sends.
const MAX_BODY: usize = 16 << 20;
const PAGE: &str = "100";

/// Each allowed path below the base, and the query parameters it may carry.
const ALLOWED: &[(&str, &[&str])] = &[
    ("/me", &[]),
    ("/connections", &["limit", "page"]),
    ("/accounts", &["limit", "page"]),
    ("/balances", &["account", "limit", "page"]),
    ("/transactions", &["account", "from", "to", "include_pending", "limit", "page"]),
    // Brokerage accounts only, and only on Redbark's Professional plan.
    ("/holdings", &["account", "limit", "page"]),
    ("/trades", &["account", "from", "to", "limit", "page"]),
];

/// What can be asked for. There is no variant for anything that writes.
pub enum Endpoint<'a> {
    Me,
    Connections,
    Accounts,
    Balances(&'a [AccountId]),
    Transactions { account: &'a AccountId, from: Date, to: Date, pending: bool },
    Holdings(&'a AccountId),
    Trades { account: &'a AccountId, from: Date, to: Date },
}

impl Endpoint<'_> {
    fn url(&self, base: &Url) -> Url {
        let mut url = base.clone();
        let (path, query): (&str, Vec<(&str, String)>) = match self {
            Endpoint::Me => ("/me", vec![]),
            Endpoint::Connections => ("/connections", vec![("limit", PAGE.into())]),
            Endpoint::Accounts => ("/accounts", vec![("limit", PAGE.into())]),
            Endpoint::Balances(accounts) => {
                let mut query: Vec<_> = accounts.iter().map(|id| ("account", id.as_str().to_owned())).collect();
                query.push(("limit", PAGE.into()));
                ("/balances", query)
            }
            Endpoint::Transactions { account, from, to, pending } => (
                "/transactions",
                vec![
                    ("account", account.as_str().to_owned()),
                    ("from", from.to_string()),
                    ("to", to.to_string()),
                    ("include_pending", pending.to_string()),
                    ("limit", PAGE.into()),
                ],
            ),
            Endpoint::Holdings(account) => {
                ("/holdings", vec![("account", account.as_str().to_owned()), ("limit", PAGE.into())])
            }
            Endpoint::Trades { account, from, to } => (
                "/trades",
                vec![
                    ("account", account.as_str().to_owned()),
                    ("from", from.to_string()),
                    ("to", to.to_string()),
                    ("limit", PAGE.into()),
                ],
            ),
        };
        url.set_path(&format!("{}{path}", base.path()));
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        url
    }
}

/// Whether `url` is one this client may request: the base's scheme, host and port, an allowed path, and only that
/// path's query parameters. Page links from Redbark are checked here too.
pub fn allowed(base: &Url, url: &Url) -> bool {
    let same_origin = url.scheme() == base.scheme()
        && url.host_str() == base.host_str()
        && url.port_or_known_default() == base.port_or_known_default()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none();
    let Some(path) = url.path().strip_prefix(base.path()) else { return false };
    let Some((_, params)) = ALLOWED.iter().find(|(allowed, _)| *allowed == path) else { return false };
    same_origin && url.query_pairs().all(|(name, _)| params.contains(&name.as_ref()))
}

/// How long things take. Tests shrink a second so that retries do not hold them up.
#[derive(Clone, Copy, Debug)]
pub struct Pace {
    pub second: Duration,
    /// For one request, from sending to the last byte.
    pub timeout: Duration,
}

impl Pace {
    pub const REAL: Pace = Pace { second: Duration::from_secs(1), timeout: Duration::from_secs(60) };
}

pub struct Client {
    http: reqwest::Client,
    base: Url,
    key: HeaderValue,
    pace: Pace,
    deadline: Instant,
    last_sent: Option<Instant>,
    log: Log,
    /// Requests sent, for the run's record.
    pub sent: u32,
}

impl Client {
    /// The client for the real Redbark. Nothing outside the tests can point it anywhere else.
    pub fn new(key: &Secret, deadline: Instant, log: Log) -> Result<Client> {
        Client::build(Url::parse(BASE).expect("BASE is a URL"), key, Pace::REAL, deadline, log)
    }

    #[cfg(test)]
    pub fn for_tests(base: &str, key: &Secret, pace: Pace, deadline: Instant, log: Log) -> Client {
        Client::build(Url::parse(base).unwrap(), key, pace, deadline, log).unwrap()
    }

    fn build(base: Url, key: &Secret, pace: Pace, deadline: Instant, log: Log) -> Result<Client> {
        let http = reqwest::Client::builder()
            .https_only(base.scheme() == "https")
            // A redirect could take the key to another host.
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(20).min(pace.timeout))
            .user_agent(concat!("kaylee-finance/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|_| Failure::setup("the HTTPS client cannot start"))?;
        Ok(Client { http, base, key: key.bearer(), pace, deadline, last_sent: None, log, sent: 0 })
    }

    /// One object, such as `/me`.
    pub async fn get(&mut self, endpoint: Endpoint<'_>) -> Result<Value> {
        let url = endpoint.url(&self.base);
        self.send(&url).await
    }

    /// Every item of a list, following `next_page_url` to the end. A page link that Redbark no longer accepts
    /// (`page_invalid`) starts the list again, once.
    pub async fn list(&mut self, endpoint: Endpoint<'_>) -> Result<Vec<Value>> {
        let first = endpoint.url(&self.base);
        let mut restarted = false;
        'again: loop {
            let mut items = Vec::new();
            let mut url = first.clone();
            loop {
                let page = match self.send(&url).await {
                    Ok(page) => page,
                    Err(failure) if failure.code == "page_invalid" && url != first && !restarted => {
                        self.log.line("redbark: a page link expired, so the list starts again");
                        restarted = true;
                        continue 'again;
                    }
                    Err(failure) => return Err(failure),
                };
                let Some(data) = page.get("data").and_then(Value::as_array) else {
                    return Err(Failure::shape("a list from Redbark has no data array"));
                };
                items.extend(data.iter().cloned());
                match page.get("next_page_url") {
                    None | Some(Value::Null) => return Ok(items),
                    Some(Value::String(next)) => url = self.next_page(&first, next)?,
                    Some(_) => return Err(Failure::shape("next_page_url is not a link")),
                }
            }
        }
    }

    /// A page link from Redbark, which must lead to the same list on the same host.
    fn next_page(&self, first: &Url, next: &str) -> Result<Url> {
        let url = Url::options().base_url(Some(&self.base)).parse(next).ok();
        match url {
            Some(url) if allowed(&self.base, &url) && url.path() == first.path() => Ok(url),
            _ => Err(Failure::shape("next_page_url leads somewhere this client does not go")),
        }
    }

    async fn send(&mut self, url: &Url) -> Result<Value> {
        if !allowed(&self.base, url) {
            return Err(Failure::new(Kind::Setup, "not_allowed", "a request outside the allowed paths was stopped"));
        }
        let mut last = Failure::new(Kind::Network, "no_answer", "Redbark did not answer");
        for attempt in 1..=MAX_TRIES {
            self.keep_gap().await?;
            self.sent += 1;
            let wait = match self.try_once(url).await {
                Ok(value) => return Ok(value),
                Err(Retry::Never(failure)) => return Err(failure),
                Err(Retry::After(failure, wait)) => {
                    last = failure;
                    wait.unwrap_or_else(|| self.backoff(attempt))
                }
            };
            if attempt == MAX_TRIES {
                break;
            }
            if Instant::now() + wait > self.deadline {
                return Err(Failure::new(
                    Kind::Deadline,
                    "deadline",
                    "waiting for Redbark would pass the run's deadline",
                ));
            }
            self.log.line(format!(
                "redbark: {} on try {attempt} of {MAX_TRIES}, waiting {} s",
                last.code,
                wait.as_millis().div_ceil(self.pace.second.as_millis().max(1))
            ));
            sleep(wait).await;
        }
        Err(last)
    }

    async fn try_once(&self, url: &Url) -> Result<Value, Retry> {
        let sent = self
            .http
            .get(url.clone())
            .header(AUTHORIZATION, self.key.clone())
            .header("Redbark-Version", VERSION)
            .timeout(self.pace.timeout)
            .send()
            .await;
        let mut response = match sent {
            Ok(response) => response,
            Err(error) => return Err(Retry::After(network(&error), None)),
        };
        let status = response.status();
        let retry_after = response.headers().get(RETRY_AFTER).and_then(|value| self.retry_after(value));
        let request_id = response.headers().get("request-id").and_then(|value| value.to_str().ok()).map(str::to_owned);

        let mut body = Vec::new();
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) if body.len() + chunk.len() <= MAX_BODY => body.extend_from_slice(&chunk),
                Ok(Some(_)) => return Err(Retry::Never(Failure::shape("Redbark's answer is too large"))),
                Ok(None) => break,
                // Cut off on the way: worth another try.
                Err(_) => {
                    return Err(Retry::After(
                        Failure::new(Kind::Network, "cut_off", "Redbark's answer was cut off"),
                        None,
                    ));
                }
            }
        }

        if status == StatusCode::OK {
            return serde_json::from_slice(&body).map_err(|_| {
                let mut failure = Failure::shape("Redbark's answer is not complete JSON");
                failure.request_id = Failure::from_redbark(Kind::Shape, 200, None, request_id.as_deref()).request_id;
                Retry::Never(failure)
            });
        }
        let error: Option<Value> = serde_json::from_slice(&body).ok();
        let field = |name: &str| error.as_ref()?.get("error")?.get(name)?.as_str().map(str::to_owned);
        let request_id = field("request_id").or(request_id);
        let failure =
            |kind| Failure::from_redbark(kind, status.as_u16(), field("code").as_deref(), request_id.as_deref());
        Err(match status.as_u16() {
            401 | 403 => Retry::Never(failure(Kind::Auth)),
            429 | 503 => Retry::After(failure(Kind::Redbark), retry_after),
            _ => Retry::Never(failure(Kind::Redbark)),
        })
    }

    /// `Retry-After` in seconds, at most 5 min. A date or anything else falls back to the backoff.
    fn retry_after(&self, value: &HeaderValue) -> Option<Duration> {
        let seconds: u32 = value.to_str().ok()?.trim().parse().ok()?;
        Some(self.pace.second * seconds.clamp(1, 300))
    }

    /// 2 s, 4 s, 8 s… up to 5 min, each with up to a quarter more at random, so that retries do not line up.
    fn backoff(&self, attempt: u32) -> Duration {
        let seconds = (2u32 << (attempt - 1).min(8)).min(300);
        let base = self.pace.second * seconds;
        base + base.mul_f64(rand::random::<f64>() / 4.0)
    }

    /// One request at a time, and at least 2 s between them: Redbark's transactions allow 30 a minute.
    async fn keep_gap(&mut self) -> Result<()> {
        if let Some(last) = self.last_sent {
            let next = last + self.pace.second * 2;
            if next > self.deadline {
                return Err(Failure::new(Kind::Deadline, "deadline", "the run's time is up"));
            }
            tokio::time::sleep_until(next).await;
        }
        self.last_sent = Some(Instant::now());
        Ok(())
    }
}

enum Retry {
    Never(Failure),
    /// Worth another try, after this long if Redbark said.
    After(Failure, Option<Duration>),
}

/// reqwest's own text names the URL, so only the kind of failure is kept.
fn network(error: &reqwest::Error) -> Failure {
    let code = if error.is_timeout() {
        "timeout"
    } else if error.is_connect() {
        "connect"
    } else {
        "network"
    };
    Failure::new(Kind::Network, code, "Redbark could not be reached")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Url {
        Url::parse(BASE).unwrap()
    }

    #[test]
    fn the_client_only_ever_sends_get() {
        let source = include_str!("client.rs");
        let code = source.split("#[cfg(test)]\nmod tests").next().unwrap();
        for method in [".post(", ".put(", ".patch(", ".delete(", ".head(", ".request(", "Method::"] {
            assert!(!code.contains(method), "client.rs uses {method}");
        }
        assert_eq!(code.matches(".get(url").count(), 1, "one place sends, and it sends GET");
    }

    #[test]
    fn every_endpoint_builds_an_allowed_url() {
        let account = AccountId::new("acct_Joint01").unwrap();
        let accounts = [account.clone()];
        let date = jiff::civil::date(2026, 12, 1);
        let endpoints = [
            Endpoint::Me,
            Endpoint::Connections,
            Endpoint::Accounts,
            Endpoint::Balances(&accounts),
            Endpoint::Transactions { account: &account, from: date, to: date, pending: true },
            Endpoint::Holdings(&account),
            Endpoint::Trades { account: &account, from: date, to: date },
        ];
        for endpoint in endpoints {
            let url = endpoint.url(&base());
            assert!(allowed(&base(), &url), "{url}");
            assert!(url.as_str().starts_with("https://api.redbark.com/v2/"), "{url}");
        }
    }

    #[test]
    fn nothing_else_is_allowed() {
        let refused = [
            "https://api.redbark.com/v2/api_keys",
            "https://api.redbark.com/v2/api_keys/key_1/rotate",
            "https://api.redbark.com/v2/accounts/acct_1",
            "https://api.redbark.com/v2/transactions/txn_1",
            "https://api.redbark.com/v2/syncs",
            "https://api.redbark.com/v2/destinations",
            "https://api.redbark.com/v2/finance/accounts/add",
            "https://api.redbark.com/v2/me/",
            "https://api.redbark.com/v2/../v1/me",
            "https://api.redbark.com/v3/me",
            "https://api.redbark.com/me",
            "http://api.redbark.com/v2/me",
            "https://api.redbark.com:8443/v2/me",
            "https://evil.example/v2/me",
            "https://api.redbark.com.evil.example/v2/me",
            "https://user:pw@api.redbark.com/v2/me",
            "https://api.redbark.com/v2/me#x",
            "https://api.redbark.com/v2/me?expand=key",
            "https://api.redbark.com/v2/accounts?connection=conn_1&delete=true",
            "https://api.redbark.com/v2/transactions?account=acct_1&method=POST",
            "https://api.redbark.com/v2/holdings/hld_1",
            "https://api.redbark.com/v2/holdings?account=acct_1&from=2026-01-01",
            "https://api.redbark.com/v2/trades/trd_1",
            "https://api.redbark.com/v2/trades?account=acct_1&include_pending=true",
            "https://api.redbark.com/v2/brokerage/link",
        ];
        for url in refused {
            assert!(!allowed(&base(), &Url::parse(url).unwrap()), "{url}");
        }
    }

    #[test]
    fn page_links_must_stay_on_the_same_list() {
        let key = Secret::new("rbk_test0123456789").unwrap();
        let client = Client::build(base(), &key, Pace::REAL, Instant::now(), Log::default()).unwrap();
        let first = base().join("v2/transactions?account=acct_1").unwrap();
        assert!(client.next_page(&first, "https://api.redbark.com/v2/transactions?page=abc").is_ok());
        assert!(client.next_page(&first, "/v2/transactions?page=abc").is_ok());
        for next in [
            "https://api.redbark.com/v2/accounts?page=abc",
            "https://evil.example/v2/transactions?page=abc",
            "https://api.redbark.com/v2/transactions?page=abc&from=2000-01-01&x=1",
        ] {
            assert!(client.next_page(&first, next).is_err(), "{next}");
        }
    }
}
