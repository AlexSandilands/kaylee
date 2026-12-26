//! Brokerage accounts against the fake Redbark: the holdings run reads them and nothing else, keeps one snapshot a
//! day and each trade once, and the bank runs leave them out. Without the Professional plan the run says so. Then
//! the `holdings` question, and health watching the holdings' age instead of a balance.

use serde_json::json;

use super::{
    fixtures::{self, IBKR},
    *,
};
use crate::{
    error::Kind,
    query::{self, Ctx, Refused},
};

async fn with_brokerage() -> World {
    let mut world = World::new().await;
    world.settings = Settings::parse(&format!("{}{}", fixtures::SETTINGS, fixtures::BROKERAGE_SETTING)).unwrap();
    world
}

fn run_row(world: &World) -> (String, String, Option<String>, i64, i64, i64) {
    world
        .conn
        .query_row(
            "SELECT kind, outcome, error_code, holdings, trades_new, trades_changed FROM sync_runs
             ORDER BY id DESC LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?)),
        )
        .unwrap()
}

#[tokio::test]
async fn the_holdings_run_reads_only_the_brokerage_account() {
    let world = with_brokerage().await;
    let report = world.sync(RunKind::Holdings).await.unwrap();
    assert_eq!(report.outcome, "ok");
    assert_eq!((report.counts.accounts, report.counts.holdings, report.counts.trades_new), (1, 3, 3));

    let seen = world.fake.seen();
    let paths: Vec<&str> = seen.iter().map(|request| request.path.as_str()).collect();
    assert_eq!(&paths[..3], ["/v2/me", "/v2/connections", "/v2/accounts"]);
    assert!(paths[3..].iter().all(|path| *path == "/v2/holdings" || *path == "/v2/trades"), "{paths:?}");
    for request in &seen[3..] {
        assert!(request.query.contains(IBKR) || request.query.contains("page="), "{request:?}");
    }

    // Quantities are kept exactly as Redbark wrote them; amounts are minor units.
    let held: Vec<(String, String, i64, String)> = world
        .conn
        .prepare("SELECT symbol, quantity, market_value, day FROM holdings_snapshots ORDER BY symbol")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        held,
        [
            ("FNZ".into(), "300".into(), 196_500, "2026-12-19".into()),
            ("IBIT".into(), "0.000125".into(), 1, "2026-12-19".into()),
            ("VTI".into(), "12.5".into(), 356_400, "2026-12-19".into()),
        ]
    );
    // A first run reads a year of trades: the one from June 2025 is older. A time is kept as its date.
    assert_eq!(world.count("SELECT count(*) FROM trades WHERE id = 'trd_old'"), 0);
    assert_eq!(world.count("SELECT count(*) FROM trades WHERE id = 'trd_vti' AND trade_date = '2026-11-03'"), 1);
    assert_eq!(world.count("SELECT count(*) FROM trades WHERE quantity = '0.000125' AND price = 4100"), 1);
    assert_eq!(run_row(&world), ("holdings".into(), "ok".into(), None, 3, 3, 0));
}

#[tokio::test]
async fn the_bank_runs_leave_the_brokerage_account_out() {
    let world = with_brokerage().await;
    let report = world.sync(RunKind::Regular).await.unwrap();
    assert_eq!((report.outcome, report.counts.accounts, report.counts.balances), ("ok", 5, 5));
    for request in world.fake.seen() {
        assert!(!request.query.contains(IBKR), "a bank endpoint was asked about the brokerage: {request:?}");
        assert!(!request.path.contains("holdings") && !request.path.contains("trades"), "{request:?}");
    }
    // It is still an included account, so its holdings have somewhere to belong.
    assert_eq!(world.count(&format!("SELECT count(*) FROM accounts WHERE id = '{IBKR}' AND role = 'brokerage'")), 1);
    world.sync(RunKind::Reread).await.unwrap();
    world.sync(RunKind::Backfill).await.unwrap();
}

#[tokio::test]
async fn one_snapshot_a_day_and_each_trade_once() {
    let world = with_brokerage().await;
    world.sync(RunKind::Holdings).await.unwrap();
    world.fake.with(|data| {
        data.holdings[0]["quantity"] = json!("13.5");
        data.trades[3]["settlement_date"] = json!("2026-12-12");
    });
    // Later the same day: the day's snapshot is replaced, and a trade that changed is updated in place.
    let report = world.sync_at(RunKind::Holdings, "2026-12-19T03:00:00Z").await.unwrap();
    assert_eq!((report.counts.trades_new, report.counts.trades_changed), (0, 1));
    assert_eq!(world.count("SELECT count(*) FROM holdings_snapshots"), 3);
    assert_eq!(world.count("SELECT count(*) FROM holdings_snapshots WHERE quantity = '13.5'"), 1);
    assert_eq!(world.count("SELECT count(*) FROM trades"), 3);
    assert_eq!(world.count("SELECT count(*) FROM trades WHERE settlement_date = '2026-12-12'"), 1);

    // The next day is a snapshot of its own, and reads trades from 10 days before the newest.
    world.fake.forget_seen();
    world.sync_at(RunKind::Holdings, "2026-12-19T22:00:00Z").await.unwrap();
    assert_eq!(world.count("SELECT count(DISTINCT day) FROM holdings_snapshots"), 2);
    let asked = world.fake.seen().into_iter().find(|seen| seen.path == "/v2/trades").unwrap();
    assert!(asked.query.contains("from=2026-11-30"), "{}", asked.query);
}

#[tokio::test]
async fn without_the_professional_plan_the_run_says_so_and_keeps_what_it_had() {
    let world = with_brokerage().await;
    world.sync(RunKind::Holdings).await.unwrap();
    world.fake.with(|data| data.professional = false);
    let failure = world.sync_at(RunKind::Holdings, "2026-12-19T22:00:00Z").await.unwrap_err();
    assert_eq!((failure.kind, failure.code.as_str(), failure.exit_code()), (Kind::Setup, "professional_required", 78));
    assert!(failure.to_string().contains("Professional plan"), "{failure}");
    assert_eq!(run_row(&world).2.as_deref(), Some("professional_required"));
    assert_eq!(world.count("SELECT count(*) FROM holdings_snapshots"), 3);
    // One request to holdings in each run: a 403 is never retried.
    let asked = world.fake.seen().iter().filter(|seen| seen.path == "/v2/holdings").count();
    assert_eq!(asked, 2);
}

#[tokio::test]
async fn the_settings_must_agree_with_redbark_about_which_accounts_are_brokerages() {
    let mut world = World::new().await;
    let as_savings = fixtures::BROKERAGE_SETTING.replace("brokerage", "savings");
    world.settings = Settings::parse(&format!("{}{as_savings}", fixtures::SETTINGS)).unwrap();
    let said = world.sync(RunKind::Regular).await.unwrap_err().to_string();
    assert!(said.contains("number 6") && said.contains("role = \"brokerage\"") && !said.contains("IBKR"), "{said}");

    let vault_as_brokerage = fixtures::SETTINGS.replacen(
        "name = \"The Vault\"\nrole = \"savings\"",
        "name = \"The Vault\"\nrole = \"brokerage\"",
        1,
    );
    world.settings = Settings::parse(&vault_as_brokerage).unwrap();
    let said = world.sync(RunKind::Holdings).await.unwrap_err().to_string();
    assert!(said.contains("number 4") && said.contains("bank account"), "{said}");
}

#[tokio::test]
async fn a_holding_or_trade_not_as_documented_fails_the_run_and_names_no_value() {
    let world = with_brokerage().await;
    world.fake.with(|data| data.holdings[1]["quantity"] = json!("1e3 SECRET"));
    let said = world.sync(RunKind::Holdings).await.unwrap_err().to_string();
    assert!(said.contains("quantity is not a decimal") && !said.contains("SECRET"), "{said}");
    assert_eq!(world.count("SELECT count(*) FROM holdings_snapshots"), 0);

    world.fake.with(|data| {
        data.holdings = fixtures::holdings();
        data.holdings[0]["market_value"] = json!({ "amount": 1, "currency": "nzd" });
    });
    let said = world.sync(RunKind::Holdings).await.unwrap_err().to_string();
    assert!(said.contains("more than one currency"), "{said}");

    world.fake.with(|data| {
        data.holdings = fixtures::holdings();
        data.trades[1]["trade_date"] = json!("2026-09-15 or so");
    });
    let said = world.sync(RunKind::Holdings).await.unwrap_err().to_string();
    assert!(said.contains("trade_date is not a date"), "{said}");
    assert_eq!(world.count("SELECT count(*) FROM trades"), 0);
}

fn ask(world: &World, question: serde_json::Value, now: &str) -> Result<serde_json::Value, Refused> {
    let conn = query::open_read_only(&world.folder.path().join("finance.db"))?;
    let backups = world.folder.path().join("backups");
    let ctx = Ctx { conn: &conn, settings: &world.settings, now: now.parse().unwrap(), backups: &backups };
    query::answer(&ctx, &question).map(serde_json::Value::Object)
}

#[tokio::test]
async fn the_holdings_question_gives_the_newest_snapshot_its_history_and_trades() {
    let world = with_brokerage().await;
    world.sync(RunKind::Regular).await.unwrap();
    world.sync(RunKind::Holdings).await.unwrap();
    world.fake.with(|data| data.holdings[0]["market_value"] = json!({ "amount": 360_000, "currency": "usd" }));
    world.sync_at(RunKind::Holdings, "2026-12-19T22:00:00Z").await.unwrap();

    // By default the last 90 days, up to today in New Zealand: the snapshot of 19 December, not the 20th.
    let answer = ask(&world, json!({ "query": "holdings" }), NOW).unwrap();
    assert_eq!((answer["from"].as_str(), answer["to"].as_str()), (Some("2026-09-21"), Some("2026-12-19")));
    let account = &answer["accounts"][0];
    assert_eq!(answer["accounts"].as_array().unwrap().len(), 1);
    assert_eq!((account["id"].as_str(), account["day"].as_str()), (Some(IBKR), Some("2026-12-19")));
    let symbols: Vec<&str> =
        account["holdings"].as_array().unwrap().iter().map(|h| h["symbol"].as_str().unwrap()).collect();
    assert_eq!(symbols, ["VTI", "FNZ", "IBIT"]);
    assert_eq!(account["holdings"][2]["quantity"], "0.000125");
    assert_eq!(account["holdings"][0]["market_value"], "3564.00");
    assert_eq!(
        account["totals"],
        json!([
            { "currency": "nzd", "market_value": "1965.00", "holdings_without_value": 0,
              "unrealized_pnl": "135.00", "holdings_without_pnl": 0 },
            { "currency": "usd", "market_value": "3564.01", "holdings_without_value": 0,
              "unrealized_pnl": "932.75", "holdings_without_pnl": 0 },
        ])
    );
    let trades: Vec<&str> = account["trades"].as_array().unwrap().iter().map(|t| t["date"].as_str().unwrap()).collect();
    assert_eq!(trades, ["2026-12-10", "2026-11-03"]);
    assert_eq!(
        (account["trades"][1]["total_amount"].as_str(), account["more_trades"].as_bool()),
        (Some("-695.00"), Some(false))
    );

    // A range that takes in both days: the history has each, per currency, and the newest snapshot is the 20th.
    let answer = ask(&world, json!({ "query": "holdings", "from": "2026-01-01", "to": "2026-12-20" }), NOW).unwrap();
    let account = &answer["accounts"][0];
    assert_eq!(account["day"], "2026-12-20");
    assert_eq!(account["history"].as_array().unwrap().len(), 4);
    assert_eq!(
        account["history"][3],
        json!({ "date": "2026-12-20", "currency": "usd", "market_value": "3600.01", "holdings_without_value": 0 })
    );
    assert_eq!(account["trades"].as_array().unwrap().len(), 3);

    let refused = |question| ask(&world, question, NOW).unwrap_err().0;
    let said = refused(json!({ "query": "holdings", "accounts": [fixtures::STREAMLINE] }));
    assert!(said.contains("account number 1 is not a brokerage account"), "{said}");
    assert!(refused(json!({ "query": "holdings", "from": "2026-01-01" })).contains("give both"));
    assert!(refused(json!({ "query": "holdings", "to": "2026-12-01", "sql": "1" })).contains("unknown field"));
}

#[tokio::test]
async fn a_holding_without_any_amounts_is_counted_under_its_own_currency() {
    let world = with_brokerage().await;
    world.fake.with(|data| {
        for field in ["average_price", "current_price", "market_value", "unrealized_pnl"] {
            data.holdings[1][field] = json!(null);
        }
    });
    world.sync(RunKind::Holdings).await.unwrap();
    let account = &ask(&world, json!({ "query": "holdings" }), NOW).unwrap()["accounts"][0];
    assert_eq!(
        account["totals"][0],
        json!({ "currency": "nzd", "market_value": null, "holdings_without_value": 1,
                "unrealized_pnl": null, "holdings_without_pnl": 1 })
    );
    assert_eq!(account["totals"][1]["market_value"], "3564.01");
    assert_eq!(
        account["history"][0],
        json!({ "date": "2026-12-19", "currency": "nzd", "market_value": null, "holdings_without_value": 1 })
    );
}

#[tokio::test]
async fn health_watches_the_holdings_age_and_not_a_balance() {
    let world = with_brokerage().await;
    world.sync(RunKind::Regular).await.unwrap();
    let problems = |now| ask(&world, json!({ "query": "health" }), now).unwrap()["problems"].to_string();
    let said = problems(NOW);
    assert!(said.contains("the holdings of IBKR are more than 48 hours old"), "{said}");
    assert!(!said.contains("the balance of IBKR"), "{said}");

    world.sync(RunKind::Holdings).await.unwrap();
    assert!(!problems(NOW).contains("IBKR"));
    let answer = ask(&world, json!({ "query": "health" }), NOW).unwrap();
    assert!(answer["last_good_sync"]["holdings"].is_string());
    // Two days on, the snapshot is too old.
    assert!(problems("2026-12-20T23:00:00Z").contains("the holdings of IBKR"));
}

#[tokio::test]
async fn the_log_of_a_holdings_run_names_no_holding_amount_or_account() {
    let world = with_brokerage().await;
    world.sync(RunKind::Holdings).await.unwrap();
    let log = world.log.lines().join("\n");
    assert!(log.contains("sync holdings: ok"), "{log}");
    for secret in ["IBKR", "VTI", "Vanguard", "3564", "356400", "12.5", "0.000125", "695"] {
        assert!(!log.contains(secret), "{secret} is in the log: {log}");
    }
}

#[tokio::test]
async fn an_account_that_holds_nothing_is_shown_empty_and_still_counts_as_read() {
    let world = with_brokerage().await;
    world.sync(RunKind::Holdings).await.unwrap();
    // Everything sold: the next day Redbark lists nothing.
    world.fake.with(|data| data.holdings.clear());
    world.sync_at(RunKind::Holdings, "2026-12-20T22:00:00Z").await.unwrap();
    let later = "2026-12-20T23:00:00Z";
    let answer = ask(&world, json!({ "query": "holdings" }), later).unwrap();
    let account = &answer["accounts"][0];
    assert_eq!(account["day"], "2026-12-21");
    assert_eq!((account["holdings"].clone(), account["totals"].clone()), (json!([]), json!([])));
    // The older day is still there for the history.
    let history = account["history"].as_array().unwrap();
    assert!(history.iter().all(|point| point["date"] == "2026-12-19"), "{history:?}");
    // Read an hour ago, so not stale, though it holds nothing.
    let problems = ask(&world, json!({ "query": "health" }), later).unwrap()["problems"].to_string();
    assert!(!problems.contains("IBKR"), "{problems}");
}

#[tokio::test]
async fn the_holdings_run_and_the_bank_runs_each_date_only_their_own_answers() {
    let world = with_brokerage().await;
    world.sync(RunKind::Holdings).await.unwrap();
    let accounts = ask(&world, json!({ "query": "accounts" }), NOW).unwrap();
    assert_eq!((accounts["as_of"].clone(), accounts["stale"].clone()), (json!(null), json!(true)));
    let holdings = ask(&world, json!({ "query": "holdings" }), NOW).unwrap();
    assert_eq!(holdings["stale"], false);
    assert!(holdings["as_of"].is_string());

    // A day and a half on, the bank data is stale; the holdings, read daily, not yet.
    world.sync(RunKind::Regular).await.unwrap();
    let later = "2026-12-20T10:00:00Z";
    assert_eq!(ask(&world, json!({ "query": "accounts" }), later).unwrap()["stale"], true);
    assert_eq!(ask(&world, json!({ "query": "holdings" }), later).unwrap()["stale"], false);
}

#[tokio::test]
async fn a_brokerage_that_stops_answering_halfway_is_skipped_not_failed() {
    let world = with_brokerage().await;
    world.fake.fault("/v2/trades", fake::Fault::Status(409, "account_unavailable", None));
    let report = world.sync(RunKind::Holdings).await.unwrap();
    assert_eq!((report.outcome, report.counts.skipped), ("partial", 1));
    // Nothing of the account is half written: neither its holdings nor a read.
    assert_eq!(world.count("SELECT count(*) FROM holdings_snapshots"), 0);
    assert_eq!(world.count("SELECT count(*) FROM holdings_reads"), 0);
}
