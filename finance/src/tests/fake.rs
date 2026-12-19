//! A fake Redbark on 127.0.0.1, shaped by Redbark's documentation of `2026-10-01.wattle`. It answers every method and
//! path, so that a request the client should never send is seen and recorded instead of failing to connect.
//!
//! Brokerage accounts answer `/v2/holdings` and `/v2/trades` only, and only on the Professional plan; the bank
//! endpoints refuse them, as Redbark documents.
//!
//! Faults are queued per path and used once each: an error status with a code and `Retry-After`, a slow answer, a body
//! cut off on the way, JSON that ends early, and a page link that has expired.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Router,
    body::Body,
    extract::State,
    http::{HeaderMap, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use jiff::civil::Date;
use serde_json::{Value, json};

use crate::redbark::client::VERSION;

#[derive(Clone, Debug)]
pub enum Fault {
    /// An error answer: status, Redbark code, and `Retry-After` in seconds.
    Status(u16, &'static str, Option<&'static str>),
    /// Waits this long before answering.
    Slow(Duration),
    /// Starts an answer and drops the connection halfway.
    CutOff,
    /// A whole answer, of JSON that stops halfway.
    Truncated,
    /// An error whose message and code echo the Authorization header, as a broken server might.
    EchoKey(u16),
    /// An error that echoes the bare key as its request id, in the header alone, where it looks like one.
    EchoKeyAsRequestId(u16),
}

#[derive(Clone, Debug)]
pub struct Seen {
    pub method: Method,
    pub path: String,
    pub query: String,
    pub authorization: String,
    pub version: Option<String>,
}

#[derive(Default)]
pub struct Data {
    pub me: Value,
    pub connections: Vec<Value>,
    pub accounts: Vec<Value>,
    pub balances: Vec<Value>,
    pub transactions: Vec<Value>,
    pub holdings: Vec<Value>,
    pub trades: Vec<Value>,
    /// The plan has brokerage data (Professional). Without it, holdings and trades answer 403.
    pub professional: bool,
    /// Faults by path, such as "/v2/transactions"; the first one queued is used first.
    pub faults: Vec<(String, Fault)>,
    /// A fault for the page with this offset of the next transactions list, once.
    pub page_fault: Option<(usize, Fault)>,
    pub seen: Vec<Seen>,
    /// Rows per page, small so that lists have several pages.
    pub page_size: usize,
    /// Answer each page's rows oldest first instead of newest first.
    pub reverse: bool,
    /// Transactions of this account answer 500, as if Redbark broke halfway through a run.
    pub broken_account: Option<String>,
    /// Transactions lists from this day answer 500.
    pub broken_from: Option<String>,
    /// The oldest `from` Redbark accepts.
    pub oldest: Option<Date>,
    pub expected_key: String,
    /// `http://127.0.0.1:PORT`, for absolute page links as Redbark sends them.
    pub origin: String,
}

#[derive(Clone)]
pub struct Fake {
    pub url: String,
    pub data: Arc<Mutex<Data>>,
}

impl Fake {
    pub async fn start(data: Data) -> Fake {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let url = format!("{origin}/v2");
        let data = Arc::new(Mutex::new(Data { origin, ..data }));
        let app = Router::new().fallback(answer).with_state(data.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Fake { url, data }
    }

    pub fn fault(&self, path: &str, fault: Fault) {
        self.data.lock().unwrap().faults.push((path.into(), fault));
    }

    pub fn seen(&self) -> Vec<Seen> {
        self.data.lock().unwrap().seen.clone()
    }

    pub fn forget_seen(&self) {
        self.data.lock().unwrap().seen.clear();
    }

    pub fn with<T>(&self, change: impl FnOnce(&mut Data) -> T) -> T {
        change(&mut self.data.lock().unwrap())
    }
}

async fn answer(State(data): State<Arc<Mutex<Data>>>, method: Method, uri: Uri, headers: HeaderMap) -> Response {
    let path = uri.path().to_owned();
    let query = uri.query().unwrap_or_default().to_owned();
    let authorization = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
    let version = headers.get("redbark-version").and_then(|v| v.to_str().ok()).map(str::to_owned);
    let params: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes()).into_owned().collect();

    let (fault, result) = {
        let mut data = data.lock().unwrap();
        data.seen.push(Seen {
            method: method.clone(),
            path: path.clone(),
            query: query.clone(),
            authorization: authorization.clone(),
            version: version.clone(),
        });
        let fault = data.faults.iter().position(|(on, _)| *on == path).map(|at| data.faults.remove(at).1);
        let result = if method != Method::GET {
            Err((405, "route_missing"))
        } else if version.as_deref() != Some(VERSION) {
            Err((400, "version_required"))
        } else if authorization != format!("Bearer {}", data.expected_key) {
            Err((401, "api_key_invalid"))
        } else {
            route(&mut data, &path, &params)
        };
        (fault, result)
    };

    if let Some(fault) = fault {
        match fault {
            Fault::Status(status, code, retry_after) => {
                let mut response = error(status, code);
                if let Some(seconds) = retry_after {
                    response.headers_mut().insert(header::RETRY_AFTER, seconds.parse().unwrap());
                }
                return response;
            }
            Fault::Slow(wait) => tokio::time::sleep(wait).await,
            Fault::CutOff => {
                // The first part goes out with the headers; the connection breaks a moment later.
                let parts = futures_util::stream::unfold(0, |part| async move {
                    match part {
                        0 => Some((Ok("{\"object\":\"list\",\"data\":["), 1)),
                        1 => {
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            Some((Err(std::io::Error::other("cut off")), 2))
                        }
                        _ => None,
                    }
                });
                let body = Body::from_stream(parts);
                return Response::builder().status(200).body(body).unwrap();
            }
            Fault::Truncated => {
                return Response::builder()
                    .status(200)
                    .body(Body::from("{\"object\":\"list\",\"data\":[{\"id\""))
                    .unwrap();
            }
            Fault::EchoKeyAsRequestId(status) => {
                let body = json!({ "error": { "type": "api_error", "code": "internal_error", "message": "",
                    "param": null, "doc_url": "" } });
                return Response::builder()
                    .status(status)
                    .header("request-id", authorization.trim_start_matches("Bearer "))
                    .body(Body::from(body.to_string()))
                    .unwrap();
            }
            Fault::EchoKey(status) => {
                let body = json!({ "error": { "type": "authentication_error", "code": authorization,
                    "message": format!("bad key {authorization}"), "param": null, "doc_url": "",
                    "request_id": authorization } });
                return Response::builder()
                    .status(status)
                    .header("request-id", authorization.replace(' ', "_"))
                    .body(Body::from(body.to_string()))
                    .unwrap();
            }
        }
    }
    match result {
        Ok(body) => Response::builder()
            .status(200)
            .header("request-id", "req_fake01")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
        Err((status, code)) => error(status, code),
    }
}

fn error(status: u16, code: &str) -> Response {
    let body = json!({ "error": { "type": "invalid_request_error", "code": code, "message": "fake",
        "param": null, "doc_url": "https://redbark.com/docs", "request_id": "req_fake01" } });
    (StatusCode::from_u16(status).unwrap(), [(header::CONTENT_TYPE, "application/json")], body.to_string())
        .into_response()
}

fn param<'a>(params: &'a [(String, String)], name: &str) -> Option<&'a str> {
    params.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
}

fn route(data: &mut Data, path: &str, params: &[(String, String)]) -> Result<Value, (u16, &'static str)> {
    match path {
        "/v2/me" => Ok(data.me.clone()),
        "/v2/connections" => Ok(list(data.connections.clone(), None)),
        "/v2/accounts" => Ok(list(data.accounts.clone(), None)),
        "/v2/balances" => {
            let asked: Vec<&str> = params.iter().filter(|(key, _)| key == "account").map(|(_, v)| v.as_str()).collect();
            if asked.is_empty() {
                return Err((400, "parameter_missing"));
            }
            if asked.iter().any(|id| is_brokerage(data, id)) {
                return Err((400, "wrong_endpoint_for_category"));
            }
            let found = asked
                .iter()
                .filter_map(|id| data.balances.iter().find(|balance| balance["account"] == *id).cloned())
                .collect();
            Ok(list(found, None))
        }
        "/v2/transactions" => transactions(data, params),
        "/v2/holdings" | "/v2/trades" => brokerage(data, path, params),
        _ => Err((404, "route_missing")),
    }
}

fn is_brokerage(data: &Data, account: &str) -> bool {
    data.accounts.iter().any(|known| known["id"] == account && known["category"] == "brokerage")
}

/// Holdings or trades of one brokerage account, newest trades first. The page token is the filters and an offset.
fn brokerage(data: &mut Data, path: &str, params: &[(String, String)]) -> Result<Value, (u16, &'static str)> {
    let (account, from, to, offset) = match param(params, "page") {
        Some(page) => {
            let parts: Vec<&str> = page.split('|').collect();
            let [account, from, to, offset] = parts[..] else { return Err((400, "page_invalid")) };
            (account.to_owned(), from.to_owned(), to.to_owned(), offset.parse().unwrap())
        }
        None => (
            param(params, "account").ok_or((400, "parameter_missing"))?.to_owned(),
            param(params, "from").unwrap_or("0000-01-01").to_owned(),
            param(params, "to").unwrap_or("9999-12-31").to_owned(),
            0usize,
        ),
    };
    if !data.accounts.iter().any(|known| known["id"] == account.as_str()) {
        return Err((404, "resource_missing"));
    }
    if !is_brokerage(data, &account) {
        return Err((400, "wrong_endpoint_for_category"));
    }
    if !data.professional {
        return Err((403, "professional_required"));
    }
    let mut rows: Vec<Value> = if path == "/v2/holdings" {
        data.holdings.iter().filter(|row| row["account"] == account.as_str()).cloned().collect()
    } else {
        data.trades
            .iter()
            .filter(|row| row["account"] == account.as_str())
            .filter(|row| {
                let day = &row["trade_date"].as_str().unwrap()[..10];
                from.as_str() <= day && day <= to.as_str()
            })
            .cloned()
            .collect()
    };
    if path == "/v2/trades" {
        rows.sort_by(|a, b| b["trade_date"].as_str().cmp(&a["trade_date"].as_str()));
    }
    let size = data.page_size.max(1);
    let page: Vec<Value> = rows.iter().skip(offset).take(size).cloned().collect();
    let next = (offset + size < rows.len())
        .then(|| format!("{}{path}?page={account}%7C{from}%7C{to}%7C{}", data.origin, offset + size));
    Ok(list(page, next))
}

fn list(items: Vec<Value>, next: Option<String>) -> Value {
    json!({ "object": "list", "data": items, "next_page_url": next, "previous_page_url": null })
}

/// The page token is the filters and an offset in plain text. Redbark's are opaque; the client never reads them.
fn transactions(data: &mut Data, params: &[(String, String)]) -> Result<Value, (u16, &'static str)> {
    let (account, from, to, pending, offset) = match param(params, "page") {
        Some(page) => {
            let parts: Vec<&str> = page.split('|').collect();
            let [account, from, to, pending, offset] = parts[..] else { return Err((400, "page_invalid")) };
            (account.to_owned(), from.to_owned(), to.to_owned(), pending == "true", offset.parse().unwrap())
        }
        None => (
            param(params, "account").ok_or((400, "parameter_missing"))?.to_owned(),
            param(params, "from").ok_or((400, "parameter_missing"))?.to_owned(),
            param(params, "to").ok_or((400, "parameter_missing"))?.to_owned(),
            param(params, "include_pending") == Some("true"),
            0usize,
        ),
    };
    if data.broken_account.as_deref() == Some(account.as_str()) || data.broken_from.as_deref() == Some(from.as_str()) {
        return Err((500, "internal_error"));
    }
    if let Some((at, _)) = &data.page_fault
        && *at == offset
    {
        let (_, fault) = data.page_fault.take().unwrap();
        if let Fault::Status(status, code, _) = fault {
            return Err((status, code));
        }
    }
    let (from_day, to_day): (Date, Date) = (from.parse().unwrap(), to.parse().unwrap());
    if from_day > to_day {
        return Err((400, "invalid_date_range"));
    }
    if data.oldest.is_some_and(|oldest| from_day < oldest) {
        return Err((400, "from_too_old"));
    }
    if !data.accounts.iter().any(|known| known["id"] == account.as_str()) {
        return Err((404, "resource_missing"));
    }
    if is_brokerage(data, &account) {
        return Err((400, "wrong_endpoint_for_category"));
    }
    let mut rows: Vec<Value> = data
        .transactions
        .iter()
        .filter(|row| row["account"] == account.as_str())
        .filter(|row| pending || row["status"] != "pending")
        .filter(|row| {
            let day: Date = row["date"].as_str().unwrap().parse().unwrap();
            from_day <= day && day <= to_day
        })
        .cloned()
        .collect();
    // Newest first, as Redbark lists them.
    rows.sort_by(|a, b| b["date"].as_str().cmp(&a["date"].as_str()).then(b["id"].as_str().cmp(&a["id"].as_str())));
    let size = data.page_size.max(1);
    let mut page: Vec<Value> = rows.iter().skip(offset).take(size).cloned().collect();
    if data.reverse {
        page.reverse();
    }
    let next = (offset + size < rows.len()).then(|| {
        format!("{}/v2/transactions?page={account}%7C{from}%7C{to}%7C{pending}%7C{}", data.origin, offset + size)
    });
    let mut body = list(page, next);
    body["read_at"] = json!("2026-12-18T22:00:00.000Z");
    body["from_cache"] = json!(false);
    Ok(body)
}
