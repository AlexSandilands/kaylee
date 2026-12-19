//! The HTTP side. Tailscale passes everything from the internet and from the tailnet on to here. Where
//! a request comes from is checked first, then the sign-in. Until both pass, only its headers are read.

use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    path::Path,
    sync::Arc,
    time::Duration,
};

use axum::{
    Json, Router,
    extract::{Request, State},
    http::{
        HeaderMap, StatusCode,
        header::{AUTHORIZATION, WWW_AUTHENTICATE},
    },
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use serde_json::json;
use tokio::{net::TcpListener, sync::Semaphore};

use crate::{
    Refusal, Result, VERSION,
    aboard::Aboard,
    auth::{Auth, Denied},
    config::{Config, MCP_PATH},
    finance::Finance,
    mail::Mail,
    projects::Projects,
    t3::T3,
    tools::Kaylee,
};

const METADATA_PATH: &str = "/.well-known/oauth-protected-resource";
const MAX_REQUEST: usize = 256 * 1024;
/// For a whole request. Claude itself gives up after 240 seconds.
const MAX_TIME: Duration = Duration::from_secs(200);

/// Signed-in requests that run at the same time. More wait for their turn.
const MAX_RUNNING: usize = 8;

/// First address and prefix length.
type Range = (IpAddr, u32);

/// Where Claude connects from: https://platform.claude.com/docs/en/api/ip-addresses. All Anthropic
/// customers share these, so they keep scanners out but identify nobody.
const ANTHROPIC: [Range; 2] =
    [(IpAddr::V4(Ipv4Addr::new(160, 79, 104, 0)), 21), (IpAddr::V4(Ipv4Addr::new(153, 61, 208, 0)), 20)];
/// What Tailscale gives to devices.
const TAILNET: [Range; 2] = [
    (IpAddr::V4(Ipv4Addr::new(100, 64, 0, 0)), 10),
    (IpAddr::V6(Ipv6Addr::new(0xfd7a, 0x115c, 0xa1e0, 0, 0, 0, 0, 0)), 48),
];

struct Gate {
    auth: Auth,
    /// Tells Claude where to find the metadata, and through that the sign-in.
    challenge: String,
    running: Semaphore,
}

pub async fn serve(config: Config) -> Result<()> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, config.port))
        .await
        .map_err(|error| Refusal(format!("cannot listen on 127.0.0.1:{}: {}", config.port, error.kind())))?;
    let app = app(&config, Auth::new(&config), kaylee(&config, Projects::system()));
    let mail = if config.mail.is_some() { "with" } else { "without" };
    eprintln!("kaylee {VERSION} is listening on 127.0.0.1:{}, {mail} mail", config.port);
    // systemd makes this folder, and removes it when the service stops. See `kaylee-mcp.service`.
    if let Some(folder) = std::env::var_os("RUNTIME_DIRECTORY") {
        record_version(Path::new(&folder));
    }
    axum::serve(listener, app).await.map_err(|error| Refusal(format!("the server stopped: {}", error.kind())))
}

/// For `kaylee status`, which tells the owner when an older version than the installed one still runs.
pub fn record_version(folder: &Path) {
    if let Err(error) = std::fs::write(folder.join("version"), format!("{VERSION}\n")) {
        eprintln!("the running version could not be recorded: {}", error.kind());
    }
}

/// What a signed-in caller gets. Mail too, once it is set up.
pub fn kaylee(config: &Config, projects: Projects) -> Kaylee {
    let t3 = T3::new(config, projects.clone());
    let aboard = Aboard::new(&config.aboard_url, projects.clone());
    let mail = config.mail.clone().map(Mail::new);
    let finance = config.finance.clone().map(Finance::new);
    Kaylee::with_work(projects, t3, aboard, &config.limits, config.home.join("Projects"), mail, finance)
}

pub fn app(config: &Config, auth: Auth, kaylee: Kaylee) -> Router {
    let limits = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_allowed_hosts([&config.public_host])
        .with_allowed_origins(["https://claude.ai:443", "https://claude.com:443"])
        .with_max_request_body_bytes(MAX_REQUEST);
    let mcp = StreamableHttpService::new(move || Ok(kaylee.clone()), Arc::new(LocalSessionManager::default()), limits);
    let gate = Arc::new(Gate {
        auth,
        challenge: format!("Bearer resource_metadata=\"https://{}{METADATA_PATH}{MCP_PATH}\"", config.public_host),
        running: Semaphore::new(MAX_RUNNING),
    });
    // RFC 9728. `resource` must be the address exactly as it was typed into Claude.
    let metadata = json!({
        "resource": config.public_url,
        "authorization_servers": [config.issuer],
        "bearer_methods_supported": ["header"],
    });
    let metadata = get(move || async move { Json(metadata) });

    Router::new()
        .route_service(MCP_PATH, mcp)
        .route_layer(middleware::from_fn_with_state(gate, owner_only))
        .route(METADATA_PATH, metadata.clone())
        .route(&format!("{METADATA_PATH}{MCP_PATH}"), metadata)
        .layer(middleware::from_fn(known_origin))
}

async fn known_origin(request: Request, next: Next) -> Response {
    if is_known_origin(request.headers()) {
        next.run(request).await
    } else {
        (StatusCode::FORBIDDEN, "Not open to this address.\n").into_response()
    }
}

/// From the internet only Claude gets through, from the tailnet every device. Tailscale replaces both
/// headers on every request, so a caller cannot set them. Programs on this machine can.
fn is_known_origin(headers: &HeaderMap) -> bool {
    let all = |name| headers.get_all(name).iter().map(|value| value.as_bytes()).collect::<Vec<_>>();
    let address = match all("x-forwarded-for")[..] {
        [one] => std::str::from_utf8(one).ok().and_then(|text| text.parse::<IpAddr>().ok()),
        _ => None,
    };
    let Some(address) = address else { return false };
    match all("tailscale-funnel-request")[..] {
        [] => within(address, &TAILNET),
        [b"?1"] => within(address, &ANTHROPIC),
        _ => false,
    }
}

fn within(address: IpAddr, ranges: &[Range]) -> bool {
    // `to_canonical` turns ::ffff:1.2.3.4, the same address in another spelling, into 1.2.3.4.
    ranges.iter().any(|(first, length)| match (address.to_canonical(), first) {
        (IpAddr::V4(address), IpAddr::V4(first)) => (address.to_bits() ^ first.to_bits()) >> (32 - length) == 0,
        (IpAddr::V6(address), IpAddr::V6(first)) => (address.to_bits() ^ first.to_bits()) >> (128 - length) == 0,
        _ => false,
    })
}

async fn owner_only(State(gate): State<Arc<Gate>>, request: Request, next: Next) -> Response {
    let header = request.headers().get(AUTHORIZATION).and_then(|value| value.to_str().ok());
    match gate.auth.check_token(header).await {
        Ok(()) => {
            let run = async {
                let _turn = gate.running.acquire().await;
                next.run(request).await
            };
            match tokio::time::timeout(MAX_TIME, run).await {
                Ok(response) => response,
                Err(_) => StatusCode::REQUEST_TIMEOUT.into_response(),
            }
        }
        Err(Denied::NotOwner) => {
            eprintln!("refused a valid sign-in that is not the owner's");
            StatusCode::FORBIDDEN.into_response()
        }
        Err(Denied::NoToken) => {
            (StatusCode::UNAUTHORIZED, [(WWW_AUTHENTICATE, gate.challenge.clone())]).into_response()
        }
        Err(Denied::BadToken) => {
            let challenge = format!("{}, error=\"invalid_token\"", gate.challenge);
            (StatusCode::UNAUTHORIZED, [(WWW_AUTHENTICATE, challenge)]).into_response()
        }
    }
}
