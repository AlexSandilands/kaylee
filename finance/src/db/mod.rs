//! The SQLite database in `/var/lib/kaylee-finance/finance.db`, and its migrations.
//!
//! Migrations are the numbered `.sql` files in `migrations/`, built into the binary. Each is applied in one
//! transaction and recorded in `PRAGMA user_version`. They only go forward, and an existing database is copied aside
//! first (`finance.db.before-vN`, in the same 0700 folder). A database from a newer version of this binary is refused.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};

use crate::error::{Failure, Result};

/// Every migration, in order. A new one goes at the end with the next number, and never changes an earlier one.
pub const MIGRATIONS: &[(u32, &str)] = &[
    (1, include_str!("migrations/0001_initial.sql")),
    (2, include_str!("migrations/0002_brokerage.sql")),
    (3, include_str!("migrations/0003_ibkr.sql")),
];

pub fn latest() -> u32 {
    MIGRATIONS.last().map_or(0, |(version, _)| *version)
}

/// Opens the database for writing, creating it if need be, and brings it up to date.
pub fn open(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    settle(&conn)?;
    migrate(&conn, Some(path))?;
    Ok(conn)
}

/// A copy in memory of the database at `path`, if there is one, brought up to date. For `sync --dry-run`, which must
/// change nothing on disk: the file is only read.
pub fn copy_in_memory(path: &Path) -> Result<Connection> {
    let mut conn = Connection::open_in_memory()?;
    if path.exists() {
        let file = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        rusqlite::backup::Backup::new(&file, &mut conn)?.run_to_completion(256, std::time::Duration::ZERO, None)?;
    }
    settle(&conn)?;
    migrate(&conn, None)?;
    Ok(conn)
}

fn settle(conn: &Connection) -> Result<()> {
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.busy_timeout(std::time::Duration::from_secs(10))?;
    Ok(())
}

/// Applies the migrations the database does not have yet. `path` is where a copy goes first; None in memory.
pub fn migrate(conn: &Connection, path: Option<&Path>) -> Result<()> {
    let have: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if have > latest() {
        return Err(Failure::setup(format!(
            "the database is at version {have}, newer than this kaylee-finance knows ({}). Install the newer release",
            latest()
        )));
    }
    if have == latest() {
        return Ok(());
    }
    if let (Some(path), true) = (path, have > 0) {
        copy_aside(conn, path, have)?;
    }
    for (version, sql) in MIGRATIONS.iter().filter(|(version, _)| *version > have) {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", version)?;
        tx.commit()?;
    }
    Ok(())
}

/// `finance.db.before-vN`, a full copy taken with `VACUUM INTO` before migrating from version N.
fn copy_aside(conn: &Connection, path: &Path, have: u32) -> Result<PathBuf> {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".before-v{have}"));
    let copy = path.with_file_name(name);
    match std::fs::remove_file(&copy) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(Failure::setup(format!("{} is in the way", copy.display()))),
    }
    let target = copy.to_str().ok_or_else(|| Failure::setup("the database's folder is not UTF-8"))?;
    conn.execute("VACUUM INTO ?1", [target])?;
    Ok(copy)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(conn: &Connection) {
        let integrity: String = conn.query_row("PRAGMA integrity_check", [], |row| row.get(0)).unwrap();
        assert_eq!(integrity, "ok");
        let broken: i64 =
            conn.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| row.get(0)).unwrap();
        assert_eq!(broken, 0);
        let version: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0)).unwrap();
        assert_eq!(version, latest());
    }

    #[test]
    fn migrations_are_numbered_in_order_and_hold_no_transactions_of_their_own() {
        for (index, (version, sql)) in MIGRATIONS.iter().enumerate() {
            assert_eq!(*version as usize, index + 1);
            let upper = sql.to_uppercase();
            assert!(!upper.contains("BEGIN") && !upper.contains("COMMIT"), "migration {version}");
        }
    }

    #[test]
    fn every_migration_runs_from_empty() {
        let folder = tempfile::tempdir().unwrap();
        let conn = open(&folder.path().join("finance.db")).unwrap();
        check(&conn);
        let mode: String = conn.pragma_query_value(None, "journal_mode", |row| row.get(0)).unwrap();
        assert_eq!(mode, "wal");
    }

    #[test]
    fn every_earlier_version_migrates_to_the_latest_after_a_copy() {
        for start in 1..latest() {
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join("finance.db");
            {
                let conn = Connection::open(&path).unwrap();
                for (version, sql) in MIGRATIONS.iter().filter(|(version, _)| *version <= start) {
                    conn.execute_batch(sql).unwrap();
                    conn.pragma_update(None, "user_version", version).unwrap();
                }
            }
            check(&open(&path).unwrap());
            assert!(folder.path().join(format!("finance.db.before-v{start}")).exists());
        }
    }

    #[test]
    fn the_runs_survive_their_table_being_made_again() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("finance.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(MIGRATIONS[0].1).unwrap();
            conn.pragma_update(None, "user_version", 1).unwrap();
            conn.execute(
                "INSERT INTO sync_runs (kind, started_at, outcome, transactions_new) VALUES ('reread', 't', 'ok', 7)",
                [],
            )
            .unwrap();
        }
        let conn = open(&path).unwrap();
        let kept: (String, i64, i64) = conn
            .query_row("SELECT kind, transactions_new, holdings FROM sync_runs", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .unwrap();
        assert_eq!(kept, ("reread".into(), 7, 0));
        conn.execute("INSERT INTO sync_runs (kind, started_at) VALUES ('ibkr', 't')", []).unwrap();
        assert!(conn.execute("INSERT INTO sync_runs (kind, started_at) VALUES ('other', 't')", []).is_err());
    }

    #[test]
    fn opening_again_changes_nothing() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("finance.db");
        drop(open(&path).unwrap());
        check(&open(&path).unwrap());
        assert!(!folder.path().join("finance.db.before-v1").exists());
    }

    #[test]
    fn a_database_from_a_newer_release_is_refused_and_left_alone() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("finance.db");
        Connection::open(&path).unwrap().pragma_update(None, "user_version", latest() + 1).unwrap();
        let said = open(&path).unwrap_err().to_string();
        assert!(said.contains("newer than this kaylee-finance knows"), "{said}");
        let version: u32 =
            Connection::open(&path).unwrap().pragma_query_value(None, "user_version", |row| row.get(0)).unwrap();
        assert_eq!(version, latest() + 1);
    }

    #[test]
    fn a_dry_run_copy_never_writes_the_file() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("finance.db");
        let conn = copy_in_memory(&path).unwrap();
        check(&conn);
        assert!(!path.exists());
        drop(open(&path).unwrap());
        let before = std::fs::read(&path).unwrap();
        let copy = copy_in_memory(&path).unwrap();
        copy.execute("INSERT INTO sync_runs (kind, started_at) VALUES ('regular', 'x')", []).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
}
