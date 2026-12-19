//! Encrypted backups of the database, and putting one back.
//!
//! `backup` copies the database into memory with SQLite's backup API, so the copy is consistent while a sync writes,
//! and pipes it to `age`, which encrypts it to the owner's public keys from `finance.toml`. The plain copy never
//! touches the disk. The private keys never come near the host, so nothing here can read a backup back.
//!
//! `restore` takes a plain database on stdin (the owner pipes `age -d` into it), checks it in a file beside the
//! database, and only then moves the database in use aside and puts the copy in its place. Nothing is deleted.

use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use jiff::civil::Date;
use rusqlite::{Connection, OpenFlags};

use crate::{
    db,
    error::{Failure, Result},
    log::Log,
};

/// Where Arch's `age` package puts it. The backup unit's PATH is not trusted for this.
pub const AGE: &str = "/usr/bin/age";
/// The newest daily backups to keep, and the months to keep one each of (the newest in that month).
const DAILY: usize = 14;
const MONTHLY: usize = 12;
/// A restore refuses more than this on stdin. The database is far smaller; this only stops a runaway pipe.
const MOST: u64 = 8 << 30;

/// `finance-2027-01-31.db.age`, the only names that `prune` ever deletes.
fn name_for(date: Date) -> String {
    format!("finance-{date}.db.age")
}

pub fn date_of(name: &str) -> Option<Date> {
    let date = name.strip_prefix("finance-")?.strip_suffix(".db.age")?;
    // Exactly YYYY-MM-DD, so that no other file can ever match.
    (date.len() == 10 && date.bytes().all(|b| b.is_ascii_digit() || b == b'-')).then(|| date.parse().ok())?
}

pub struct Backup<'a> {
    pub database: &'a Path,
    pub folder: &'a Path,
    pub recipients: &'a [String],
    pub age: &'a Path,
    pub today: Date,
    pub log: Log,
}

impl Backup<'_> {
    /// Writes today's backup, replacing one made earlier today, then prunes. Returns the new file.
    pub fn run(&self) -> Result<PathBuf> {
        if self.recipients.is_empty() {
            return Err(Failure::setup(
                "finance.toml has no [backup] recipients, so nothing was backed up. Add your age public key",
            ));
        }
        if !self.database.exists() {
            return Err(Failure::setup("there is no database yet, so nothing was backed up"));
        }
        let plain = snapshot(self.database)?;
        let target = self.folder.join(name_for(self.today));
        let partial = self.folder.join(format!(".{}.part", name_for(self.today)));
        let written = self.encrypt(&plain, &partial).and_then(|()| {
            fs::File::open(&partial)
                .and_then(|file| file.sync_all())
                .map_err(|_| io_failure("cannot sync the backup"))?;
            fs::rename(&partial, &target).map_err(|_| io_failure("cannot put the backup in place"))
        });
        if written.is_err() {
            let _ = fs::remove_file(&partial);
        }
        written?;
        let removed = prune(self.folder)?;
        self.log.line(format!(
            "backup written: {} ({} bytes encrypted to {} key(s)); {removed} old backup(s) removed",
            name_for(self.today),
            fs::metadata(&target).map(|meta| meta.len()).unwrap_or(0),
            self.recipients.len()
        ));
        Ok(target)
    }

    fn encrypt(&self, plain: &[u8], output: &Path) -> Result<()> {
        let mut age = Command::new(self.age);
        age.env_clear().arg("--encrypt");
        for recipient in self.recipients {
            age.arg("--recipient").arg(recipient);
        }
        let mut child = age
            .arg("--output")
            .arg(output)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|_| Failure::setup(format!("{} cannot be run; install the age package", self.age.display())))?;
        let fed = child.stdin.take().map(|mut stdin| stdin.write_all(plain));
        let status = child.wait().map_err(|_| io_failure("age did not finish"))?;
        if !status.success() || !matches!(fed, Some(Ok(()))) {
            return Err(Failure::new(crate::error::Kind::Setup, "age_failed", "age could not encrypt the backup"));
        }
        Ok(())
    }
}

/// The whole database as bytes, copied page by page from a read-only connection.
fn snapshot(path: &Path) -> Result<Vec<u8>> {
    let file = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut memory = Connection::open_in_memory()?;
    rusqlite::backup::Backup::new(&file, &mut memory)?.run_to_completion(256, std::time::Duration::ZERO, None)?;
    Ok(memory.serialize(rusqlite::MAIN_DB)?.to_vec())
}

/// Keeps the newest `DAILY` backups and the newest of each of the newest `MONTHLY` months; deletes the other
/// backups. Returns how many it deleted. Touches nothing but files named like a backup.
pub fn prune(folder: &Path) -> Result<usize> {
    let mut dated: Vec<(Date, PathBuf)> = fs::read_dir(folder)
        .map_err(|_| io_failure("cannot read the backups' folder"))?
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| Some((date_of(entry.file_name().to_str()?)?, entry.path())))
        .collect();
    dated.sort_by_key(|(date, _)| std::cmp::Reverse(*date));
    let mut keep: Vec<Date> = dated.iter().take(DAILY).map(|(date, _)| *date).collect();
    let mut months: Vec<(i16, i8)> = Vec::new();
    for (date, _) in &dated {
        let month = (date.year(), date.month());
        if !months.contains(&month) && months.len() < MONTHLY {
            months.push(month);
            keep.push(*date);
        }
    }
    let mut removed = 0;
    for (date, path) in &dated {
        if !keep.contains(date) {
            fs::remove_file(path).map_err(|_| io_failure("cannot remove an old backup"))?;
            removed += 1;
        }
    }
    Ok(removed)
}

/// What `restore` found in the copy, for the owner to compare with what they expect. Counts only.
#[derive(Debug, PartialEq, Eq)]
pub struct Restored {
    pub version: u32,
    pub transactions: i64,
    pub runs: i64,
    pub aside: Option<PathBuf>,
}

/// Puts the plain database read from `input` in place of `database`, once it checks out. The one in use is moved
/// aside as `finance.db.before-restore-<stamp>`, with its WAL files, and never deleted.
pub fn restore(input: &mut dyn Read, database: &Path, stamp: &str) -> Result<Restored> {
    let folder = database.parent().ok_or_else(|| Failure::setup("the database has no folder"))?;
    let incoming = folder.join("restore.db.part");
    let _ = fs::remove_file(&incoming);
    let copied = fs::File::options()
        .write(true)
        .create_new(true)
        .open(&incoming)
        .and_then(|mut file| {
            let copied = std::io::copy(&mut input.take(MOST + 1), &mut file)?;
            file.sync_all()?;
            Ok(copied)
        })
        .map_err(|_| io_failure("cannot write the copy beside the database"));
    let checked = copied.and_then(|bytes| {
        if bytes > MOST {
            return Err(Failure::setup("that is far too big to be a backup of this database"));
        }
        check(&incoming)
    });
    // On any failure from here until it is in place, the plain copy goes, so none is left lying beside the database.
    let placed = checked.and_then(|counts| {
        let aside = move_aside(database, stamp)?;
        fs::rename(&incoming, database).map_err(|_| io_failure("cannot put the copy in place"))?;
        Ok((counts, aside))
    });
    let ((version, transactions, runs), aside) = match placed {
        Ok(placed) => placed,
        Err(why) => {
            let _ = fs::remove_file(&incoming);
            return Err(why);
        }
    };
    // Brings an older copy up to this release's version, with the usual copy aside first.
    drop(db::open(database)?);
    Ok(Restored { version, transactions, runs, aside })
}

/// A SQLite database of this program, whole, at a version this release knows. Returns the version and two counts.
fn check(path: &Path) -> Result<(u32, i64, i64)> {
    let mut magic = [0u8; 16];
    let is_sqlite =
        fs::File::open(path).and_then(|mut file| file.read_exact(&mut magic)).is_ok() && &magic == b"SQLite format 3\0";
    if !is_sqlite {
        return Err(Failure::setup("that is not a SQLite database: was it decrypted?"));
    }
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let integrity: String = conn.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    if integrity != "ok" {
        return Err(Failure::setup("the copy is damaged (integrity_check), so nothing was changed"));
    }
    let broken: i64 = conn.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| row.get(0))?;
    if broken != 0 {
        return Err(Failure::setup("the copy has broken links between tables, so nothing was changed"));
    }
    let version: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version == 0 || version > db::latest() {
        return Err(Failure::setup(format!(
            "the copy is at version {version}, and this release knows 1 to {}, so nothing was changed",
            db::latest()
        )));
    }
    let count = |table: &str| conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get(0));
    let found = (version, count("transactions")?, count("sync_runs")?);
    Ok(found)
}

fn move_aside(database: &Path, stamp: &str) -> Result<Option<PathBuf>> {
    if !database.exists() {
        return Ok(None);
    }
    let mut name = database.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".before-restore-{stamp}"));
    let aside = database.with_file_name(&name);
    if aside.exists() {
        return Err(Failure::setup(format!("{} is in the way", aside.display())));
    }
    // The WAL files go with it, under names that SQLite pairs with the new one.
    for suffix in ["-wal", "-shm"] {
        let mut from = database.as_os_str().to_os_string();
        from.push(suffix);
        let mut to = aside.as_os_str().to_os_string();
        to.push(suffix);
        if Path::new(&from).exists() {
            fs::rename(&from, &to).map_err(|_| io_failure("cannot move the database's WAL file aside"))?;
        }
    }
    fs::rename(database, &aside).map_err(|_| io_failure("cannot move the database aside"))?;
    Ok(Some(aside))
}

fn io_failure(what: &str) -> Failure {
    // No path or OS error in it: the folder's name is all there is to say, and the caller says it.
    Failure::setup(what)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn date(text: &str) -> Date {
        text.parse().unwrap()
    }

    #[test]
    fn only_exact_backup_names_have_a_date() {
        assert_eq!(date_of("finance-2027-01-31.db.age"), Some(date("2027-01-31")));
        for other in ["finance-2027-1-31.db.age", "finance-2027-01-31.db", "x-2027-01-31.db.age", "finance-.db.age"] {
            assert_eq!(date_of(other), None, "{other}");
        }
        assert_eq!(name_for(date("2027-01-02")), "finance-2027-01-02.db.age");
    }

    #[test]
    fn prune_keeps_14_days_and_12_months_and_nothing_else_is_touched() {
        let folder = tempfile::tempdir().unwrap();
        // A backup every day for two years.
        let mut day = date("2025-01-01");
        while day <= date("2026-12-31") {
            fs::write(folder.path().join(name_for(day)), b"x").unwrap();
            day = day.tomorrow().unwrap();
        }
        fs::write(folder.path().join("notes.txt"), b"mine").unwrap();
        fs::write(folder.path().join(".finance-2026-12-31.db.age.part"), b"x").unwrap();
        prune(folder.path()).unwrap();
        let mut left: Vec<String> =
            fs::read_dir(folder.path()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        let mut expected: Vec<String> = (18..=31).map(|d| format!("finance-2026-12-{d}.db.age")).collect();
        // The newest of each of the 11 months before December.
        for month in 1..=11 {
            let last = date(&format!("2026-{month:02}-01")).last_of_month();
            expected.push(name_for(last));
        }
        expected.extend([".finance-2026-12-31.db.age.part".into(), "notes.txt".into()]);
        expected.sort();
        assert_eq!(left, expected);
        // Again, nothing more goes.
        assert_eq!(prune(folder.path()).unwrap(), 0);
    }

    /// A database with a few rows, as a sync leaves it.
    fn database(folder: &Path) -> PathBuf {
        let path = folder.join("finance.db");
        let conn = db::open(&path).unwrap();
        conn.execute("INSERT INTO sync_runs (kind, started_at) VALUES ('regular', '2026-12-18T22:00:00Z')", [])
            .unwrap();
        path
    }

    /// An age that only copies, so that the flow can be tested where the real one is missing. It records its
    /// arguments, and refuses to run without a recipient.
    fn fake_age(folder: &Path) -> PathBuf {
        let path = folder.join("age");
        fs::write(
            &path,
            "#!/bin/sh\necho \"$@\" > \"$(dirname \"$0\")/age-args\"\n\
             [ \"$2\" = --recipient ] || exit 1\n\
             while [ \"$1\" != --output ]; do shift; done\ncat > \"$2\"\n",
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn a_backup_goes_through_age_and_no_plain_copy_is_left() {
        let folder = tempfile::tempdir().unwrap();
        let tools = tempfile::tempdir().unwrap();
        let database = database(folder.path());
        let backups = folder.path().join("backups");
        fs::create_dir(&backups).unwrap();
        let key = format!("age1{}", "q".repeat(58));
        let log = Log::kept();
        let backup = Backup {
            database: &database,
            folder: &backups,
            recipients: std::slice::from_ref(&key),
            age: &fake_age(tools.path()),
            today: date("2026-12-19"),
            log: log.clone(),
        };
        let written = backup.run().unwrap();
        assert_eq!(written, backups.join("finance-2026-12-19.db.age"));
        assert!(fs::read_to_string(tools.path().join("age-args")).unwrap().starts_with(&format!(
            "--encrypt --recipient {key} --output {}",
            backups.join(".finance-2026-12-19.db.age.part").display()
        )));
        // Only the backup is in the folder, and the fake's copy is the whole database.
        assert_eq!(fs::read_dir(&backups).unwrap().count(), 1);
        let restored = restore(&mut fs::File::open(&written).unwrap(), &folder.path().join("other.db"), "t").unwrap();
        assert_eq!((restored.runs, restored.aside), (1, None));
        assert!(log.lines()[0].starts_with("backup written: finance-2026-12-19.db.age"));
        // A second one today replaces the first.
        backup.run().unwrap();
        assert_eq!(fs::read_dir(&backups).unwrap().count(), 1);
    }

    #[test]
    fn without_a_recipient_or_with_a_failing_age_nothing_is_written() {
        let folder = tempfile::tempdir().unwrap();
        let database = database(folder.path());
        let backups = folder.path().join("backups");
        fs::create_dir(&backups).unwrap();
        let key = format!("age1{}", "q".repeat(58));
        let base = Backup {
            database: &database,
            folder: &backups,
            recipients: &[],
            age: Path::new("/bin/false"),
            today: date("2026-12-19"),
            log: Log::kept(),
        };
        assert!(base.run().unwrap_err().to_string().contains("no [backup] recipients"));
        let failing = Backup { recipients: std::slice::from_ref(&key), ..base };
        assert!(failing.run().unwrap_err().to_string().contains("age could not encrypt"));
        let missing = Backup { age: Path::new("/nonexistent/age"), ..failing };
        assert!(missing.run().unwrap_err().to_string().contains("install the age package"));
        assert_eq!(fs::read_dir(&backups).unwrap().count(), 0);
    }

    #[test]
    fn restore_moves_the_old_database_aside_with_its_wal_and_checks_first() {
        let folder = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let copy = fs::read(database(source.path())).unwrap();
        // The database in use, open with a WAL file beside it.
        let target = folder.path().join("finance.db");
        let open = db::open(&target).unwrap();
        open.execute("INSERT INTO sync_runs (kind, started_at) VALUES ('reread', 'a')", []).unwrap();
        open.execute("INSERT INTO sync_runs (kind, started_at) VALUES ('reread', 'b')", []).unwrap();
        drop(open);
        let before = fs::read(&target).unwrap();
        // What a sync that was stopped hard leaves: a WAL file that belongs to the database in use.
        fs::write(folder.path().join("finance.db-wal"), b"").unwrap();

        for (bad, why) in
            [(b"not a database at all".to_vec(), "not a SQLite database"), (copy[..copy.len() / 2].to_vec(), "damaged")]
        {
            let said = restore(&mut bad.as_slice(), &target, "x").unwrap_err().to_string();
            assert!(said.contains(why) || said.contains("database"), "{said}");
            assert_eq!(fs::read(&target).unwrap(), before);
            assert!(!folder.path().join("restore.db.part").exists());
        }

        let restored = restore(&mut copy.as_slice(), &target, "20261219T0300").unwrap();
        assert_eq!(restored.runs, 1);
        let aside = folder.path().join("finance.db.before-restore-20261219T0300");
        assert_eq!(restored.aside.as_deref(), Some(aside.as_path()));
        assert!(folder.path().join("finance.db.before-restore-20261219T0300-wal").exists());
        let old = Connection::open(&aside).unwrap();
        assert_eq!(old.query_row("SELECT count(*) FROM sync_runs", [], |row| row.get::<_, i64>(0)).unwrap(), 2);
        let now = db::open(&target).unwrap();
        assert_eq!(now.query_row("SELECT count(*) FROM sync_runs", [], |row| row.get::<_, i64>(0)).unwrap(), 1);
        // The same stamp again would overwrite what was set aside, so it is refused.
        drop(now);
        assert!(
            restore(&mut copy.as_slice(), &target, "20261219T0300").unwrap_err().to_string().contains("in the way")
        );
        // And the plain copy it had written is gone with the refusal.
        assert!(!folder.path().join("restore.db.part").exists());
    }

    #[test]
    fn restore_refuses_a_database_from_a_newer_release() {
        let folder = tempfile::tempdir().unwrap();
        let source = database(folder.path());
        Connection::open(&source).unwrap().pragma_update(None, "user_version", db::latest() + 1).unwrap();
        let bytes = fs::read(&source).unwrap();
        let target = folder.path().join("in-use.db");
        let said = restore(&mut bytes.as_slice(), &target, "x").unwrap_err().to_string();
        assert!(said.contains("this release knows"), "{said}");
        assert!(!target.exists());
    }

    /// With the real age, when it is installed: CI installs it. The private keys are made here and thrown away: a
    /// post-quantum one and a classic one when that age can make both (1.3 and newer, with `-pq`), and otherwise the
    /// classic one it makes.
    #[test]
    fn round_trip_through_the_real_age() {
        let (age, keygen) = (Path::new("/usr/bin/age"), Path::new("/usr/bin/age-keygen"));
        let (age, keygen) = match std::env::var_os("KAYLEE_TEST_AGE_DIR") {
            Some(folder) => (PathBuf::from(&folder).join("age"), PathBuf::from(&folder).join("age-keygen")),
            None => (age.to_path_buf(), keygen.to_path_buf()),
        };
        if !age.exists() {
            assert!(std::env::var_os("CI").is_none(), "CI must have age installed for this test");
            eprintln!("skipped: age is not installed");
            return;
        }
        let probe = tempfile::tempdir().unwrap();
        let post_quantum = Command::new(&keygen).arg("-pq").arg("-o").arg(probe.path().join("key")).output().unwrap();
        if post_quantum.status.success() {
            assert!(round_trip(&age, &keygen, &["-pq"]).starts_with("age1pq1"));
            assert!(!round_trip(&age, &keygen, &["-pq=false"]).starts_with("age1pq1"));
        } else {
            assert!(!round_trip(&age, &keygen, &[]).starts_with("age1pq1"));
        }
    }

    /// Makes a key pair with `age-keygen` and these arguments, backs up to its public key and restores with its
    /// private one. Gives the public key.
    fn round_trip(age: &Path, keygen: &Path, arguments: &[&str]) -> String {
        let keys = tempfile::tempdir().unwrap();
        let identity = keys.path().join("identity");
        let made = Command::new(keygen).args(arguments).arg("-o").arg(&identity).output().unwrap();
        assert!(made.status.success());
        let public = String::from_utf8(made.stderr).unwrap().trim().trim_start_matches("Public key: ").to_owned();
        assert!(crate::settings::is_age_recipient(&public), "{public}");

        let folder = tempfile::tempdir().unwrap();
        let database = database(folder.path());
        let backups = folder.path().join("backups");
        fs::create_dir(&backups).unwrap();
        let written = Backup {
            database: &database,
            folder: &backups,
            recipients: std::slice::from_ref(&public),
            age,
            today: date("2026-12-19"),
            log: Log::kept(),
        }
        .run()
        .unwrap();
        let sealed = fs::read(&written).unwrap();
        assert!(sealed.starts_with(b"age-encryption.org/v1"));
        assert!(!sealed.windows(15).any(|w| w == b"SQLite format 3"));

        let plain = Command::new(age).arg("-d").arg("-i").arg(&identity).arg(&written).output().unwrap();
        assert!(plain.status.success());
        let restored = restore(&mut plain.stdout.as_slice(), &database, "roundtrip").unwrap();
        assert_eq!(restored.runs, 1);
        assert!(restored.aside.is_some());
        public
    }
}
