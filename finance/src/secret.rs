//! The Redbark key and the IBKR token, which must never reach a log, an error, the database or a panic message.
//!
//! systemd decrypts each into `$CREDENTIALS_DIRECTORY` for one unit only: `redbark-api-key` for `kaylee-finance-sync`,
//! and `ibkr-flex-token` for `kaylee-finance-ibkr`. Nothing here prints them, and `Debug` says only that they are
//! hidden. There is no `Display`, so neither can be formatted by mistake.

use std::{fmt, path::Path};

use reqwest::header::HeaderValue;

use crate::error::{Failure, Result};

/// The names of the credentials in the units' `LoadCredentialEncrypted=`.
pub const CREDENTIAL: &str = "redbark-api-key";
pub const FLEX_CREDENTIAL: &str = "ibkr-flex-token";

pub struct Secret(String);

impl Secret {
    /// The key in the folder systemd gives the unit. Its text is never part of a refusal.
    pub fn from_credentials(folder: &Path) -> Result<Secret> {
        Secret::new(&credential(folder, CREDENTIAL, "Redbark key")?)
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

/// The token of IBKR's Flex Web Service, which can only fetch the reports the owner defined there.
pub struct FlexToken(String);

impl FlexToken {
    pub fn from_credentials(folder: &Path) -> Result<FlexToken> {
        FlexToken::new(&credential(folder, FLEX_CREDENTIAL, "IBKR token")?)
    }

    /// IBKR's tokens are long numbers. Letters pass too, but nothing that could change the URL it goes in.
    pub fn new(text: &str) -> Result<FlexToken> {
        if !(8..=128).contains(&text.len()) || !text.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            return Err(Failure::setup("the IBKR token file does not hold a Flex Web Service token (a long number)"));
        }
        Ok(FlexToken(text.to_owned()))
    }

    /// Whether a text has the token in it, so that nothing keeps such a text.
    pub fn is_in(&self, text: &str) -> bool {
        text.contains(&self.0)
    }

    /// For the one place that builds IBKR's URL.
    pub fn text(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for FlexToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("FlexToken(hidden)")
    }
}

fn credential(folder: &Path, name: &str, what: &str) -> Result<String> {
    let path = folder.join(name);
    let text = std::fs::read_to_string(&path)
        .map_err(|_| Failure::setup(format!("the {what} cannot be read from {}", path.display())))?;
    Ok(text.trim_end_matches(['\n', '\r']).to_owned())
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
    fn a_file_that_is_not_a_flex_token_is_refused_without_its_text() {
        for text in ["", "1234567", "12345678&q=1", "12345678 9", "12345678\n9"] {
            let why = FlexToken::new(text).unwrap_err().to_string();
            assert!(why.contains("does not hold a Flex Web Service token"), "{why}");
            assert!(text.is_empty() || !why.contains(text), "{why}");
        }
        assert_eq!(format!("{:?}", FlexToken::new("123456789012").unwrap()), "FlexToken(hidden)");
    }

    #[test]
    fn the_credential_file_may_end_in_a_newline() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join(CREDENTIAL), "rbk_test0123456789\n").unwrap();
        let secret = Secret::from_credentials(folder.path()).unwrap();
        assert_eq!(secret.expose_for_tests(), "rbk_test0123456789");
    }
}
