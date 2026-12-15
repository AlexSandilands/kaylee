//! The one error type of the server. Every refusal is a sentence for the caller, and the crate root re-exports
//! it, so the rest of the code writes `crate::Result` and `crate::refuse`.

use std::fmt;

/// A sentence for the caller. It never holds mail, prompts or secrets.
#[derive(Debug, PartialEq)]
pub struct Refusal(pub String);

pub type Result<T, E = Refusal> = std::result::Result<T, E>;

pub fn refuse<T>(why: impl Into<String>) -> Result<T> {
    Err(Refusal(why.into()))
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
