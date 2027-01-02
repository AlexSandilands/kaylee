//! Settings, from environment variables. `example.env` describes each one.

use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    str::FromStr,
};

use axum::http::Uri;

use crate::{Refusal, Result, refuse};

/// Claude is given this path, and the public address must end in it.
pub const MCP_PATH: &str = "/mcp";

pub struct Config {
    pub port: u16,
    /// What Claude connects to, exactly as typed there: sign-in tokens are bound to this text.
    pub public_url: String,
    /// The `host` or `host:port` part of `public_url`.
    pub public_host: String,
    /// `https://` and the AuthKit domain.
    pub issuer: String,
    /// The owner's WorkOS user id. Nobody else gets in.
    pub owner: String,
    pub limits: Limits,
    pub home: PathBuf,
    pub t3_url: String,
    pub model: String,
    /// None until the owner has set mail up. The server runs without it.
    pub mail: Option<MailConfig>,
    /// Kaylee Finance's read service, once the owner has set it up: the socket it answers on.
    pub finance: Option<PathBuf>,
    /// The folder of a restic repository that backups arrive in, if the owner wants to hear when they stop.
    pub backup: Option<PathBuf>,
}

/// The most that callers can have done in any hour.
#[derive(Debug, PartialEq)]
pub struct Limits {
    /// Agents started: new threads, scratch ones too.
    pub starts: usize,
    /// Messages to threads.
    pub messages: usize,
    /// Messages marked, starred, labelled or moved.
    pub mail_changes: usize,
}

#[derive(Clone)]
pub struct MailConfig {
    pub port: u16,
    pub username: String,
    pub password: String,
    /// The certificate exported from Proton's mail app, the only one that is trusted.
    pub certificate: PathBuf,
}

impl Config {
    pub fn load(get: impl Fn(&str) -> Option<String>) -> Result<Config> {
        let set = |name: &str| get(name).map(|value| value.trim().to_owned()).filter(|value| !value.is_empty());
        let home = match set("HOME") {
            Some(home) => PathBuf::from(home),
            None => return refuse("HOME is not set"),
        };

        let public_url = set("KAYLEE_PUBLIC_URL").unwrap_or_default();
        let public_host = match https_host(&public_url, MCP_PATH) {
            Some(host) => host,
            None => return refuse("set KAYLEE_PUBLIC_URL to https://<machine>.<tailnet>.ts.net/mcp"),
        };
        let issuer = set("KAYLEE_AUTHKIT_URL").unwrap_or_default();
        if https_host(&issuer, "").is_none() {
            return refuse("set KAYLEE_AUTHKIT_URL to https://<name>.authkit.app, without a slash at the end");
        }
        let owner = set("KAYLEE_OWNER_ID").unwrap_or_default();
        let id = owner.strip_prefix("user_").unwrap_or_default();
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
            return refuse("set KAYLEE_OWNER_ID to your WorkOS user id, which starts with user_");
        }
        let t3_url = t3_url(&get)?;

        let mail = match set("KAYLEE_MAIL_USERNAME") {
            Some(_) => Some(MailConfig::load(&get)?),
            None if set("KAYLEE_MAIL_PASSWORD_FILE").or(set("KAYLEE_MAIL_CERT_FILE")).is_some() => {
                return refuse("mail needs KAYLEE_MAIL_USERNAME too");
            }
            None => None,
        };

        let finance = match set("KAYLEE_FINANCE_SOCKET").map(PathBuf::from) {
            Some(path) if !path.is_absolute() => return refuse("KAYLEE_FINANCE_SOCKET must be a full path"),
            socket => socket,
        };
        // Whether the folder is there is not checked here: the tool reports that, and the rest still works.
        let backup = match set("KAYLEE_BACKUP_FOLDER").map(PathBuf::from) {
            Some(path) if !path.is_absolute() => return refuse("KAYLEE_BACKUP_FOLDER must be a full path"),
            folder => folder,
        };

        let per_hour = |name: &str, default| number(set(name), default, name);
        let limits = Limits {
            starts: per_hour("KAYLEE_STARTS_PER_HOUR", 30)?,
            messages: per_hour("KAYLEE_MESSAGES_PER_HOUR", 60)?,
            mail_changes: per_hour("KAYLEE_MAIL_CHANGES_PER_HOUR", 200)?,
        };

        Ok(Config {
            port: number(set("KAYLEE_PORT"), 8765, "KAYLEE_PORT")?,
            public_url,
            public_host,
            issuer,
            owner,
            limits,
            t3_url,
            model: set("KAYLEE_T3_MODEL").unwrap_or("claude-opus-5-5".into()),
            home,
            mail,
            finance,
            backup,
        })
    }
}

impl MailConfig {
    pub fn load(get: impl Fn(&str) -> Option<String>) -> Result<MailConfig> {
        let need = |name: &str| match get(name).map(|value| value.trim().to_owned()) {
            Some(value) if !value.is_empty() => Ok(value),
            _ => refuse(format!("mail needs {name}")),
        };
        let certificate = PathBuf::from(need("KAYLEE_MAIL_CERT_FILE")?);
        if !certificate.is_file() {
            return refuse("KAYLEE_MAIL_CERT_FILE does not exist");
        }
        Ok(MailConfig {
            port: 1143, // what Proton's mail app uses
            username: need("KAYLEE_MAIL_USERNAME")?,
            password: read_secret(Path::new(&need("KAYLEE_MAIL_PASSWORD_FILE")?), "KAYLEE_MAIL_PASSWORD_FILE")?,
            certificate,
        })
    }
}

/// T3's MCP server. Kaylee's sign-in goes there with every call, so only this machine will do.
pub fn t3_url(get: impl Fn(&str) -> Option<String>) -> Result<String> {
    let url = get("KAYLEE_T3_URL").map(|value| value.trim().to_owned()).filter(|value| !value.is_empty());
    let url = url.unwrap_or("http://127.0.0.1:3773/mcp".into());
    let port = url.strip_prefix("http://127.0.0.1:").and_then(|rest| rest.strip_suffix(MCP_PATH));
    // Digits only, so nothing else fits in: `http://127.0.0.1:1@elsewhere/mcp` goes elsewhere.
    match port {
        Some(port) if port.chars().all(|c| c.is_ascii_digit()) && port.parse::<u16>().is_ok() => Ok(url),
        _ => refuse("KAYLEE_T3_URL must be http://127.0.0.1:<port>/mcp"),
    }
}

/// The host of `https://host/path`, if the address is exactly that.
fn https_host(url: &str, path: &str) -> Option<String> {
    let host = url.strip_prefix("https://")?.strip_suffix(path)?;
    let plain = !host.contains(['/', '?', '#', '@', '<']) && host.contains('.') && host.to_lowercase() == host;
    (plain && Uri::from_str(url).is_ok()).then(|| host.to_owned())
}

fn number<T: FromStr>(value: Option<String>, default: T, name: &str) -> Result<T> {
    match value {
        None => Ok(default),
        Some(text) => text.parse().map_err(|_| Refusal(format!("{name} must be a whole number in range"))),
    }
}

/// `what` names the file for the owner.
pub fn read_secret(path: &Path, what: &str) -> Result<String> {
    match fs::metadata(path) {
        Ok(meta) if meta.mode() & 0o077 != 0 => {
            return refuse(format!("{what} can be read by others; run chmod 600 on it"));
        }
        Ok(_) => {}
        Err(_) => return refuse(format!("{what} does not exist")),
    }
    match fs::read_to_string(path).map(|text| text.trim().to_owned()) {
        Ok(secret) if !secret.is_empty() => Ok(secret),
        _ => refuse(format!("{what} is empty or unreadable")),
    }
}
