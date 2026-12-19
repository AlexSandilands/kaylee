//! The dashboard: pages about the owner's accounts, on 127.0.0.1:8790, which Tailscale serves to the tailnet only.
//!
//! It only reads. It answers GET and HEAD, has no form that changes anything, and draws every figure from the same
//! fixed questions as Kaylee's tools, over a database opened read only. Every request must come through Tailscale
//! from the owner's login on the tailnet, never through Funnel, and every page is sent with a strict
//! Content-Security-Policy and `no-store`. Programs on the host could fake Tailscale's headers, as they could ask the
//! socket: the guard keeps out the internet and the rest of the tailnet, not the owner's own programs.

mod charts;
mod html;
pub(crate) mod pages;

use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    Router,
    extract::{Query, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use tokio::{net::TcpListener, sync::Semaphore};

use crate::{
    error::{Failure, Result},
    query::{self, Ctx, Refused},
    serve::Serve,
    settings::Settings,
};

/// Where Tailscale is told to send the dashboard's requests: `tailscale serve --https=8790 http://127.0.0.1:8790`.
pub const ADDRESS: (Ipv4Addr, u16) = (Ipv4Addr::LOCALHOST, PORT);
pub const PORT: u16 = 8790;
/// Pages drawn at the same time. More wait for their turn.
const AT_ONCE: usize = 4;
const TIME_TO_DRAW: Duration = Duration::from_secs(30);

/// What Tailscale gives to devices.
const TAILNET: [(IpAddr, u32); 2] = [
    (IpAddr::V4(Ipv4Addr::new(100, 64, 0, 0)), 10),
    (IpAddr::V6(Ipv6Addr::new(0xfd7a, 0x115c, 0xa1e0, 0, 0, 0, 0, 0)), 48),
];

/// No script, style or picture from anywhere else, nothing inline, and no frame around it.
const POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; \
                      form-action 'self'; base-uri 'none'; frame-ancestors 'none'";

const STYLE: &str = include_str!("style.css");
const SCRIPT: &str = include_str!("app.js");

struct App {
    serve: Arc<Serve>,
    drawing: Semaphore,
}

/// Listens on 127.0.0.1:8790. Only Tailscale should be in front of it.
pub async fn bind() -> Result<TcpListener> {
    TcpListener::bind(ADDRESS).await.map_err(|_| Failure::setup(format!("cannot listen on 127.0.0.1:{PORT}")))
}

pub async fn run(serve: Arc<Serve>, listener: TcpListener) -> Result<()> {
    axum::serve(listener, app(serve)).await.map_err(|_| Failure::setup("the dashboard stopped"))
}

pub fn app(serve: Arc<Serve>) -> Router {
    let app = Arc::new(App { serve, drawing: Semaphore::new(AT_ONCE) });
    Router::new()
        .route("/", get(overview))
        .route("/transactions", get(transactions))
        .route("/health", get(health))
        .route("/style.css", get(|| async { asset("text/css; charset=utf-8", STYLE) }))
        .route("/app.js", get(|| async { asset("text/javascript; charset=utf-8", SCRIPT) }))
        .fallback(|| async { page(StatusCode::NOT_FOUND, html::bare("Not found", "There is no such page.")) })
        .layer(middleware::from_fn_with_state(app.clone(), guard))
        .layer(middleware::from_fn(secure))
        .with_state(app)
}

/// Why a request was refused: said in the log, never to the caller.
fn refusal(headers: &HeaderMap, settings: &Settings) -> Option<&'static str> {
    let Some((host, login)) = settings.dashboard.allowed() else {
        return Some("the dashboard is off");
    };
    let one = |name: &str| {
        let mut values = headers.get_all(name).iter();
        match (values.next(), values.next()) {
            (Some(value), None) => value.to_str().ok(),
            _ => None,
        }
    };
    if headers.contains_key("tailscale-funnel-request") {
        return Some("through Funnel");
    }
    let from = one("x-forwarded-for").and_then(|text| text.trim().parse::<IpAddr>().ok());
    if !from.is_some_and(|address| TAILNET.iter().any(|range| within(address, *range))) {
        return Some("not from the tailnet");
    }
    let asked = one("host").map(str::to_ascii_lowercase);
    if asked.as_deref() != Some(host) && asked != Some(format!("{host}:{PORT}")) {
        return Some("for another host");
    }
    if one("tailscale-user-login") != Some(login) {
        return Some("not the owner's login");
    }
    None
}

fn within(address: IpAddr, (first, length): (IpAddr, u32)) -> bool {
    // `to_canonical` turns ::ffff:1.2.3.4, the same address in another spelling, into 1.2.3.4.
    match (address.to_canonical(), first) {
        (IpAddr::V4(address), IpAddr::V4(first)) => (address.to_bits() ^ first.to_bits()) >> (32 - length) == 0,
        (IpAddr::V6(address), IpAddr::V6(first)) => (address.to_bits() ^ first.to_bits()) >> (128 - length) == 0,
        _ => false,
    }
}

/// Every request: the settings, read again so a change needs no restart, then who is asking, then one of the few
/// pages that may be drawn at once. The log has the page and the outcome, never the query string.
async fn guard(State(app): State<Arc<App>>, mut request: Request, next: Next) -> Response {
    let started = Instant::now();
    let shown = match request.uri().path() {
        path @ ("/" | "/transactions" | "/health" | "/style.css" | "/app.js") => path.to_owned(),
        _ => "another path".to_owned(),
    };
    let settings = match Settings::load(&app.serve.settings, app.serve.settings_owner) {
        Ok(settings) => settings,
        Err(failure) => {
            app.serve.log.line(format!("dashboard refused: {failure}"));
            return forbidden();
        }
    };
    if let Some(why) = refusal(request.headers(), &settings) {
        app.serve.log.line(format!("dashboard refused {shown}: {why}"));
        return forbidden();
    }
    let Ok(Ok(_turn)) = tokio::time::timeout(TIME_TO_DRAW, app.drawing.acquire()).await else {
        return page(StatusCode::SERVICE_UNAVAILABLE, html::bare("Busy", "Too many pages at once. Try again."));
    };
    request.extensions_mut().insert(Arc::new(settings));
    let response = next.run(request).await;
    app.serve.log.line(format!("dashboard {shown} {} {}ms", response.status().as_u16(), started.elapsed().as_millis()));
    response
}

fn forbidden() -> Response {
    page(StatusCode::FORBIDDEN, html::bare("Not here", "This dashboard is only for its owner, on the tailnet."))
}

/// The same strict headers on every answer, refusals included.
async fn secure(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    for (name, value) in [
        ("content-security-policy", POLICY),
        ("cache-control", "no-store"),
        ("referrer-policy", "no-referrer"),
        ("x-content-type-options", "nosniff"),
        ("x-frame-options", "DENY"),
        ("cross-origin-opener-policy", "same-origin"),
        ("cross-origin-resource-policy", "same-origin"),
        ("permissions-policy", "camera=(), microphone=(), geolocation=(), payment=()"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}

fn page(status: StatusCode, body: String) -> Response {
    (status, [(header::CONTENT_TYPE, "text/html; charset=utf-8")], body).into_response()
}

fn asset(kind: &'static str, body: &'static str) -> Response {
    ([(header::CONTENT_TYPE, kind)], body).into_response()
}

/// Draws a page from the database, away from the async threads, as SQLite blocks.
async fn draw(
    app: Arc<App>,
    settings: Arc<Settings>,
    work: impl FnOnce(&Ctx) -> std::result::Result<String, Refused> + Send + 'static,
) -> Response {
    let database = app.serve.database.clone();
    let backups = app.serve.backups.clone();
    let drawn = tokio::task::spawn_blocking(move || {
        let conn = query::open_read_only(&database)?;
        let ctx = Ctx { conn: &conn, settings: &settings, now: jiff::Timestamp::now(), backups: &backups };
        work(&ctx)
    });
    match tokio::time::timeout(TIME_TO_DRAW, drawn).await {
        Ok(Ok(Ok(body))) => page(StatusCode::OK, body),
        Ok(Ok(Err(Refused(why)))) => page(StatusCode::SERVICE_UNAVAILABLE, html::bare("No data", &why)),
        Ok(Err(_)) => page(StatusCode::INTERNAL_SERVER_ERROR, html::bare("Failed", "The page could not be drawn.")),
        Err(_) => page(StatusCode::SERVICE_UNAVAILABLE, html::bare("Too slow", "The page took too long.")),
    }
}

async fn overview(State(app): State<Arc<App>>, axum::Extension(settings): axum::Extension<Arc<Settings>>) -> Response {
    draw(app, settings, pages::overview).await
}

async fn transactions(
    State(app): State<Arc<App>>,
    axum::Extension(settings): axum::Extension<Arc<Settings>>,
    Query(filters): Query<HashMap<String, String>>,
) -> Response {
    draw(app, settings, move |ctx| pages::transactions(ctx, &filters)).await
}

async fn health(State(app): State<Arc<App>>, axum::Extension(settings): axum::Extension<Arc<Settings>>) -> Response {
    draw(app, settings, pages::health).await
}
