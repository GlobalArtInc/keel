use std::time::Duration;

use tokio::time::Instant;

const SAVED: u32 = 3;
const UNKNOWN: Duration = Duration::from_secs(1);
const UNKNOWN_SPARE: u32 = 60;

pub(super) struct Pace {
    interval: Duration,
    ahead: Duration,
    saved: Duration,
    next: Instant,
}

impl Pace {
    pub(super) fn one_in(interval: Duration) -> Self {
        Self {
            interval,
            ahead: interval,
            saved: interval * SAVED,
            next: Instant::now(),
        }
    }

    pub(super) fn of_unknown() -> Self {
        Self {
            interval: UNKNOWN,
            ahead: UNKNOWN * UNKNOWN_SPARE,
            saved: Duration::ZERO,
            next: Instant::now(),
        }
    }

    pub(super) fn allows(&mut self) -> bool {
        let now = Instant::now();
        let oldest = now.checked_sub(self.saved).unwrap_or(now);
        let next = self.next.max(oldest);
        let allowed = next <= now + self.ahead;
        if allowed {
            self.next = next + self.interval;
        }
        allowed
    }
}
