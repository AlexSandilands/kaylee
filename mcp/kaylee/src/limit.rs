//! Limits on what callers can have done in any hour, so that a caller who goes wrong cannot start agents
//! or change mail without end. The settings are in `config::Limits`.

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

    /// Counts `count` more at once, or none if there is no room for all of them.
    pub(crate) fn take_many(&self, count: usize) -> Result<()> {
        self.take_many_at(count, Instant::now())
    }

    pub(crate) fn check(&self) -> Result<()> {
        self.check_at(Instant::now())
    }

    /// Counts one more, if there is room for it.
    pub(crate) fn take_at(&self, now: Instant) -> Result<()> {
        self.take_many_at(1, now)
    }

    pub(crate) fn take_many_at(&self, count: usize, now: Instant) -> Result<()> {
        self.room_at(now, count)?.extend(std::iter::repeat_n(now, count));
        Ok(())
    }

    /// Whether there is room for one more, without counting it.
    pub(crate) fn check_at(&self, now: Instant) -> Result<()> {
        self.room_at(now, 1).map(drop)
    }

    /// What the last hour counted, still locked, if there is room for `count` more.
    fn room_at(&self, now: Instant, count: usize) -> Result<MutexGuard<'_, VecDeque<Instant>>> {
        let mut used = self.used.lock().expect("nothing panics while holding this");
        used.retain(|&at| now.duration_since(at) < HOUR);
        let left = self.per_hour.saturating_sub(used.len());
        if count <= left {
            return Ok(used);
        }
        let Limit { per_hour, what, setting, .. } = self;
        if left > 0 {
            return refuse(format!(
                "Kaylee's limit of {per_hour} {what} per hour ({setting}) has room for only {left} more now, \
                 not {count}; do fewer at a time"
            ));
        }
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

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::Limit;
    use crate::Refusal;

    #[test]
    fn a_used_up_limit_says_when_it_frees_up() {
        let limit = Limit::new(2, "messages", "KAYLEE_MESSAGES_PER_HOUR");
        let start = Instant::now();
        let after = |seconds| start + Duration::from_secs(seconds);
        let used_up = |wait: &str| {
            format!(
                "Kaylee's limit of 2 messages per hour (KAYLEE_MESSAGES_PER_HOUR) is used up; \
                 the next one frees up in {wait}"
            )
        };
        let refused = |seconds| {
            let Err(Refusal(why)) = limit.check_at(after(seconds)) else { panic!("room after {seconds}s") };
            why
        };
        limit.take_at(after(0)).ok().unwrap();
        // Asking for room does not count.
        limit.check_at(after(600)).ok().unwrap();
        limit.take_at(after(600)).ok().unwrap();

        // The oldest one counts for an hour. Part of a minute is a whole one.
        for (seconds, wait) in [(600, "50 minutes"), (601, "50 minutes"), (3540, "1 minute"), (3599, "1 minute")] {
            assert_eq!(refused(seconds), used_up(wait), "after {seconds}s");
        }
        assert!(limit.take_at(after(3599)).is_err());
        // Now there is room for one, and then the second one is the oldest.
        limit.take_at(after(3600)).ok().unwrap();
        assert_eq!(refused(3600), used_up("10 minutes"));
    }

    #[test]
    fn many_at_once_are_counted_all_or_none() {
        let limit = Limit::new(5, "mail changes", "KAYLEE_MAIL_CHANGES_PER_HOUR");
        let now = Instant::now();
        limit.take_many_at(3, now).ok().unwrap();
        let Err(Refusal(why)) = limit.take_many_at(3, now) else { panic!("room for 3 more") };
        assert_eq!(
            why,
            "Kaylee's limit of 5 mail changes per hour (KAYLEE_MAIL_CHANGES_PER_HOUR) has room for only 2 more now, \
             not 3; do fewer at a time"
        );
        // Nothing of the refused ones was counted.
        limit.take_many_at(2, now).ok().unwrap();
        assert!(limit.take_at(now).is_err());
    }

    #[test]
    fn a_limit_of_0_allows_none() {
        let limit = Limit::new(0, "agent starts", "KAYLEE_STARTS_PER_HOUR");
        let why = "Kaylee's limit of agent starts is 0 per hour (KAYLEE_STARTS_PER_HOUR), so none are allowed";
        let now = Instant::now();
        for refused in [limit.check_at(now), limit.take_at(now)] {
            let Err(Refusal(said)) = refused else { panic!("room for one") };
            assert_eq!(said, why);
        }
    }
}
