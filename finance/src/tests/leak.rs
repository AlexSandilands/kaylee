//! The canary key: runs that succeed and fail, against a fake that echoes the key back in its errors, and then a
//! search for the key in everything a run leaves behind.

use std::panic::{AssertUnwindSafe, catch_unwind};

use super::{fake::Fault, *};

#[tokio::test]
async fn the_key_never_reaches_the_log_the_database_an_error_or_a_panic() {
    let canary = test_key("canary");
    let mut world = World::with_key(&canary).await;
    let mut said = Vec::new();

    world.sync(RunKind::Regular).await.unwrap();
    for (path, status) in [("/v2/me", 401), ("/v2/accounts", 500), ("/v2/transactions", 429), ("/v2/balances", 403)] {
        world.fake.fault(path, Fault::EchoKey(status));
        if status == 429 {
            for _ in 0..4 {
                world.fake.fault(path, Fault::EchoKey(status));
            }
        }
        let failure = world.sync_at(RunKind::Regular, "2026-12-19T00:00:00Z").await.unwrap_err();
        said.push(failure.to_string());
        said.push(format!("{failure:?}"));
    }
    world.sync_at(RunKind::Reread, "2026-12-19T02:00:00Z").await.unwrap();
    // And the brokerage's endpoints, which only the holdings run asks.
    world.settings = Settings::parse(&format!("{}{}", fixtures::SETTINGS, fixtures::BROKERAGE_SETTING)).unwrap();
    world.sync_at(RunKind::Holdings, "2026-12-19T03:00:00Z").await.unwrap();
    // The bare key is made of the same characters as a request id, so it must be refused as one.
    world.fake.fault("/v2/accounts", Fault::EchoKeyAsRequestId(500));
    let failure = world.sync_at(RunKind::Regular, "2026-12-19T02:30:00Z").await.unwrap_err();
    said.push(failure.to_string());
    said.push(format!("{failure:?}"));
    for path in ["/v2/holdings", "/v2/trades"] {
        world.fake.fault(path, Fault::EchoKey(500));
        let failure = world.sync_at(RunKind::Holdings, "2026-12-19T04:00:00Z").await.unwrap_err();
        said.push(failure.to_string());
        said.push(format!("{failure:?}"));
    }

    // The fake saw the key, so the search below is not empty-handed.
    assert!(world.fake.seen().iter().all(|seen| seen.authorization == format!("Bearer {canary}")));

    said.extend(world.log.lines());
    said.push(format!("{:?}", world.key));
    let panic =
        catch_unwind(AssertUnwindSafe(|| panic!("a run broke: {:?} {}", world.key, said.join(" ")))).unwrap_err();
    said.push(panic.downcast_ref::<String>().cloned().unwrap_or_default());
    let secret_part = canary.trim_start_matches("rbk_");
    for text in &said {
        assert!(!text.contains(secret_part), "the key is in: {text}");
    }

    drop(world.conn);
    for file in std::fs::read_dir(world.folder.path()).unwrap() {
        let bytes = std::fs::read(file.unwrap().path()).unwrap();
        let found = bytes.windows(secret_part.len()).any(|window| window == secret_part.as_bytes());
        assert!(!found, "the key is in the database's files");
    }
}
