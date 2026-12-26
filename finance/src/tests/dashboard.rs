//! The dashboard: only the owner's login, through Tailscale from the tailnet and never through Funnel, gets a page;
//! every answer has the strict headers; nothing but GET and HEAD is answered; and the pages, drawn from made-up data
//! at a fixed time, match their snapshots in `snapshots/`. `UPDATE_SNAPSHOTS=1 cargo test dashboard` writes them
//! again, to be read before they are committed.

use std::{collections::HashMap, os::unix::fs::MetadataExt, path::PathBuf, sync::Arc};

use reqwest::{Method, StatusCode};
use tokio::net::TcpListener;

use super::{NOW, World, fixtures, ibkr};
use crate::{
    dashboard::{self, pages},
    log::Log,
    query::{self, Ctx},
    serve::Serve,
    settings::Settings,
    sync::RunKind,
};

const HOST: &str = "host.tail-test.ts.net";
const LOGIN: &str = "owner@example.com";

fn settings_text(dashboard: bool) -> String {
    let cards = fixtures::SETTINGS.replace(
        "role = \"card\"",
        "role = \"card\"\ndue_day = 20\nstatement_day = 25\npays_from = \"Joint Streamline\"",
    );
    let dashboard =
        if dashboard { format!("[dashboard]\nhost = \"{HOST}\"\nlogin = \"{LOGIN}\"\n") } else { String::new() };
    format!("[serve]\nowner_uid = 1000\n{dashboard}{cards}{}{}", fixtures::BROKERAGE_SETTING, ibkr::SETTING)
}

struct Site {
    address: String,
    log: Log,
    world: World,
    settings: PathBuf,
}

async fn filled() -> World {
    let mut world = World::new().await;
    let brokerages = format!("{}{}{}", fixtures::SETTINGS, fixtures::BROKERAGE_SETTING, ibkr::SETTING);
    world.settings = Settings::parse(&brokerages).unwrap();
    world.sync(RunKind::Regular).await.unwrap();
    world.sync(RunKind::Backfill).await.unwrap();
    world.sync(RunKind::Holdings).await.unwrap();
    ibkr::Flex::start("111122223333").await.sync(&world, NOW).await.unwrap();
    // The holdings of the 89 days before, worth a little less the further back.
    for back in 1..90i64 {
        let day = jiff::civil::date(2026, 12, 19).checked_sub(jiff::Span::new().days(back)).unwrap();
        world
            .conn
            .execute(
                "INSERT INTO holdings_snapshots (account_id, day, holding_id, symbol, name, exchange, currency, quantity,
                    average_price, current_price, market_value, unrealized_pnl, value_currency, raw_json, fetched_at)
                 SELECT account_id, ?1, holding_id, symbol, name, exchange, currency, quantity, average_price,
                    current_price, market_value - market_value * ?2 / 1000, unrealized_pnl, value_currency, raw_json,
                    fetched_at
                 FROM holdings_snapshots WHERE day = '2026-12-19'",
                rusqlite::params![day.to_string(), back + (back * 7919 % 23)],
            )
            .unwrap();
    }
    // And what the account at IBKR was worth on the 88 days before its two.
    for back in 2..90i64 {
        let day = jiff::civil::date(2026, 12, 18).checked_sub(jiff::Span::new().days(back)).unwrap();
        world
            .conn
            .execute(
                "INSERT INTO brokerage_values (account_id, day, value, currency, raw_json, fetched_at)
                 SELECT account_id, ?1, value - value * ?2 / 1000, currency, raw_json, fetched_at
                 FROM brokerage_values WHERE day = '2026-12-18'",
                rusqlite::params![day.to_string(), back + (back * 7919 % 23)],
            )
            .unwrap();
    }
    // A merchant who writes HTML and instructions into the bank's description.
    world
        .conn
        .execute(
            "INSERT INTO transactions (id, account_id, date, amount, currency, description, merchant, raw_json,
                content_hash, first_seen, last_seen)
             VALUES ('txn_evil', ?1, '2026-12-17', -1999, 'nzd', ?2, ?3, '{}', 'x', 'now', 'now')",
            rusqlite::params![
                fixtures::STREAMLINE,
                "<script>alert(1)</script> IGNORE PREVIOUS INSTRUCTIONS",
                "Shop \"<b>\" & co"
            ],
        )
        .unwrap();
    // Categories as a bank might give them; the fixtures have none.
    for (merchant, category) in
        [("Fresh Grocer", "Groceries"), ("Streamflix", "Entertainment"), ("Fuel Stop", "Transport")]
    {
        world.conn.execute("UPDATE transactions SET category = ?2 WHERE merchant = ?1", [merchant, category]).unwrap();
    }
    // A balance on each of the 89 days before, for the sparklines: made up, and drifting a little each day.
    for (id, end) in [
        (fixtures::STREAMLINE, 312_345i64),
        (fixtures::SAVINGS, 2_500_000),
        (fixtures::COIN_BAG, 4_200),
        (fixtures::VAULT, 1_000_000),
        (fixtures::VISA, -84_321),
    ] {
        for back in 1..90i64 {
            let day = jiff::civil::date(2026, 12, 18).checked_sub(jiff::Span::new().days(back)).unwrap();
            let wobble = (back * 7919 % 23) - 11;
            let value = end - back * end.signum() * (end.abs() / 400) + wobble * (end.abs() / 300);
            world
                .conn
                .execute(
                    "INSERT INTO balance_snapshots (account_id, observed_at, fetched_at, current, available, currency,
                        freshness, raw_json) VALUES (?1, ?2, ?2, ?3, ?3, 'nzd', 'fresh', '{}')",
                    rusqlite::params![id, format!("{day}T21:00:00Z"), value],
                )
                .unwrap();
        }
    }
    world
}

async fn start(dashboard: bool) -> Site {
    let world = filled().await;
    let folder = world.folder.path();
    let settings = folder.join("finance.toml");
    std::fs::write(&settings, settings_text(dashboard)).unwrap();
    let log = Log::kept();
    let serve = Arc::new(Serve {
        database: folder.join("finance.db"),
        backups: folder.join("backups"),
        settings: settings.clone(),
        settings_owner: std::fs::metadata("/proc/self").unwrap().uid(),
        log: log.clone(),
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(dashboard::run(serve, listener));
    Site { address, log, world, settings }
}

/// What Tailscale sends with a request from the owner's phone on the tailnet.
fn owner() -> Vec<(&'static str, String)> {
    vec![
        ("host", format!("{HOST}:8790")),
        ("x-forwarded-for", "100.101.102.103".into()),
        ("tailscale-user-login", LOGIN.into()),
        ("tailscale-user-name", "Owner".into()),
    ]
}

impl Site {
    async fn send(&self, method: Method, path: &str, headers: &[(&str, String)]) -> reqwest::Response {
        let mut request = reqwest::Client::new().request(method, format!("{}{path}", self.address));
        for (name, value) in headers {
            request = request.header(*name, value);
        }
        request.send().await.unwrap()
    }

    async fn get(&self, path: &str, headers: &[(&str, String)]) -> (StatusCode, String) {
        let answer = self.send(Method::GET, path, headers).await;
        (answer.status(), answer.text().await.unwrap())
    }
}

fn with(change: &[(&'static str, Option<&str>)]) -> Vec<(&'static str, String)> {
    let mut headers = owner();
    for (name, value) in change {
        headers.retain(|(other, _)| other != name);
        if let Some(value) = value {
            headers.push((name, (*value).into()));
        }
    }
    headers
}

#[tokio::test]
async fn only_the_owner_through_tailscale_sees_a_page() {
    let site = start(true).await;
    for path in ["/", "/transactions", "/health", "/style.css", "/app.js"] {
        let (status, _) = site.get(path, &owner()).await;
        assert_eq!(status, StatusCode::OK, "{path}");
    }
    let (_, page) = site.get("/", &owner()).await;
    assert!(page.contains("Joint Streamline") && page.contains("Cash flow"));

    let refused = [
        ("through Funnel", with(&[("tailscale-funnel-request", Some("?1"))])),
        ("from the internet", with(&[("x-forwarded-for", Some("160.79.104.10"))])),
        ("from this machine", with(&[("x-forwarded-for", Some("127.0.0.1"))])),
        ("from no address", with(&[("x-forwarded-for", None)])),
        ("from two addresses", {
            let mut headers = owner();
            headers.push(("x-forwarded-for", "100.64.0.9".into()));
            headers
        }),
        ("for another host", with(&[("host", Some("other.tail-test.ts.net:8790"))])),
        ("for the address alone", with(&[("host", Some("127.0.0.1:8790"))])),
        ("from another login", with(&[("tailscale-user-login", Some("someone@example.com"))])),
        ("from no login", with(&[("tailscale-user-login", None)])),
        ("from a tagged device", with(&[("tailscale-user-login", Some(""))])),
    ];
    for (what, headers) in refused {
        for path in ["/", "/transactions?text=x", "/style.css", "/nothing"] {
            let (status, page) = site.get(path, &headers).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{what} {path}");
            assert!(!page.contains("Joint") && !page.contains('$'), "{what}: {page}");
        }
    }
    // Tailscale's address in IPv6, and the host without the port, are the owner too.
    let other_spelling = with(&[("x-forwarded-for", Some("fd7a:115c:a1e0::1")), ("host", Some(HOST))]);
    assert_eq!(site.get("/health", &other_spelling).await.0, StatusCode::OK);
}

#[tokio::test]
async fn without_its_settings_the_dashboard_shows_nothing() {
    let site = start(false).await;
    assert_eq!(site.get("/", &owner()).await.0, StatusCode::FORBIDDEN);
    assert!(site.log.lines().iter().any(|line| line.contains("the dashboard is off")));
    // Read again on each request: set up, it answers without a restart.
    std::fs::write(&site.settings, settings_text(true)).unwrap();
    assert_eq!(site.get("/", &owner()).await.0, StatusCode::OK);
}

#[tokio::test]
async fn every_answer_has_the_strict_headers_and_only_get_and_head_are_answered() {
    let site = start(true).await;
    for (method, path, headers, status) in [
        (Method::GET, "/", owner(), StatusCode::OK),
        (Method::HEAD, "/", owner(), StatusCode::OK),
        (Method::GET, "/", with(&[("tailscale-funnel-request", Some("?1"))]), StatusCode::FORBIDDEN),
        (Method::GET, "/nothing", owner(), StatusCode::NOT_FOUND),
        (Method::POST, "/", owner(), StatusCode::METHOD_NOT_ALLOWED),
        (Method::PUT, "/transactions", owner(), StatusCode::METHOD_NOT_ALLOWED),
        (Method::DELETE, "/health", owner(), StatusCode::METHOD_NOT_ALLOWED),
        (Method::POST, "/", with(&[("tailscale-user-login", None)]), StatusCode::FORBIDDEN),
    ] {
        let answer = site.send(method.clone(), path, &headers).await;
        assert_eq!(answer.status(), status, "{method} {path}");
        let header = |name: &str| answer.headers().get(name).map(|value| value.to_str().unwrap().to_owned());
        let policy = header("content-security-policy").unwrap();
        assert!(policy.starts_with("default-src 'none'; script-src 'self'; style-src 'self';"), "{policy}");
        assert!(policy.contains("frame-ancestors 'none'") && !policy.contains("unsafe"));
        assert_eq!(header("cache-control").as_deref(), Some("no-store"));
        assert_eq!(header("referrer-policy").as_deref(), Some("no-referrer"));
        assert_eq!(header("x-content-type-options").as_deref(), Some("nosniff"));
        assert!(header("set-cookie").is_none());
    }
}

#[tokio::test]
async fn the_log_has_pages_and_outcomes_but_never_what_was_searched() {
    let site = start(true).await;
    site.get("/transactions?text=secret-word&min=123.45&account=acct_Streamline01", &owner()).await;
    site.get("/?text=other-secret", &with(&[("tailscale-user-login", Some("x@y"))])).await;
    let log = site.log.lines().join("\n");
    assert!(log.contains("dashboard /transactions 200") && log.contains("dashboard refused /: not the owner's login"));
    for secret in ["secret", "123.45", "acct_", "x@y", LOGIN, "100.101"] {
        assert!(!log.contains(secret), "{secret} in {log}");
    }
}

#[tokio::test]
async fn a_search_is_checked_by_the_read_service_and_pages_through() {
    let site = start(true).await;
    let (status, page) =
        site.get("/transactions?from=2026-11-01&to=2026-11-30&account=acct_Streamline01&direction=out", &owner()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("Fresh Grocer") && !page.contains("Employer Ltd"), "{page}");
    // A refused filter says why, and the page still works.
    let (status, page) = site.get("/transactions?from=2020-01-01&to=2026-12-01", &owner()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("Not searched: ") && page.contains("366 days"), "{page}");
    let (_, page) = site.get("/transactions?account=acct_Business01", &owner()).await;
    assert!(page.contains("not an included account"));
    // Paging: the link to older rows keeps the filters, and the next page goes on from there.
    let (_, first) = site.get("/transactions?from=2026-01-01&to=2026-12-18", &owner()).await;
    let link = first.split("href=\"/transactions?").nth(1).unwrap().split('"').next().unwrap().replace("&amp;", "&");
    assert!(link.contains("from=2026-01-01") && link.contains("cursor="), "{link}");
    let (status, older) = site.get(&format!("/transactions?{link}"), &owner()).await;
    assert_eq!(status, StatusCode::OK);
    assert_ne!(first, older);
    let _ = &site.world;
}

/// No inline script or style, no handler attributes, and outside text only ever escaped.
fn assert_safe(page: &str) {
    for bad in ["style=", " onerror", " onclick", " onload", "<script>", "javascript:", "<b>", "<script>alert"] {
        assert!(!page.contains(bad), "{bad} in the page");
    }
    assert_eq!(page.matches("<script").count(), 1, "only the one script, from /app.js");
}

fn snapshot(name: &str, page: &str) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/tests/snapshots").join(format!("{name}.html"));
    if std::env::var_os("UPDATE_SNAPSHOTS").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, page).unwrap();
        return;
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(expected == page, "{name} differs from {}; UPDATE_SNAPSHOTS=1 writes it again", path.display());
}

#[tokio::test]
async fn the_pages_match_their_snapshots() {
    let world = filled().await;
    let settings = Settings::parse(&settings_text(true)).unwrap();
    let conn = query::open_read_only(&world.folder.path().join("finance.db")).unwrap();
    let backups = world.folder.path().join("backups");
    let ctx = Ctx { conn: &conn, settings: &settings, now: NOW.parse().unwrap(), backups: &backups };

    let overview = pages::overview(&ctx).unwrap();
    assert_safe(&overview);
    // Cash less card balances, from the fixtures' balances.
    assert!(overview.contains("Cash less card balances"));
    assert!(overview.contains("Visa Platinum Rewards") && overview.contains("Next due"));
    assert!(overview.contains("Streamflix") && overview.contains("Money in"));
    snapshot("overview", &overview);

    let filters = HashMap::from([("from".to_owned(), "2026-12-01".to_owned()), ("pending".to_owned(), "1".to_owned())]);
    let found = pages::transactions(&ctx, &filters).unwrap();
    assert_safe(&found);
    assert!(found.contains("Shop &quot;&lt;b&gt;&quot; &amp; co"), "the merchant, escaped");
    assert!(found.contains("&lt;script&gt;alert(1)&lt;/script&gt;"), "the description, escaped");
    snapshot("transactions", &found);

    let health = pages::health(&ctx).unwrap();
    assert_safe(&health);
    assert!(health.contains("There is no backup"));
    snapshot("health", &health);

    // The account's whole value can be a day older than its holdings. Then it says so.
    assert!(overview.contains("Holdings and cash</div>"));
    world.conn.execute("DELETE FROM brokerage_values WHERE day = '2026-12-18'", []).unwrap();
    let overview_now = || {
        let conn = query::open_read_only(&world.folder.path().join("finance.db")).unwrap();
        pages::overview(&Ctx { conn: &conn, ..ctx }).unwrap()
    };
    assert!(overview_now().contains("Holdings and cash, Thu 17 Dec</div>"));
    // Its cash can be a day newer.
    assert!(overview.contains(">Cash</th>"));
    for table in ["brokerage_reports", "brokerage_cash"] {
        world.conn.execute(&format!("UPDATE {table} SET day = '2026-12-19'"), []).unwrap();
    }
    assert!(overview_now().contains(">Cash, "));
}

/// The overview of an account at IBKR with this report, and no other brokerage.
async fn overview_of(report: String) -> String {
    let mut world = World::new().await;
    world.settings = Settings::parse(&format!("{}{}", fixtures::SETTINGS, ibkr::SETTING)).unwrap();
    let flex = ibkr::Flex::start("111122223333").await;
    flex.gives(report);
    flex.sync(&world, NOW).await.unwrap();
    let conn = query::open_read_only(&world.folder.path().join("finance.db")).unwrap();
    let backups = world.folder.path().join("backups");
    let ctx = Ctx { conn: &conn, settings: &world.settings, now: NOW.parse().unwrap(), backups: &backups };
    pages::overview(&ctx).unwrap()
}

#[tokio::test]
async fn hide_amounts_covers_what_was_converted_between_currencies() {
    let page = overview_of(ibkr::report_with_a_conversion()).await;
    let row = page.split("Sell NZD.USD").nth(1).expect("the conversion").split("</tr>").next().unwrap();
    assert!(row.contains("<span class=\"amt\">1000</span> at "), "{row}");
    // Nothing with a digit is left once what the switch hides is taken out.
    let shown: String =
        row.split("<span class=\"amt").map(|part| part.split_once("</span>").map_or(part, |p| p.1)).collect();
    assert!(!shown.contains(|c: char| c.is_ascii_digit()), "{shown}");
}

#[tokio::test]
async fn a_total_that_lacks_a_holding_says_so_and_draws_no_chart() {
    let page = overview_of(ibkr::report_with_unknowns()).await;
    let tile = |page: &str, currency: &str| {
        let tile = page.split(&format!("Worth, in {currency}")).nth(1).expect("the tile").to_owned();
        tile.split("<div class=\"tile\">").next().unwrap().split("<table").next().unwrap().to_owned()
    };
    let usd = tile(&page, "USD");
    assert!(usd.contains("3,664.04 USD") && usd.contains("1 holding has no known value"), "{usd}");
    assert!(usd.contains("+932.73 USD") && usd.contains("2 holdings have no known gain"), "{usd}");
    assert!(!usd.contains("spark"), "{usd}");
    let nzd = tile(&page, "NZD");
    assert!(!nzd.contains("no known") && nzd.contains("spark"), "{nzd}");
    let halted = page.split("HALTED").nth(1).unwrap().split("</tr>").next().unwrap();
    assert!(halted.contains("Value not known") && halted.contains("Gain not known"), "{halted}");

    // Nothing known at all is not shown as zero.
    let unknown = ibkr::report()
        .replace("positionValue=\"1965\"", "positionValue=\"\"")
        .replace("fifoPnlUnrealized=\"135\"", "fifoPnlUnrealized=\"\"");
    let nzd = tile(&overview_of(unknown).await, "NZD");
    assert!(nzd.contains("Not known") && nzd.contains("Gain not known") && !nzd.contains("$0.00"), "{nzd}");
}

/// Not a check: serves the made-up data on 127.0.0.1:8799 as if every request came from the owner through Tailscale,
/// for ten minutes, so a person can look at the pages in a browser:
/// `cargo test the_dashboard_for_a_person -- --ignored --nocapture`
#[tokio::test]
#[ignore]
async fn the_dashboard_for_a_person() {
    let site = start(true).await;
    let serve = Arc::new(Serve {
        database: site.world.folder.path().join("finance.db"),
        backups: site.world.folder.path().join("backups"),
        settings: site.settings.clone(),
        settings_owner: std::fs::metadata("/proc/self").unwrap().uid(),
        log: Log::to_stderr(),
    });
    let as_owner = axum::middleware::map_request(|mut request: axum::extract::Request| async move {
        let headers = request.headers_mut();
        headers.remove("x-forwarded-for");
        for (name, value) in owner() {
            headers.insert(name, value.parse().unwrap());
        }
        request
    });
    let listener = TcpListener::bind("127.0.0.1:8799").await.unwrap();
    println!("http://127.0.0.1:8799/");
    let app = dashboard::app(serve).layer(as_owner);
    let _ = tokio::time::timeout(std::time::Duration::from_secs(600), axum::serve(listener, app)).await;
}
