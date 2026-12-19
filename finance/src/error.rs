//! Why a command failed, in words that are safe to log.
//!
//! A failure holds a short code, Redbark's request id if there was one, and a sentence written here. It never holds a
//! response body, a URL, a header or a raw library error: those can carry amounts, names or the key. Redbark's own
//! codes and request ids are kept only if they look like codes and ids, so that a server echoing something odd cannot
//! smuggle it into the journal.

use std::fmt;

pub type Result<T, E = Failure> = std::result::Result<T, E>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The settings, the key file or the folders. The owner fixes these.
    Setup,
    /// Redbark refused the key: 401 or 403. Never retried.
    Auth,
    /// Redbark answered with another error.
    Redbark,
    /// Redbark's answer was not what its documentation describes.
    Shape,
    /// No answer: a timeout, a dropped connection, or retries used up.
    Network,
    /// The run would have gone past the time it has.
    Deadline,
    /// SQLite.
    Database,
    /// Another run holds the lock.
    Busy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub kind: Kind,
    /// Redbark's error code, or one of ours such as `timeout` or `bad_shape`.
    pub code: String,
    pub request_id: Option<String>,
    detail: String,
}

impl Failure {
    pub fn new(kind: Kind, code: &str, detail: impl Into<String>) -> Failure {
        Failure { kind, code: code.into(), request_id: None, detail: detail.into() }
    }

    pub fn setup(detail: impl Into<String>) -> Failure {
        Failure::new(Kind::Setup, "setup", detail)
    }

    pub fn shape(detail: impl Into<String>) -> Failure {
        Failure::new(Kind::Shape, "bad_shape", detail)
    }

    pub fn database(error: rusqlite::Error) -> Failure {
        // SQLite's messages name tables and columns, never values, so they are safe to keep.
        Failure::new(Kind::Database, "database", format!("the database: {error}"))
    }

    /// From Redbark's error body. Only the code and the request id are read from it, and only if they look right.
    pub fn from_redbark(kind: Kind, status: u16, code: Option<&str>, request_id: Option<&str>) -> Failure {
        let code = code.filter(|code| is_code(code)).unwrap_or("unrecognised");
        let request_id = request_id.filter(|id| is_request_id(id)).map(str::to_owned);
        // Not the key's fault: the plan. The owner upgrades it, or takes the brokerage account out of the settings.
        if code == "professional_required" {
            let detail = "Redbark gives a brokerage account's holdings and trades only on its Professional plan. \
                          Upgrade the plan, or take the account out of finance.toml";
            return Failure { kind: Kind::Setup, code: code.into(), request_id, detail: detail.into() };
        }
        let detail = match kind {
            Kind::Auth => format!(
                "Redbark refused the key ({status}). The run stopped without retrying: check the key with `kaylee-finance check`"
            ),
            _ => format!("Redbark answered {status}"),
        };
        Failure { kind, code: code.into(), request_id, detail }
    }

    pub fn exit_code(&self) -> u8 {
        match self.kind {
            // systemd's EX_CONFIG: the owner has to change something first.
            Kind::Setup => 78,
            Kind::Auth => 77,
            Kind::Busy => 75,
            _ => 1,
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} [{}", self.detail, self.code)?;
        if let Some(id) = &self.request_id {
            write!(f, ", request {id}")?;
        }
        f.write_str("]")
    }
}

impl From<rusqlite::Error> for Failure {
    fn from(error: rusqlite::Error) -> Failure {
        Failure::database(error)
    }
}

fn is_code(text: &str) -> bool {
    (1..=64).contains(&text.len())
        && text.bytes().all(|byte| byte.is_ascii_lowercase() || byte == b'_')
        && !looks_like_a_key(text)
}

fn is_request_id(text: &str) -> bool {
    (1..=64).contains(&text.len())
        && text.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        && !looks_like_a_key(text)
}

/// A key is made of the same characters as a request id, so a server that echoed it back could pass it off as one.
fn looks_like_a_key(text: &str) -> bool {
    text.to_ascii_lowercase().contains("rbk_")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odd_codes_and_request_ids_from_redbark_are_not_kept() {
        let echoed = format!("Bearer rbk_{}_canary", "live");
        let failure = Failure::from_redbark(Kind::Auth, 401, Some(&echoed), Some(&echoed));
        assert_eq!(failure.code, "unrecognised");
        assert_eq!(failure.request_id, None);
        assert!(!failure.to_string().contains("canary"));

        let failure = Failure::from_redbark(Kind::Redbark, 429, Some("rate_limit_exceeded"), Some("req_6xB3V3zm"));
        assert_eq!(failure.to_string(), "Redbark answered 429 [rate_limit_exceeded, request req_6xB3V3zm]");
    }
}
