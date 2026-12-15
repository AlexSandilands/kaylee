//! Limits on what callers can have done in any hour, so that a caller who goes wrong cannot start agents
//! without end. The settings are in `config::Limits`.

use std::{
    collections::VecDeque,
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant},
};

use crate::{Result, refuse};

const HOUR: Duration = Duration::from_secs(3600);

/// At most this many in any hour. Counted in memory, so a restart clears it.
pub(crate) struct Limit {
    per_hour: usize,
    what: &'static str,
    /// The environment variable that changes `per_hour`.
    setting: &'static str,
    used: Mutex<VecDeque<Instant>>,
}

impl Limit {
    pub(crate) fn new(per_hour: usize, what: &'static str, setting: &'static str) -> Self {
        Limit { per_hour, what, setting, used: Mutex::default() }
    }


    pub(crate) fn take(&self) -> Result<()> {
        self.take_at(Instant::now())
    }

    pub(crate) fn check(&self) -> Result<()> {
        self.check_at(Instant::now())
    }

    /// Counts one more, if there is room for it.
    pub(crate) fn take_at(&self, now: Instant) -> Result<()> {
        self.room_at(now)?.push_back(now);
        Ok(())
    }

    /// Whether there is room for one more, without counting it.
    pub(crate) fn check_at(&self, now: Instant) -> Result<()> {
        self.room_at(now).map(drop)
    }

    /// What the last hour counted, still locked, if there is room for one more.
    fn room_at(&self, now: Instant) -> Result<MutexGuard<'_, VecDeque<Instant>>> {
        let mut used = self.used.lock().expect("nothing panics while holding this");
        used.retain(|&at| now.duration_since(at) < HOUR);
        if used.len() < self.per_hour {
            return Ok(used);
        }
        let Limit { per_hour, what, setting, .. } = self;
        refuse(match used.front() {
            Some(&oldest) => {
                let minutes = (HOUR - now.duration_since(oldest)).as_nanos().div_ceil(60_000_000_000);
                let unit = if minutes == 1 { "minute" } else { "minutes" };
                format!(
                    "Kaylee's limit of {per_hour} {what} per hour ({setting}) is used up; \
                     the next one frees up in {minutes} {unit}"
                )
            }
            // Nothing is counted and there is still no room: the limit is 0.
            None => format!("Kaylee's limit of {what} is 0 per hour ({setting}), so none are allowed"),
        })
    }
}
