//! The dashboard: pages about the owner's accounts, on a socket that only Tailscale may open, served to the tailnet
//! on port 8790.
//!
//! It only reads. It answers GET and HEAD, has no form that changes anything, and draws every figure from the same
//! fixed questions as Kaylee's tools, over a database opened read only. Every request must come through Tailscale
//! from the owner's login on the tailnet, never through Funnel, and every page is sent with a strict
//! Content-Security-Policy and `no-store`. Tailscale's headers are believed because nothing but tailscaled, as root,
//! can connect: on a port, any user on the host could have sent them. And since Tailscale's login belongs to a device,
//! not a person, only the owner's devices named in the settings are let in: not this host, where tailscaled serves
//! the port to any program from the host's own address, nor any other device signed in as the owner.

mod charts;
mod html;
pub(crate) mod pages;

use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    path::Path,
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
    serve::Listener,
};
use tokio::{
    net::{UnixListener, UnixStream, unix::SocketAddr},
    sync::Semaphore,
};

use crate::{
    error::{Failure, Result},
    query::{self, Ctx, Refused},
    serve::{self, Serve},
    settings::Settings,
};

/// Where Tailscale is told to send the dashboard's requests, in the read service's runtime folder:
/// `tailscale serve --https=8790 unix:/run/kaylee-finance/dashboard.sock`.
pub const SOCKET: &str = "dashboard.sock";
/// The port Tailscale serves it on, which the request names in `X-Forwarded-Host`.
pub const PORT: u16 = 8790;
/// tailscaled runs as root.
pub const TAILSCALE_UID: u32 = 0;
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

/// The dashboard's socket, which only `uid` may use: tailscaled, except in tests.
pub struct Door {
    listener: UnixListener,
    uid: u32,
}

/// Listens at `path`. The socket is the service's own user's alone (0600), which keeps every other user out but
/// root; each connection is checked for `uid` as well, so a looser mode could not let anyone else in.
pub fn bind(path: &Path, uid: u32) -> Result<Door> {
    Ok(Door { listener: serve::socket(path, 0o600)?, uid })
}

impl Listener for Door {
    type Io = UnixStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (UnixStream, SocketAddr) {
        loop {
            match self.listener.accept().await {
                // Anyone else is hung up on before a byte is read.
                Ok((stream, address)) => {
                    if stream.peer_cred().is_ok_and(|cred| cred.uid() == self.uid) {
                        return (stream, address);
                    }
                }
                // Out of file handles, say. Wait a moment rather than spin.
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.listener.local_addr()
    }
}

pub async fn run(serve: Arc<Serve>, door: Door) -> Result<()> {
    axum::serve(door, app(serve)).await.map_err(|_| Failure::setup("the dashboard stopped"))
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
    let Some(allowed) = settings.dashboard.allowed() else {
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
    let Some(from) = one("x-forwarded-for").and_then(|text| text.trim().parse::<IpAddr>().ok()) else {
        return Some("not from the tailnet");
    };
    if !is_tailnet_address(from) {
        return Some("not from the tailnet");
    }
    // The login alone is not enough: every device signed in as the owner sends it, for anything running there, and
    // tailscaled serves the port to every user on this host too, from its own address.
    if !allowed.devices.iter().any(|device| device.to_canonical() == from.to_canonical()) {
        return Some("not one of the owner's devices");
    }
    // Over a socket Tailscale sends `Host: localhost`, and the name the browser asked for here.
    let asked = one("x-forwarded-host").map(str::to_ascii_lowercase);
    let host = allowed.host;
    if asked.as_deref() != Some(host) && asked != Some(format!("{host}:{PORT}")) {
        return Some("for another host");
    }
    if one("tailscale-user-login") != Some(allowed.login) {
        return Some("not the owner's login");
    }
    None
}

/// One of the addresses Tailscale gives to devices.
pub fn is_tailnet_address(address: IpAddr) -> bool {
    TAILNET.iter().any(|range| within(address, *range))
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
