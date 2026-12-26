//! The sync against a fake Redbark, with made-up data only: what is fetched and kept, what is never fetched, retries
//! and faults, duplicates, and that the key never leaks.

mod brokerage;
mod dashboard;
mod fake;
mod fixtures;
mod ibkr;
mod leak;
mod query;
mod serve;
mod sync;

use std::time::Duration;

use jiff::Timestamp;
use rusqlite::Connection;
use tempfile::TempDir;

use crate::{
    db,
    error::Result,
    log::Log,
    redbark::{Client, Pace},
    secret::Secret,
    settings::Settings,
    sync::{Report, RunKind, Sync},
};
use fake::{Data, Fake};

/// The fake time of the first run: 11:00 on 19 December 2026 in Auckland.
pub const NOW: &str = "2026-12-18T22:00:00Z";
/// Retries and gaps take milliseconds instead of seconds.
pub const PACE: Pace = Pace { second: Duration::from_millis(1), timeout: Duration::from_millis(500) };

/// A key in Redbark's form, made at run time so that the repo holds no string the secret scan would find.
pub fn test_key(tag: &str) -> String {
    format!("rbk_{}_{tag}0123456789", "test")
}

pub struct World {
    pub fake: Fake,
    pub folder: TempDir,
    pub conn: Connection,
    pub settings: Settings,
    pub key: Secret,
    pub log: Log,
}

impl World {
    pub async fn new() -> World {
        World::with_key(&test_key("fixture")).await
    }

    pub async fn with_key(key: &str) -> World {
        let fake = Fake::start(Data {
            me: fixtures::me(&["data:read", "connections:read"]),
            connections: fixtures::connections(),
            accounts: fixtures::accounts(),
            balances: fixtures::balances(),
            transactions: fixtures::transactions(),
            holdings: fixtures::holdings(),
            trades: fixtures::trades(),
            professional: true,
            page_size: 7,
            oldest: Some(jiff::civil::date(2025, 1, 1)),
            expected_key: key.into(),
            ..Data::default()
        })
        .await;
        let folder = tempfile::tempdir().unwrap();
        let conn = db::open(&folder.path().join("finance.db")).unwrap();
        World {
            fake,
            folder,
            conn,
            settings: Settings::parse(fixtures::SETTINGS).unwrap(),
            key: Secret::new(key).unwrap(),
            log: Log::kept(),
        }
    }

    pub async fn sync(&self, kind: RunKind) -> Result<Report> {
        self.sync_at(kind, NOW).await
    }

    pub async fn sync_at(&self, kind: RunKind, now: &str) -> Result<Report> {
        self.sync_into(&self.conn, kind, now).await
    }

    pub async fn sync_into(&self, conn: &Connection, kind: RunKind, now: &str) -> Result<Report> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let mut client = Client::for_tests(&self.fake.url, &self.key, PACE, deadline, self.log.clone());
        let now: Timestamp = now.parse().unwrap();
        let mut run = Sync { conn, client: &mut client, settings: &self.settings, now, log: self.log.clone() };
        run.run(kind).await
    }

    /// What the database holds, without the times it was seen: equal for equal content.
    pub fn snapshot(&self) -> Vec<String> {
        snapshot(&self.conn)
    }

    pub fn count(&self, sql: &str) -> i64 {
        self.conn.query_row(sql, [], |row| row.get(0)).unwrap()
    }
}

pub fn snapshot(conn: &Connection) -> Vec<String> {
    let mut rows = Vec::new();
    for sql in [
        "SELECT id, account_id, date, amount, currency, merchant, content_hash, vanished_at IS NULL FROM transactions",
        "SELECT account_id, id, date, amount, currency, merchant, '', 1 FROM pending_transactions",
    ] {
        let mut query = conn.prepare(&format!("{sql} ORDER BY 1, 2")).unwrap();
        let found = query
            .query_map([], |row| {
                Ok(format!(
                    "{}|{}|{}|{}|{}|{:?}|{}|{}",
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, i64>(7)?,
                ))
            })
            .unwrap();
        rows.extend(found.map(|row| row.unwrap()));
    }
    rows
}
