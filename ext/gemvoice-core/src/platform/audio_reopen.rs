//! Recovery timing independent of the audio hardware and wall clock.
use std::time::Duration;

const STABLE_AFTER: Duration = Duration::from_secs(5);
const WARN_AFTER: Duration = Duration::from_secs(3);
const BACKOFF_START: Duration = Duration::from_millis(250);
const BACKOFF_MAX: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct ReopenPolicy {
    outage: Option<Duration>,
    healthy_since: Option<Duration>,
    next: Option<Duration>,
    backoff: Duration,
    warned: bool,
}

impl ReopenPolicy {
    pub(super) fn lost(&mut self, now: Duration) {
        self.healthy_since = None;
        if self.outage.is_none() {
            self.outage = Some(now);
            self.next = Some(now);
        } else if self.next.is_none() {
            self.retry(now);
        }
    }

    pub(super) fn ready(&self, now: Duration) -> bool {
        self.next.is_some_and(|next| now >= next)
    }

    pub(super) fn retry(&mut self, now: Duration) {
        self.backoff = (self.backoff * 2).clamp(BACKOFF_START, BACKOFF_MAX);
        self.next = Some(now + self.backoff);
    }

    pub(super) fn opened(&mut self) {
        self.next = None;
    }

    pub(super) fn healthy(&mut self, now: Duration) {
        if self.outage.is_some() && now.saturating_sub(*self.healthy_since.get_or_insert(now)) >= STABLE_AFTER {
            *self = Self::default();
        }
    }

    pub(super) fn should_warn(&mut self, now: Duration) -> bool {
        if !self.warned
            && self.healthy_since.is_none()
            && self.outage.is_some_and(|start| now.saturating_sub(start) >= WARN_AFTER)
        {
            self.warned = true;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn immediate_loss_then_backoff_warn_once_and_stable_reset() {
        let mut policy = ReopenPolicy::default();
        let mut now = Duration::ZERO;
        policy.lost(now);
        assert!(policy.ready(now));
        assert!(!policy.should_warn(WARN_AFTER - Duration::from_millis(1)));
        assert!(policy.should_warn(WARN_AFTER));
        for millis in [250, 500, 1000, 2000, 4000, 5000, 5000] {
            policy.retry(now);
            now += Duration::from_millis(millis);
            assert!(!policy.ready(now - Duration::from_millis(1)));
            assert!(policy.ready(now));
            assert!(!policy.should_warn(now));
        }
        policy.opened();
        policy.healthy(now);
        now += Duration::from_secs(1);
        policy.lost(now);
        assert!(!policy.ready(now));
        now += BACKOFF_MAX;
        assert!(policy.ready(now));
        policy.opened();
        policy.healthy(now);
        now += STABLE_AFTER;
        policy.healthy(now);
        policy.lost(now);
        assert!(policy.ready(now));
        policy.retry(now);
        assert!(policy.ready(now + BACKOFF_START));
    }
}
