use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_millis(100);

#[derive(Default)]
pub(super) struct PasteSettleGate(Option<Instant>);

impl PasteSettleGate {
    pub const fn new() -> Self {
        Self(None)
    }

    pub fn remaining(&self, now: Instant) -> Duration {
        self.0.map_or(Duration::ZERO, |at| WINDOW.saturating_sub(now.saturating_duration_since(at)))
    }

    pub fn posted(&mut self, now: Instant) {
        self.0 = Some(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn only_the_remainder_of_a_burst_waits(ms in 0..500u64) {
            let now = Instant::now();
            let mut gate = PasteSettleGate::new();
            prop_assert!(gate.remaining(now).is_zero());
            gate.posted(now);
            let gap = Duration::from_millis(ms);
            prop_assert_eq!(gate.remaining(now + gap), Duration::from_millis(100u64.saturating_sub(ms)));
        }
    }
}
