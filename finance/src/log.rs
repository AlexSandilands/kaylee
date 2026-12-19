//! What a run writes to the journal: counts, durations and error codes. Never amounts, descriptions, account names or
//! the key. Every line goes through here, so that the leak test can read what was written.

use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
pub struct Log {
    /// The tests keep every line here as well.
    kept: Option<Arc<Mutex<Vec<String>>>>,
}

impl Log {
    pub fn to_stderr() -> Log {
        Log { kept: None }
    }

    pub fn line(&self, line: impl Into<String>) {
        let line = line.into();
        eprintln!("{line}");
        if let Some(kept) = &self.kept {
            kept.lock().unwrap().push(line);
        }
    }

    #[cfg(test)]
    pub fn kept() -> Log {
        Log { kept: Some(Arc::default()) }
    }

    #[cfg(test)]
    pub fn lines(&self) -> Vec<String> {
        self.kept.as_ref().map(|kept| kept.lock().unwrap().clone()).unwrap_or_default()
    }
}
