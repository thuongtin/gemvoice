//! Per-address lockout: a peer that presents [`MAX_FAILURES`] wrong tokens
//! or pairing codes within a minute is refused for a minute.

use std::collections::HashMap;
use std::net::IpAddr;

/// Wrong tokens or codes allowed per address and window.
pub const MAX_FAILURES: u32 = 10;
/// The counting window, and how long a lockout lasts.
pub const WINDOW_MS: i64 = 60_000;
/// Addresses remembered before old entries are dropped.
const MAX_ENTRIES: usize = 1024;

#[derive(Debug, Clone, Copy)]
struct Entry {
    window_start: i64,
    failures: u32,
    locked_until: i64,
}

#[derive(Debug, Default)]
pub struct Limiter {
    entries: HashMap<IpAddr, Entry>,
}

impl Limiter {
    /// Whether `ip` is locked out now.
    pub fn locked(&self, ip: IpAddr, now_ms: i64) -> bool {
        self.entries.get(&ip).is_some_and(|e| now_ms < e.locked_until)
    }

    /// Counts one failure of `ip`; true when it is now locked out.
    pub fn fail(&mut self, ip: IpAddr, now_ms: i64) -> bool {
        if self.entries.len() >= MAX_ENTRIES {
            self.entries.retain(|_, e| now_ms < e.locked_until || now_ms - e.window_start < WINDOW_MS);
        }
        let entry = self.entries.entry(ip).or_insert(Entry { window_start: now_ms, failures: 0, locked_until: 0 });
        if now_ms - entry.window_start >= WINDOW_MS {
            *entry = Entry { window_start: now_ms, failures: 0, locked_until: entry.locked_until };
        }
        entry.failures += 1;
        if entry.failures >= MAX_FAILURES {
            entry.locked_until = now_ms + WINDOW_MS;
            entry.failures = 0;
            entry.window_start = now_ms;
        }
        now_ms < entry.locked_until
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn ten_failures_lock_for_a_minute() {
        let ip: IpAddr = "10.0.0.2".parse().unwrap();
        let other: IpAddr = "10.0.0.3".parse().unwrap();
        let mut limiter = Limiter::default();
        for i in 0..MAX_FAILURES - 1 {
            assert!(!limiter.fail(ip, i64::from(i)));
        }
        assert!(limiter.fail(ip, 100));
        assert!(limiter.locked(ip, 100 + WINDOW_MS - 1));
        assert!(!limiter.locked(ip, 100 + WINDOW_MS));
        assert!(!limiter.locked(other, 100));
    }

    proptest! {
        #[test]
        fn spaced_failures_never_lock(gaps in proptest::collection::vec(WINDOW_MS / 9 + 1..WINDOW_MS, 1..40)) {
            // At most nine failures fit in any window when they are this far apart.
            let ip: IpAddr = "10.0.0.2".parse().unwrap();
            let mut limiter = Limiter::default();
            let mut now = 0;
            for gap in gaps {
                now += gap;
                prop_assert!(!limiter.fail(ip, now));
            }
        }

        #[test]
        fn a_burst_always_locks(start in 0i64..1_000_000_000) {
            let ip: IpAddr = "fd7a:115c:a1e0::1".parse().unwrap();
            let mut limiter = Limiter::default();
            let locked = (0..MAX_FAILURES).map(|i| limiter.fail(ip, start + i64::from(i))).last();
            prop_assert_eq!(locked, Some(true));
            prop_assert!(limiter.locked(ip, start + 20));
        }
    }
}
