//! The Redbark key, which must never reach a log, an error, the database or a panic message.
//!
//! systemd decrypts it into `$CREDENTIALS_DIRECTORY/redbark-api-key` for `kaylee-finance-sync` only. Nothing here
//! prints it, and `Debug` says only that it is hidden. There is no `Display`, so it cannot be formatted by mistake.

use std::{fmt, path::Path};

use reqwest::header::HeaderValue;

use crate::error::{Failure, Result};

/// The name of the credential in the unit's `LoadCredentialEncrypted=`.
pub const CREDENTIAL: &str = "redbark-api-key";

pub struct Secret(String);

impl Secret {
    /// The key in the folder systemd gives the unit. Its text is never part of a refusal.
    pub fn from_credentials(folder: &Path) -> Result<Secret> {
        let path = folder.join(CREDENTIAL);
        let text = std::fs::read_to_string(&path)
            .map_err(|_| Failure::setup(format!("the Redbark key cannot be read from {}", path.display())))?;
        Secret::new(text.trim_end_matches(['\n', '\r']))
    }

    /// A key must look like one, so that a wrong file fails here and not as a header.
    pub fn new(text: &str) -> Result<Secret> {
        let looks_right = text.starts_with("rbk_")
            && (8..=256).contains(&text.len())
            && text.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
        if !looks_right {
            return Err(Failure::setup("the Redbark key file does not hold a Redbark key (rbk_ and letters)"));
        }
        Ok(Secret(text.to_owned()))
    }

    /// The `Authorization` header, marked sensitive so that reqwest leaves it out of its own `Debug`.
    pub fn bearer(&self) -> HeaderValue {
        let mut value = HeaderValue::from_str(&format!("Bearer {}", self.0)).expect("checked in Secret::new");
        value.set_sensitive(true);
        value
    }

    #[cfg(test)]
    pub fn expose_for_tests(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(hidden)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_never_shows_in_debug_or_in_the_header_debug() {
        let key = format!("rbk_{}_canary0123456789", "live");
        let secret = Secret::new(&key).unwrap();
        assert_eq!(format!("{secret:?}"), "Secret(hidden)");
        assert!(!format!("{:?}", secret.bearer()).contains("canary"));
        assert_eq!(secret.bearer().to_str().unwrap(), format!("Bearer {key}"));
    }

    #[test]
    fn a_file_that_is_not_a_key_is_refused_without_its_text() {
        for text in ["", "hunter2", "rbk_has space", "rbk_new\nline", "Bearer rbk_x"] {
            let why = Secret::new(text).unwrap_err().to_string();
            assert!(why.contains("does not hold a Redbark key"), "{why}");
            assert!(text.is_empty() || !why.contains(text), "{why}");
        }
    }

    #[test]
    fn the_credential_file_may_end_in_a_newline() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join(CREDENTIAL), "rbk_test0123456789\n").unwrap();
        let secret = Secret::from_credentials(folder.path()).unwrap();
        assert_eq!(secret.expose_for_tests(), "rbk_test0123456789");
    }
}
