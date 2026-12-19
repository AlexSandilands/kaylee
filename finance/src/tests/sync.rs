//! Sync runs against the fake Redbark.

use std::time::Duration;

use axum::http::Method;
use serde_json::json;

use super::{
    fake::Fault,
    fixtures::{self, BUSINESS, COIN_BAG, STREAMLINE, VAULT, VISA},
    *,
};
use crate::{error::Kind, redbark::Account, settings::Settings, sync::choose};

fn last_run(world: &World) -> (String, Option<String>) {
    world
        .conn
        .query_row("SELECT outcome, error_code FROM sync_runs ORDER BY id DESC LIMIT 1", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap()
}

fn transaction_requests(world: &World) -> usize {
    world.fake.seen().iter().filter(|seen| seen.path == "/v2/transactions").count()
}

#[tokio::test]
async fn a_first_run_reads_only_the_chosen_accounts_with_get_and_the_pinned_version() {
    let world = World::new().await;
    let report = world.sync(RunKind::Regular).await.unwrap();
    assert_eq!(report.outcome, "ok");
    assert_eq!(report.counts.accounts, 5);
    assert_eq!(report.counts.balances, 5);
    assert_eq!(report.counts.pending, 2);

    let seen = world.fake.seen();
    for request in &seen {
        assert_eq!(request.method, Method::GET);
        assert_eq!(request.version.as_deref(), Some("2026-10-01.wattle"));
        assert_eq!(request.authorization, format!("Bearer {}", test_key("fixture")));
        assert!(!request.query.contains(BUSINESS), "the business account was asked about: {request:?}");
    }
    let paths: Vec<&str> = seen.iter().map(|request| request.path.as_str()).collect();
    assert_eq!(&paths[..4], ["/v2/me", "/v2/connections", "/v2/accounts", "/v2/balances"]);
    assert!(paths[4..].iter().all(|path| *path == "/v2/transactions"));

    assert_eq!(world.count("SELECT count(*) FROM accounts WHERE included = 1"), 5);
    assert_eq!(world.count(&format!("SELECT count(*) FROM accounts WHERE id = '{BUSINESS}'")), 0);
    assert_eq!(world.count(&format!("SELECT count(*) FROM balance_snapshots WHERE account_id = '{BUSINESS}'")), 0);
    assert_eq!(world.count(&format!("SELECT count(*) FROM transactions WHERE account_id = '{BUSINESS}'")), 0);
    // Nor its bank's connection, nor the brokerage's, as no chosen account uses them.
    assert_eq!(world.count("SELECT count(*) FROM connections WHERE id = 'conn_Bank01'"), 1);
    assert_eq!(world.count("SELECT count(*) FROM connections"), 1);
    // A new account starts with 90 days: from 20 September, as today is 19 December in Auckland.
    assert_eq!(world.count("SELECT min(date) >= '2026-09-20' FROM transactions"), 1);
    assert_eq!(world.count("SELECT count(*) FROM pending_transactions"), 2);
    assert_eq!(last_run(&world), ("ok".into(), None));
}

#[tokio::test]
async fn amounts_stay_integers_in_their_own_currency() {
    let world = World::new().await;
    world.sync(RunKind::Regular).await.unwrap();
    let sql = format!(
        "SELECT amount, currency FROM transactions WHERE account_id = '{VISA}' AND merchant = 'Cloud Storage Inc' LIMIT 1"
    );
    let (amount, currency): (i64, String) =
        world.conn.query_row(&sql, [], |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
    assert_eq!((amount, currency.as_str()), (-499, "usd"));
    let kinds: String = world
        .conn
        .query_row("SELECT group_concat(DISTINCT typeof(amount)) FROM transactions", [], |row| row.get(0))
        .unwrap();
    assert_eq!(kinds, "integer");
    // The card's balance is negative: money owed.
    let sql = format!("SELECT current FROM balance_snapshots WHERE account_id = '{VISA}'");
    let owed: i64 = world.conn.query_row(&sql, [], |row| row.get(0)).unwrap();
    assert_eq!(owed, -84_321);
}

#[tokio::test]
async fn a_balance_is_stored_under_its_one_currency_or_refused() {
    let world = World::new().await;
    // Only an available balance, and no currency beside it: the amount's own currency is used.
    world.fake.with(|data| {
        let vault = data.balances.iter_mut().find(|balance| balance["account"] == VAULT).unwrap();
        vault["current"] = json!(null);
        vault["currency"] = json!(null);
    });
    world.sync(RunKind::Regular).await.unwrap();
    let sql = format!("SELECT available, currency FROM balance_snapshots WHERE account_id = '{VAULT}'");
    let (available, currency): (i64, String) =
        world.conn.query_row(&sql, [], |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
    assert_eq!((available, currency.as_str()), (1_000_000, "nzd"));

    // Amounts in two currencies cannot share the one column.
    world.fake.with(|data| {
        let visa = data.balances.iter_mut().find(|balance| balance["account"] == VISA).unwrap();
        visa["available"] = json!({ "amount": 500, "currency": "usd" });
    });
    let said = world.sync_at(RunKind::Regular, "2026-12-19T00:00:00Z").await.unwrap_err().to_string();
    assert!(said.contains("more than one currency"), "{said}");
}

#[tokio::test]
async fn syncing_twice_changes_nothing() {
    let world = World::new().await;
    world.sync(RunKind::Regular).await.unwrap();
    let first = world.snapshot();
    let report = world.sync_at(RunKind::Regular, "2026-12-19T00:00:00Z").await.unwrap();
    assert_eq!((report.counts.new, report.counts.changed), (0, 0));
    assert_eq!(world.snapshot(), first);
    world.sync_at(RunKind::Reread, "2026-12-19T02:00:00Z").await.unwrap();
    assert_eq!(world.snapshot(), first);
}

#[tokio::test]
async fn pages_in_another_order_give_the_same_database() {
    let world = World::new().await;
    world.sync(RunKind::Regular).await.unwrap();
    let other = World::new().await;
    other.fake.with(|data| {
        data.reverse = true;
        data.page_size = 3;
    });
    other.sync(RunKind::Regular).await.unwrap();
    assert_eq!(other.snapshot(), world.snapshot());
}

#[tokio::test]
async fn a_run_that_fails_halfway_keeps_what_it_had_and_the_next_run_completes_it() {
    let clean = World::new().await;
    clean.sync(RunKind::Regular).await.unwrap();

    let world = World::new().await;
    // The accounts go in the order of finance.toml: savings and Streamline, then the Coin Bag, which breaks.
    world.fake.with(|data| data.broken_account = Some(COIN_BAG.into()));
    let failure = world.sync(RunKind::Regular).await.unwrap_err();
    assert_eq!((failure.kind, failure.code.as_str()), (Kind::Redbark, "internal_error"));
    assert_eq!(last_run(&world), ("failed".into(), Some("internal_error".into())));
    assert!(world.count(&format!("SELECT count(*) FROM transactions WHERE account_id = '{STREAMLINE}'")) > 0);
    assert_eq!(world.count(&format!("SELECT count(*) FROM transactions WHERE account_id = '{VISA}'")), 0);

    world.fake.with(|data| data.broken_account = None);
    world.sync_at(RunKind::Regular, "2026-12-18T23:00:00Z").await.unwrap();
    assert_eq!(world.snapshot(), clean.snapshot());
}

#[tokio::test]
async fn a_pending_transaction_that_posts_with_a_new_id_is_never_counted_twice() {
    let world = World::new().await;
    world.sync(RunKind::Regular).await.unwrap();
    let before = world.count("SELECT count(*) FROM transactions");

    // It posts the next day, under another id and for a little more, as a tip would do.
    world.fake.with(|data| {
        data.transactions.retain(|row| row["id"] != "txn_ak_pending_cafe");
        let day = jiff::civil::date(2026, 12, 18);
        data.transactions.push(fixtures::transaction(
            "txn_ak_posted_cafe",
            STREAMLINE,
            day,
            -750,
            "nzd",
            "Corner Cafe",
            "posted",
        ));
    });
    let report = world.sync_at(RunKind::Regular, "2026-12-19T22:00:00Z").await.unwrap();
    assert_eq!((report.counts.new, report.counts.pending), (1, 1));
    assert_eq!(world.count("SELECT count(*) FROM transactions"), before + 1);
    assert_eq!(world.count("SELECT count(*) FROM pending_transactions WHERE merchant = 'Corner Cafe'"), 0);
    assert_eq!(world.count("SELECT count(*) FROM transactions WHERE merchant = 'Corner Cafe'"), 1);
}

#[tokio::test]
async fn a_changed_posted_transaction_is_updated_in_place() {
    let world = World::new().await;
    world.sync(RunKind::Regular).await.unwrap();
    let before = world.count("SELECT count(*) FROM transactions");
    let id: String = world
        .conn
        .query_row("SELECT id FROM transactions WHERE merchant = 'Fuel Stop' ORDER BY date DESC LIMIT 1", [], |row| {
            row.get(0)
        })
        .unwrap();
    world.fake.with(|data| {
        let row = data.transactions.iter_mut().find(|row| row["id"] == id.as_str()).unwrap();
        row["merchant_name"] = json!("Fuel Stop Ltd");
    });
    let report = world.sync_at(RunKind::Regular, "2026-12-19T00:00:00Z").await.unwrap();
    assert_eq!((report.counts.new, report.counts.changed), (0, 1));
    assert_eq!(world.count("SELECT count(*) FROM transactions"), before);
    assert_eq!(
        world.count(&format!("SELECT count(*) FROM transactions WHERE id = '{id}' AND merchant = 'Fuel Stop Ltd'")),
        1
    );
}

#[tokio::test]
async fn the_reread_marks_dropped_rows_and_never_deletes_them() {
    let world = World::new().await;
    world.sync(RunKind::Regular).await.unwrap();
    let total = world.count("SELECT count(*) FROM transactions");
    let id: String = world
        .conn
        .query_row("SELECT id FROM transactions WHERE date = '2026-11-15' AND merchant = 'Employer Ltd'", [], |row| {
            row.get(0)
        })
        .unwrap();
    world.fake.with(|data| data.transactions.retain(|row| row["id"] != id.as_str()));

    // A regular run does not judge what is missing.
    world.sync_at(RunKind::Regular, "2026-12-19T00:00:00Z").await.unwrap();
    assert_eq!(world.count("SELECT count(*) FROM transactions WHERE vanished_at IS NOT NULL"), 0);

    let report = world.sync_at(RunKind::Reread, "2026-12-19T14:00:00Z").await.unwrap();
    assert_eq!(report.counts.vanished, 1);
    assert_eq!(world.count("SELECT count(*) FROM transactions"), total);
    assert_eq!(
        world.count(&format!("SELECT count(*) FROM transactions WHERE id = '{id}' AND vanished_at IS NOT NULL")),
        1
    );

    // It comes back.
    world.fake.with(|data| data.transactions = fixtures::transactions());
    world.sync_at(RunKind::Reread, "2026-12-20T14:00:00Z").await.unwrap();
    assert_eq!(world.count("SELECT count(*) FROM transactions WHERE vanished_at IS NOT NULL"), 0);
}

#[tokio::test]
async fn a_regular_run_reads_from_ten_days_before_the_newest_posted_date() {
    let world = World::new().await;
    world.sync(RunKind::Regular).await.unwrap();
    world.fake.forget_seen();
    world.sync_at(RunKind::Regular, "2026-12-19T00:00:00Z").await.unwrap();
    let seen = world.fake.seen();
    let streamline = seen
        .iter()
        .find(|seen| seen.path == "/v2/transactions" && seen.query.contains(STREAMLINE))
        .expect("Streamline was read");
    // Its newest posted row is on 16 December.
    assert!(streamline.query.contains("from=2026-12-06"), "{}", streamline.query);
    assert!(streamline.query.contains("to=2026-12-19") && streamline.query.contains("include_pending=true"));
    // The Vault has nothing yet, so it starts with 90 days again.
    let vault = seen.iter().find(|seen| seen.path == "/v2/transactions" && seen.query.contains(VAULT)).unwrap();
    assert!(vault.query.contains("from=2026-09-20"), "{}", vault.query);
}

#[tokio::test]
async fn rate_limits_and_outages_are_waited_out() {
    let world = World::new().await;
    world.fake.fault("/v2/me", Fault::Status(429, "rate_limit_exceeded", Some("1")));
    world.fake.fault("/v2/balances", Fault::Status(503, "upstream_unavailable", None));
    world.fake.fault(
        "/v2/balances",
        Fault::Status(429, "too_many_concurrent_requests", Some("Wed, 21 Oct 2026 07:28:00 GMT")),
    );
    world.fake.fault("/v2/accounts", Fault::Slow(Duration::from_secs(2)));
    world.fake.fault("/v2/transactions", Fault::CutOff);
    let report = world.sync(RunKind::Regular).await.unwrap();
    assert_eq!(report.outcome, "ok");
    let log = world.log.lines().join("\n");
    for code in [
        "rate_limit_exceeded on try 1",
        "upstream_unavailable on try 1",
        "too_many_concurrent_requests on try 2",
        "timeout on try 1",
        "cut_off on try 1",
    ] {
        assert!(log.contains(code), "{code}: {log}");
    }
    let clean = World::new().await;
    clean.sync(RunKind::Regular).await.unwrap();
    assert_eq!(world.snapshot(), clean.snapshot());
}

#[tokio::test]
async fn five_tries_and_then_the_run_fails() {
    let world = World::new().await;
    for _ in 0..5 {
        world.fake.fault("/v2/me", Fault::Status(429, "rate_limit_exceeded", Some("1")));
    }
    let failure = world.sync(RunKind::Regular).await.unwrap_err();
    assert_eq!(failure.code, "rate_limit_exceeded");
    assert_eq!(world.fake.seen().len(), 5);
    assert_eq!(last_run(&world), ("failed".into(), Some("rate_limit_exceeded".into())));
}

#[tokio::test]
async fn a_wait_past_the_deadline_is_not_taken() {
    let world = World::new().await;
    world.fake.fault("/v2/me", Fault::Status(429, "rate_limit_exceeded", Some("300")));
    let deadline = tokio::time::Instant::now() + Duration::from_millis(100);
    let pace = Pace { second: Duration::from_secs(1), timeout: Duration::from_secs(5) };
    let mut client = Client::for_tests(&world.fake.url, &world.key, pace, deadline, world.log.clone());
    let started = std::time::Instant::now();
    let mut run = Sync {
        conn: &world.conn,
        client: &mut client,
        settings: &world.settings,
        now: NOW.parse().unwrap(),
        log: world.log.clone(),
    };
    let failure = run.run(RunKind::Regular).await.unwrap_err();
    assert_eq!(failure.kind, Kind::Deadline);
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn a_refused_key_stops_the_run_at_once() {
    for (path, status, code) in [("/v2/me", 401, "api_key_invalid"), ("/v2/transactions", 403, "insufficient_scope")] {
        let world = World::new().await;
        world.fake.fault(path, Fault::Status(status, code, Some("1")));
        let failure = world.sync(RunKind::Regular).await.unwrap_err();
        assert_eq!((failure.kind, failure.code.as_str()), (Kind::Auth, code));
        assert_eq!(failure.exit_code(), 77);
        let seen = world.fake.seen();
        assert_eq!(seen.iter().filter(|seen| seen.path == path).count(), 1, "{path} was retried");
        assert_eq!(seen.last().unwrap().path, path, "the run went on after {status}");
        assert_eq!(last_run(&world), ("failed".into(), Some(code.into())));
    }
}

#[tokio::test]
async fn a_wrong_key_is_refused_by_the_fake_too() {
    let world = World::new().await;
    world.fake.with(|data| data.expected_key = test_key("other"));
    let failure = world.sync(RunKind::Regular).await.unwrap_err();
    assert_eq!((failure.kind, failure.code.as_str()), (Kind::Auth, "api_key_invalid"));
    assert_eq!(world.fake.seen().len(), 1);
}

#[tokio::test]
async fn a_key_that_can_write_is_refused_before_any_data_is_read() {
    let world = World::new().await;
    world.fake.with(|data| data.me = fixtures::me(&["data:read", "connections:read", "syncs:write"]));
    let failure = world.sync(RunKind::Regular).await.unwrap_err();
    assert_eq!(failure.kind, Kind::Setup);
    assert!(failure.to_string().contains("beyond reading (syncs:write)"), "{failure}");
    assert_eq!(world.fake.seen().len(), 1);
}

#[tokio::test]
async fn an_expired_page_link_starts_the_list_again() {
    let world = World::new().await;
    world.fake.with(|data| data.page_fault = Some((7, Fault::Status(400, "page_invalid", None))));
    world.sync(RunKind::Regular).await.unwrap();
    assert!(world.log.lines().join("\n").contains("a page link expired"));
    let clean = World::new().await;
    clean.sync(RunKind::Regular).await.unwrap();
    assert_eq!(world.snapshot(), clean.snapshot());
}

#[tokio::test]
async fn json_that_ends_early_fails_the_run_and_keeps_the_old_data() {
    let world = World::new().await;
    world.sync(RunKind::Regular).await.unwrap();
    let before = world.snapshot();
    world.fake.fault("/v2/transactions", Fault::Truncated);
    let failure = world.sync_at(RunKind::Regular, "2026-12-19T00:00:00Z").await.unwrap_err();
    assert_eq!((failure.kind, failure.code.as_str()), (Kind::Shape, "bad_shape"));
    assert_eq!(world.snapshot(), before);
}

#[tokio::test]
async fn an_unknown_transaction_status_fails_the_run_and_names_the_status() {
    let world = World::new().await;
    world.fake.with(|data| {
        let recent = data.transactions.iter_mut().find(|row| row["date"] == "2026-12-16").unwrap();
        recent["status"] = json!("authorised");
    });
    let failure = world.sync(RunKind::Regular).await.unwrap_err();
    assert!(failure.to_string().contains("status \"authorised\""), "{failure}");
}

#[tokio::test]
async fn an_unavailable_account_is_skipped_and_the_run_is_partial() {
    let world = World::new().await;
    world.fake.with(|data| {
        let vault = data.accounts.iter_mut().find(|account| account["id"] == VAULT).unwrap();
        vault["status"] = json!("unavailable");
    });
    let report = world.sync(RunKind::Regular).await.unwrap();
    assert_eq!((report.outcome, report.counts.skipped), ("partial", 1));
    assert!(!world.fake.seen().iter().any(|seen| seen.query.contains(VAULT) && seen.path == "/v2/transactions"));
    assert_eq!(last_run(&world).0, "partial");
}

#[tokio::test]
async fn an_account_taken_out_of_the_settings_keeps_its_rows_and_is_no_longer_read() {
    let mut world = World::new().await;
    world.sync(RunKind::Regular).await.unwrap();
    let kept = world.count(&format!("SELECT count(*) FROM transactions WHERE account_id = '{VISA}'"));
    world.settings.accounts.retain(|account| account.name != "Visa Platinum Rewards");
    world.fake.forget_seen();
    world.sync_at(RunKind::Regular, "2026-12-19T00:00:00Z").await.unwrap();
    assert!(!world.fake.seen().iter().any(|seen| seen.query.contains(VISA)));
    assert_eq!(world.count(&format!("SELECT included FROM accounts WHERE id = '{VISA}'")), 0);
    assert_eq!(world.count(&format!("SELECT count(*) FROM transactions WHERE account_id = '{VISA}'")), kept);
}

#[tokio::test]
async fn the_backfill_reads_month_by_month_to_redbarks_limit_once() {
    let world = World::new().await;
    world.sync(RunKind::Backfill).await.unwrap();
    let everything: i64 =
        fixtures::transactions().iter().filter(|row| row["account"] != BUSINESS && row["status"] == "posted").count()
            as i64;
    assert_eq!(world.count("SELECT count(*) FROM transactions"), everything);
    assert_eq!(world.count("SELECT count(*) FROM accounts WHERE backfill_done = 1"), 5);
    // 24 months from December 2026 back to January 2025, then the refused one.
    let months = world
        .fake
        .seen()
        .iter()
        .filter(|seen| {
            seen.path == "/v2/transactions" && seen.query.contains(STREAMLINE) && !seen.query.contains("page=")
        })
        .count();
    assert_eq!(months, 25);

    world.fake.forget_seen();
    let report = world.sync_at(RunKind::Backfill, "2026-12-19T00:00:00Z").await.unwrap();
    assert_eq!(report.counts.new, 0);
    assert_eq!(transaction_requests(&world), 0);
}

#[tokio::test]
async fn a_backfill_that_stopped_goes_on_from_its_oldest_month() {
    let world = World::new().await;
    // Months go newest first: December and November are read, then October breaks.
    world.fake.with(|data| data.broken_from = Some("2026-10-01".into()));
    world.sync(RunKind::Backfill).await.unwrap_err();
    let sql = |id: &str| format!("SELECT backfilled_from FROM accounts WHERE id = '{id}'");
    let oldest: String = world.conn.query_row(&sql(fixtures::SAVINGS), [], |row| row.get(0)).unwrap();
    assert_eq!(oldest, "2026-11-01");

    world.fake.with(|data| data.broken_from = None);
    world.fake.forget_seen();
    world.sync_at(RunKind::Backfill, "2026-12-19T00:00:00Z").await.unwrap();
    let first = world.fake.seen().into_iter().find(|seen| seen.path == "/v2/transactions").unwrap();
    assert!(first.query.contains(fixtures::SAVINGS) && first.query.contains("from=2026-10-01"), "{}", first.query);
    assert_eq!(world.count("SELECT count(*) FROM accounts WHERE backfill_done = 1"), 5);
    let saved = world.count(&format!("SELECT count(*) FROM transactions WHERE account_id = '{STREAMLINE}'"));
    let expected =
        fixtures::transactions().iter().filter(|row| row["account"] == STREAMLINE && row["status"] == "posted").count();
    assert_eq!(saved, expected as i64);
}

#[tokio::test]
async fn a_dry_run_writes_nothing_to_the_file() {
    let world = World::new().await;
    world.sync(RunKind::Regular).await.unwrap();
    let path = world.folder.path().join("finance.db");
    world.conn.pragma_update(None, "wal_checkpoint", "TRUNCATE").unwrap();
    let before = std::fs::read(&path).unwrap();
    world.fake.with(|data| {
        data.transactions.push(fixtures::transaction(
            "txn_ak_new",
            STREAMLINE,
            jiff::civil::date(2026, 12, 18),
            -100,
            "nzd",
            "New",
            "posted",
        ))
    });
    let copy = crate::db::copy_in_memory(&path).unwrap();
    let report = world.sync_into(&copy, RunKind::Regular, "2026-12-19T00:00:00Z").await.unwrap();
    assert_eq!(report.counts.new, 1);
    world.conn.pragma_update(None, "wal_checkpoint", "TRUNCATE").unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn accounts_are_matched_by_name_once_and_refusals_never_name_them() {
    let found: Vec<Account> = fixtures::accounts().into_iter().map(|value| Account::read(value).unwrap()).collect();
    let settings = |text: &str| Settings::parse(text).unwrap().accounts;

    let all = settings(fixtures::SETTINGS);
    let chosen = choose(&all, &found).unwrap();
    assert_eq!(chosen.len(), 5);

    let missing = settings(
        "[[account]]\nname = \"Joint Savings\"\nrole = \"savings\"\n[[account]]\nname = \"Secret Stash\"\nrole = \"savings\"\n",
    );
    let said = choose(&missing, &found).unwrap_err().to_string();
    assert!(said.contains("number 2") && !said.contains("Secret Stash"), "{said}");

    let mut twins = found;
    twins.push(Account::read(fixtures::account("acct_Twin01", "The Vault", "savings", "conn_Bank01")).unwrap());
    let said =
        choose(&settings("[[account]]\nname = \"The Vault\"\nrole = \"savings\"\n"), &twins).unwrap_err().to_string();
    assert!(said.contains("matches 2 accounts") && said.contains("Add its id"), "{said}");
    let by_id = settings("[[account]]\nname = \"The Vault\"\nid = \"acct_Twin01\"\nrole = \"savings\"\n");
    assert_eq!(choose(&by_id, &twins).unwrap()[0].0.id.as_str(), "acct_Twin01");
    let wrong_id = settings("[[account]]\nname = \"The Vault\"\nid = \"acct_JointSav01\"\nrole = \"savings\"\n");
    assert!(choose(&wrong_id, &twins).is_err());
    let twice = settings(
        "[[account]]\nname = \"The Vault\"\nid = \"acct_Twin01\"\nrole = \"savings\"\n[[account]]\nname = \"The Vault\"\nid = \"acct_Twin01\"\nrole = \"card\"\n",
    );
    assert!(choose(&twice, &twins).unwrap_err().to_string().contains("twice"));
}
