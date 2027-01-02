//! `kaylee t3-login` without a browser: T3's own command on the host makes a pairing code, and that approves the
//! sign-in. It gives full access to T3, so only `cli.rs` calls this, and no tool may ever reach it.
//!
//! The code, and all that the command prints, stay in here: never in a refusal, a log or an argument.

use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use serde_json::Value;
use tokio::{process::Command, time::timeout};

use super::login::{Login, SignIn};
use crate::{Refusal, Result, refuse};

/// The command takes well under a second. One that hangs must not keep the owner from the browser.
pub const PATIENCE: Duration = Duration::from_secs(15);

/// The `t3` command, looked for as `kaylee setup` does: in `~/.local/bin`, then in `path`, which is `PATH`.
pub fn find(home: &Path, path: &str) -> Option<PathBuf> {
    let folders = std::iter::once(home.join(".local/bin")).chain(std::env::split_paths(path));
    folders
        .map(|folder| folder.join("t3"))
        .find(|file| file.metadata().is_ok_and(|about| about.is_file() && about.permissions().mode() & 0o111 != 0))
}

/// Signs Kaylee in with the command `t3`, and saves that in `file`. If that does not work, `ask` gets the reason and
/// the link for the owner's browser, and returns the address that the browser ends up at.
pub async fn sign_in(
    url: &str,
    file: &Path,
    t3: Option<&Path>,
    patience: Duration,
    ask: impl FnOnce(&Refusal, &str) -> Result<String>,
) -> Result<SignIn> {
    let login = Login::begin(url).await?;
    match approved(&login, t3, patience).await {
        Ok(new) => {
            login.keep(&new, file).await?;
            Ok(new)
        }
        Err(why) => {
            // A new one, as T3 may have given something for the first. This also fails if T3 is gone by now.
            let login = Login::begin(url).await?;
            let address = ask(&why, &login.link)?;
            login.finish(&address, file).await
        }
    }
}

async fn approved(login: &Login, t3: Option<&Path>, patience: Duration) -> Result<SignIn> {
    let Some(t3) = t3 else {
        return refuse("the t3 command was not found");
    };
    let address = login.approve(&code(t3, patience).await?).await?;
    // Its own reasons are for the owner who used the browser.
    login.redeem(&address).await.or_else(|_| refuse("T3 took the pairing code, but gave no sign-in with Full access"))
}

/// A pairing code that is good for a minute. It names no scopes: T3's default has all that Full access needs, which
/// grew before and may again.
async fn code(t3: &Path, patience: Duration) -> Result<String> {
    let mut command = Command::new(t3);
    command.args(["auth", "pairing", "create", "--ttl", "1m", "--label", "Kaylee", "--json"]);
    command.stdin(Stdio::null()).kill_on_drop(true);
    let output = match timeout(patience, command.output()).await {
        Ok(Ok(output)) => output,
        Ok(Err(error)) => return refuse(format!("the t3 command did not start: {}", error.kind())),
        Err(_) => return refuse("the t3 command did not finish in time"),
    };
    if !output.status.success() {
        return refuse("the t3 command could not make a pairing code");
    }
    let answer = serde_json::from_slice::<Value>(&output.stdout).unwrap_or_default();
    match answer["credential"].as_str() {
        Some(code) if !code.is_empty() => Ok(code.into()),
        _ => refuse("the t3 command gave no pairing code that Kaylee can read; it may be another version"),
    }
}
