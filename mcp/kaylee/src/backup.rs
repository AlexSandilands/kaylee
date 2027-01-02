//! When the newest backup arrived in a restic repository on the host, for `kaylee_backup_status` and `kaylee check`.
//!
//! Each backup adds one file to the repository's `snapshots` folder, so that file's time is when it arrived. Only those
//! times are read: no file is opened, so this needs neither restic nor the password. It never changes anything, and
//! an answer never has the path, a file's name or the system's own error text.
//!
//! The time of the folder itself is no use: removing old snapshots changes that too, but not the files that stay.

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::SystemTime,
};

use chrono::{DateTime, Local, SecondsFormat, TimeDelta};
use serde::Serialize;

/// Enough for a nightly backup that runs late, and too little for a second night without one.
const LATE_AFTER: TimeDelta = TimeDelta::hours(36);
/// A time this far ahead is still taken as now, as clocks differ a little.
const AHEAD: TimeDelta = TimeDelta::minutes(5);

#[derive(Clone)]
pub struct Backup {
    snapshots: PathBuf,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Status {
    pub ok: bool,
    /// What the owner should hear, in words, so that a scheduled task can just pass it on.
    pub problems: Vec<String>,
    /// Also true if nothing could be found out: no news must not look like good news.
    pub late: bool,
    pub newest_backup_at: Option<String>,
    /// Whole hours, rounded down.
    pub hours_ago: Option<i64>,
}

impl Backup {
    /// `repository` is the folder that restic calls the repository.
    pub fn new(repository: &Path) -> Backup {
        Backup { snapshots: repository.join("snapshots") }
    }

    pub fn status(&self, now: SystemTime) -> Status {
        let newest = match newest(&self.snapshots) {
            Ok(Some(newest)) => DateTime::<Local>::from(newest),
            Ok(None) => return Status::new(Some("there are no backups in the backup folder".into()), None, None),
            Err(_) => return Status::new(Some("the backup folder cannot be read on the host".into()), None, None),
        };
        let age = DateTime::<Local>::from(now) - newest;
        let at = Some(newest.to_rfc3339_opts(SecondsFormat::Secs, false));
        if age < -AHEAD {
            let why = "the newest backup has a time in the future, so its age is not known";
            return Status::new(Some(why.into()), at, None);
        }
        let hours = age.num_hours().max(0);
        let late = age > LATE_AFTER;
        let why = format!(
            "the newest backup is more than {} hours old: it arrived {hours} hours ago",
            LATE_AFTER.num_hours()
        );
        Status::new(late.then_some(why), at, Some(hours))
    }
}

impl Status {
    fn new(problem: Option<String>, newest_backup_at: Option<String>, hours_ago: Option<i64>) -> Status {
        let late = problem.is_some();
        Status { ok: !late, problems: problem.into_iter().collect(), late, newest_backup_at, hours_ago }
    }

    /// One line, for `kaylee check`.
    pub fn summary(&self) -> String {
        match self.hours_ago {
            Some(hours) if self.ok => format!("the newest arrived {hours} hours ago"),
            _ => self.problems.join("; "),
        }
    }
}

/// The latest time of any snapshot file. None if there is no snapshot.
fn newest(snapshots: &Path) -> io::Result<Option<SystemTime>> {
    let mut newest = None;
    for entry in fs::read_dir(snapshots)? {
        let entry = entry?;
        if !entry.file_name().to_str().is_some_and(is_snapshot) {
            continue;
        }
        // Does not follow links. A snapshot can go while this runs, as the other machine removes old ones.
        let file = match entry.metadata() {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            file => file?,
        };
        if file.is_file() {
            newest = newest.max(Some(file.modified()?));
        }
    }
    Ok(newest)
}

/// restic names a snapshot's file by its SHA-256. A half-written upload has a longer name.
fn is_snapshot(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
mod tests {
    use std::{fs::File, os::unix::fs::PermissionsExt, time::Duration};

    use tempfile::TempDir;

    use super::*;

    const HOUR: u64 = 3600;

    /// A repository with its `snapshots` folder, and the time that the test takes as now.
    struct Repository {
        temp: TempDir,
        now: SystemTime,
    }

    impl Repository {
        fn new() -> Repository {
            let temp = tempfile::tempdir().unwrap();
            fs::create_dir(temp.path().join("snapshots")).unwrap();
            Repository { temp, now: SystemTime::now() }
        }

        fn add(&self, name: &str, seconds_ago: u64) -> PathBuf {
            let path = self.temp.path().join("snapshots").join(name);
            File::create(&path).unwrap().set_modified(self.now - Duration::from_secs(seconds_ago)).unwrap();
            path
        }

        /// The answer, which must be late exactly if it names a problem, and never say where it looked.
        fn status(&self) -> Status {
            let status = Backup::new(self.temp.path()).status(self.now);
            assert_eq!((status.ok, status.problems.len()), (!status.late, usize::from(status.late)), "{status:?}");
            let text = serde_json::to_string(&status).unwrap() + &status.summary();
            for secret in [self.temp.path().to_str().unwrap(), "snapshots", &snapshot('a'), "os error"] {
                assert!(!text.contains(secret), "{text}");
            }
            status
        }
    }

    fn snapshot(digit: char) -> String {
        digit.to_string().repeat(64)
    }

    #[test]
    fn the_newest_backup_counts_and_is_late_after_36_hours() {
        for (seconds_ago, hours, late) in [
            (0, 0, false),
            (HOUR - 1, 0, false),
            (36 * HOUR - 1, 35, false),
            (36 * HOUR, 36, false),
            (36 * HOUR + 1, 36, true),
            (50 * HOUR, 50, true),
        ] {
            let repository = Repository::new();
            repository.add(&snapshot('b'), 90 * HOUR);
            repository.add(&snapshot('a'), seconds_ago);
            repository.add(&snapshot('c'), 70 * HOUR);
            let status = repository.status();
            assert_eq!((status.hours_ago, status.late), (Some(hours), late), "{seconds_ago}");
            let at = DateTime::parse_from_rfc3339(status.newest_backup_at.as_deref().unwrap()).unwrap();
            let expected = DateTime::<Local>::from(repository.now - Duration::from_secs(seconds_ago));
            assert_eq!(at.timestamp(), expected.timestamp());
            assert!(!late || status.problems[0].contains(&format!("{hours} hours ago")), "{status:?}");
        }
    }

    /// Removing old snapshots changes the time of the folder, but not when the last one arrived.
    #[test]
    fn removing_old_backups_does_not_make_the_rest_look_new() {
        let repository = Repository::new();
        repository.add(&snapshot('a'), 40 * HOUR);
        fs::remove_file(repository.add(&snapshot('b'), 800 * HOUR)).unwrap();
        let folder = fs::metadata(repository.temp.path().join("snapshots")).unwrap().modified().unwrap();
        assert!(folder > repository.now - Duration::from_secs(HOUR));
        assert_eq!((repository.status().hours_ago, repository.status().late), (Some(40), true));
    }

    #[test]
    fn only_whole_snapshot_files_count() {
        let repository = Repository::new();
        let old = repository.add(&snapshot('a'), 40 * HOUR);
        let new = repository.temp.path().join("new");
        File::create(&new).unwrap();
        let snapshots = repository.temp.path().join("snapshots");
        std::os::unix::fs::symlink(&new, snapshots.join(snapshot('b'))).unwrap();
        fs::create_dir(snapshots.join(snapshot('c'))).unwrap();
        let partial = format!("{}-restic-temp-1234", snapshot('d'));
        for stray in [partial.as_str(), &snapshot('A'), &snapshot('g'), &snapshot('e')[1..], ".nfs0001"] {
            repository.add(stray, 0);
        }
        assert_eq!((repository.status().hours_ago, repository.status().late), (Some(40), true));

        fs::remove_file(old).unwrap();
        assert!(repository.status().problems[0].contains("no backups"));
    }

    #[test]
    fn no_news_is_late() {
        let repository = Repository::new();
        let empty = repository.status();
        assert!(empty.late && empty.problems[0].contains("no backups"), "{empty:?}");
        assert_eq!((empty.newest_backup_at, empty.hours_ago), (None, None));

        let snapshots = repository.temp.path().join("snapshots");
        fs::set_permissions(&snapshots, fs::Permissions::from_mode(0o000)).unwrap();
        // Root can read it all the same.
        if fs::read_dir(&snapshots).is_err() {
            assert!(repository.status().problems[0].contains("cannot be read"));
        }
        fs::set_permissions(&snapshots, fs::Permissions::from_mode(0o700)).unwrap();

        fs::remove_dir(&snapshots).unwrap();
        let missing = repository.status();
        assert!(missing.late && missing.problems[0].contains("cannot be read"), "{missing:?}");
        assert_eq!((missing.newest_backup_at, missing.hours_ago), (None, None));
    }

    #[test]
    fn a_time_in_the_future_is_a_problem_unless_clocks_just_differ() {
        for (minutes_ahead, late) in [(4, false), (6, true), (60 * 24, true)] {
            let mut repository = Repository::new();
            repository.add(&snapshot('a'), 0);
            repository.now -= Duration::from_secs(minutes_ahead * 60);
            let status = repository.status();
            assert_eq!((status.late, status.hours_ago), (late, (!late).then_some(0)), "{minutes_ahead}");
            assert!(status.newest_backup_at.is_some());
            assert!(!late || status.problems[0].contains("in the future"), "{status:?}");
        }
    }
}
