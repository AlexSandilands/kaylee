//! Kaylee Finance: reads the owner's bank accounts from Redbark, and a brokerage account from Redbark or straight from
//! Interactive Brokers, into a local SQLite database, read only.
//!
//! It never moves money: Redbark has no endpoint for that, the key may only hold read scopes (checked on every run),
//! and the client can only send GET to a short list of paths (`src/redbark/client.rs`). IBKR's token can only fetch
//! reports (`src/ibkr/client.rs`). It runs as its own system user, and each key goes to the one unit that uses it.
//! `docs/finance.md` in the repo explains the design.

mod backup;
mod dashboard;
mod db;
mod error;
mod ibkr;
mod log;
mod query;
mod redbark;
mod secret;
mod serve;
mod settings;
mod sync;
#[cfg(test)]
mod tests;
mod text;

use std::{
    fs::File,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

use crate::{
    error::{Failure, Kind, Result},
    log::Log,
    redbark::{Client, Endpoint, Me},
    secret::{FlexToken, Secret},
    settings::{Role, Settings, Source},
    sync::{RunKind, Sync},
};

const USAGE: &str = "\
usage: kaylee-finance check        one request to Redbark: the key works, and holds read scopes only
       kaylee-finance sync         read recent transactions and balances of the accounts in finance.toml
       kaylee-finance sync --reread
                                   read the last 90 days again, and mark what Redbark dropped
       kaylee-finance sync --backfill
                                   read older months, back to as far as Redbark goes
       kaylee-finance sync --holdings
                                   read the holdings and trades of the brokerage accounts (Redbark Professional)
       kaylee-finance sync --ibkr  read the account that finance.toml says to read from Interactive Brokers
       kaylee-finance sync [...] --dry-run
                                   the same, on a copy in memory: the database is not changed
       kaylee-finance run regular|reread|backfill|holdings|check|ibkr
                                   what the units run: kaylee-finance-sync@INSTANCE, and kaylee-finance-ibkr
       kaylee-finance backup       an encrypted copy of the database, to the age keys in finance.toml
       kaylee-finance restore      put back a plain database read from stdin, once it checks out:
                                   age -d -i IDENTITY FILE | kaylee-finance restore
       kaylee-finance serve        answer the owner's questions over /run/kaylee-finance/query.sock, and show
                                   the dashboard on 127.0.0.1:8790, read only
       kaylee-finance settings     check /etc/kaylee/finance.toml, and say what it asks for (no names)
       kaylee-finance settings --facts
                                   the same for kaylee's scripts, as NAME=VALUE lines
       kaylee-finance version";

/// Where the database is when systemd does not say (`StateDirectory=kaylee-finance`).
const STATE: &str = "/var/lib/kaylee-finance";
/// Where the socket goes when systemd does not say (`RuntimeDirectory=kaylee-finance`), and its name.
const RUNTIME: &str = "/run/kaylee-finance";
const SOCKET: &str = "query.sock";

/// The release this was built from, or "dev". `packaging/PKGBUILD` sets it.
pub const VERSION: &str = match option_env!("KAYLEE_VERSION") {
    Some(version) => version,
    None => "dev",
};

fn main() -> ExitCode {
    // /proc/self belongs to the effective user.
    if std::fs::metadata("/proc/self").is_ok_and(|me| me.uid() == 0) {
        eprintln!("kaylee-finance: never runs as root");
        return ExitCode::FAILURE;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let done = match words[..] {
        ["version"] => {
            println!("{VERSION}");
            Ok(())
        }
        ["check"] => check(),
        // The instance of kaylee-finance-sync@.service, the one unit that gets the key.
        ["run", instance] => match instance {
            "regular" => sync(RunKind::Regular, false),
            "reread" => sync(RunKind::Reread, false),
            "backfill" => sync(RunKind::Backfill, false),
            "holdings" => sync(RunKind::Holdings, false),
            "check" => check(),
            // The one unit that gets IBKR's token, and not Redbark's key.
            "ibkr" => sync_ibkr(false),
            _ => return usage(),
        },
        ["backup"] => backup(),
        ["serve"] => serve(),
        ["restore"] => restore(),
        ["settings"] => Settings::load(Path::new(settings::PATH), 0).map(|settings| println!("{}", settings.summary())),
        ["settings", "--facts"] => {
            Settings::load(Path::new(settings::PATH), 0).map(|settings| print!("{}", settings.facts()))
        }
        ["sync", "--ibkr"] => sync_ibkr(false),
        ["sync", "--ibkr", "--dry-run"] | ["sync", "--dry-run", "--ibkr"] => sync_ibkr(true),
        ["sync", ref flags @ ..] => match sync_kind(flags) {
            Some((kind, dry)) => sync(kind, dry),
            None => return usage(),
        },
        _ => return usage(),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            eprintln!("kaylee-finance: {failure}");
            ExitCode::from(failure.exit_code())
        }
    }
}

fn usage() -> ExitCode {
    eprintln!("{USAGE}");
    ExitCode::from(2)
}

fn sync_kind(flags: &[&str]) -> Option<(RunKind, bool)> {
    let dry = flags.contains(&"--dry-run");
    let rest: Vec<&str> = flags.iter().copied().filter(|flag| *flag != "--dry-run").collect();
    let kind = match rest[..] {
        [] => RunKind::Regular,
        ["--reread"] => RunKind::Reread,
        ["--backfill"] => RunKind::Backfill,
        ["--holdings"] => RunKind::Holdings,
        _ => return None,
    };
    Some((kind, dry))
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().build().expect("the async runtime starts")
}

/// The folder systemd decrypts a unit's key into, for that unit only.
fn credentials() -> Result<PathBuf> {
    std::env::var_os("CREDENTIALS_DIRECTORY").map(PathBuf::from).ok_or_else(|| {
        Failure::setup(
            "no key here: the kaylee-finance-sync and kaylee-finance-ibkr services alone get theirs \
             (LoadCredentialEncrypted)",
        )
    })
}

fn state() -> PathBuf {
    std::env::var_os("STATE_DIRECTORY")
        .map(PathBuf::from)
        // systemd may list several, separated by colons; the first is ours.
        .and_then(|dirs| dirs.to_str().and_then(|dirs| dirs.split(':').next()).map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from(STATE))
}

/// `check`: one `GET /v2/me`. Says the plan, the scopes and the time zone, and warns about the key's expiry.
fn check() -> Result<()> {
    let settings = Settings::load(Path::new(settings::PATH), 0)?;
    let key = Secret::from_credentials(&credentials()?)?;
    let log = Log::to_stderr();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10 * 60);
    let me = runtime().block_on(async {
        let mut client = Client::new(&key, deadline, log.clone())?;
        Me::read(&client.get(Endpoint::Me).await?)
    })?;
    println!("Redbark answered. Plan: {}", me.plan.as_deref().unwrap_or("not given"));
    println!("Scopes of the key: {}", me.scopes.join(", "));
    println!("Time zone: {}", me.timezone.as_deref().unwrap_or("not given"));
    if me.api_version.as_deref().is_some_and(|version| version != redbark::client::VERSION) {
        println!("Redbark's current version is newer than the {} this release asks for", redbark::client::VERSION);
    }
    let zone = jiff::tz::TimeZone::get(sync::HOME_ZONE).unwrap_or(jiff::tz::TimeZone::UTC);
    let today = jiff::Timestamp::now().to_zoned_datetime(zone).date();
    if let Some(warning) = sync::key_warning(&settings, today) {
        println!("Warning: {warning}");
    }
    me.check_scopes()?;
    println!("The key is fine: it can read, and do nothing else.");
    Ok(())
}

/// `sync`: one run, under a lock so that two never overlap.
fn sync(kind: RunKind, dry: bool) -> Result<()> {
    let settings = Settings::load(Path::new(settings::PATH), 0)?;
    // The holdings timer runs every day; without a brokerage account it has nothing to ask Redbark.
    if kind == RunKind::Holdings
        && !settings.accounts.iter().any(|account| account.role == Role::Brokerage && account.source == Source::Redbark)
    {
        println!("finance.toml has no brokerage [[account]] to read from Redbark, so there are no holdings to read.");
        return Ok(());
    }
    let key = Secret::from_credentials(&credentials()?)?;
    let (conn, _lock) = database(dry)?;
    // A regular run must end before the next timer, two hours on. The backfill can take its time.
    let budget = if kind == RunKind::Backfill { 6 * 3600 } else { 100 * 60 };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(budget);
    let log = Log::to_stderr();
    let report = runtime().block_on(async {
        let mut client = Client::new(&key, deadline, log.clone())?;
        let mut run = Sync { conn: &conn, client: &mut client, settings: &settings, now: jiff::Timestamp::now(), log };
        run.run(kind).await
    })?;
    say_if_dry(dry, &report);
    if report.outcome == "partial" {
        return Err(Failure::new(
            Kind::Redbark,
            "partial",
            "some accounts are unavailable in Redbark and were skipped",
        ));
    }
    Ok(())
}

/// `sync --ibkr`: one run, under the same lock. A report that IBKR is still making is waited for, up to half an hour.
fn sync_ibkr(dry: bool) -> Result<()> {
    let settings = Settings::load(Path::new(settings::PATH), 0)?;
    if settings.ibkr_account().is_none() {
        println!("No [[account]] in finance.toml has source = \"ibkr\", so there is nothing to read from IBKR.");
        return Ok(());
    }
    let token = FlexToken::from_credentials(&credentials()?)?;
    let (conn, _lock) = database(dry)?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30 * 60);
    let log = Log::to_stderr();
    let report = runtime().block_on(async {
        let mut client = ibkr::client::Client::new(token, deadline, log.clone())?;
        let now = jiff::Timestamp::now();
        ibkr::sync::FlexSync { conn: &conn, client: &mut client, settings: &settings, now, log }.run().await
    })?;
    say_if_dry(dry, &report);
    Ok(())
}

/// The database and the lock that a run holds until it ends, or a copy in memory for a dry run.
fn database(dry: bool) -> Result<(rusqlite::Connection, Option<File>)> {
    let state = state();
    let path = state.join("finance.db");
    if dry {
        return Ok((db::copy_in_memory(&path)?, None));
    }
    let lock = lock(&state)?;
    Ok((db::open(&path)?, Some(lock)))
}

fn say_if_dry(dry: bool, report: &sync::Report) {
    if dry {
        println!("Dry run: nothing was written. It would have saved {:?}", report.counts);
    }
}

/// `backup`: tonight's encrypted copy, in `backups/` beside the database. No key, no network.
fn backup() -> Result<()> {
    let settings = Settings::load(Path::new(settings::PATH), 0)?;
    let state = state();
    let zone = jiff::tz::TimeZone::get(sync::HOME_ZONE).unwrap_or(jiff::tz::TimeZone::UTC);
    backup::Backup {
        database: &state.join("finance.db"),
        folder: &state.join("backups"),
        recipients: &settings.backup.recipients,
        age: Path::new(backup::AGE),
        today: jiff::Timestamp::now().to_zoned_datetime(zone).date(),
        log: Log::to_stderr(),
    }
    .run()
    .map(drop)
}

/// `restore`: the owner pipes a decrypted backup in. Holds the sync's lock, so no sync writes meanwhile.
fn restore() -> Result<()> {
    let state = state();
    let _lock = lock(&state)?;
    let stamp = jiff::Timestamp::now().strftime("%Y%m%dT%H%M%SZ").to_string();
    let restored = backup::restore(&mut std::io::stdin().lock(), &state.join("finance.db"), &stamp)?;
    println!(
        "Restored: version {}, {} posted transactions, {} sync runs.",
        restored.version, restored.transactions, restored.runs
    );
    match restored.aside {
        Some(aside) => println!("The database that was in use is now {}", aside.display()),
        None => println!("There was no database before."),
    }
    Ok(())
}

/// `serve`: the read service, until it is stopped. No key, and nothing it does writes the database.
fn serve() -> Result<()> {
    let settings = Settings::load(Path::new(settings::PATH), 0)?;
    if settings.serve.owner_uid.is_none() {
        return Err(Failure::setup("set [serve] owner_uid in finance.toml to your user's number (id -u)"));
    }
    let state = state();
    let folder = std::env::var_os("RUNTIME_DIRECTORY")
        .and_then(|dirs| dirs.to_str().and_then(|dirs| dirs.split(':').next()).map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from(RUNTIME));
    let service = std::sync::Arc::new(serve::Serve {
        database: state.join("finance.db"),
        backups: state.join("backups"),
        settings: PathBuf::from(settings::PATH),
        settings_owner: 0,
        log: Log::to_stderr(),
    });
    runtime().block_on(async {
        let listener = serve::bind(&folder.join(SOCKET))?;
        eprintln!("answering on {}", folder.join(SOCKET).display());
        // The tools matter more than the dashboard: without its port, the socket still answers.
        match dashboard::bind().await {
            Ok(web) => {
                eprintln!("the dashboard is on 127.0.0.1:{}", dashboard::PORT);
                tokio::spawn(dashboard::run(service.clone(), web));
            }
            Err(failure) => eprintln!("the dashboard is off: {failure}"),
        }
        service.run(listener).await
    })
}

/// `sync.lock` in the state folder, held until the run ends.
fn lock(state: &Path) -> Result<File> {
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(state.join("sync.lock"))
        .map_err(|_| Failure::setup(format!("{} cannot be written", state.display())))?;
    file.try_lock().map_err(|_| Failure::new(Kind::Busy, "busy", "another sync is running"))?;
    Ok(file)
}
