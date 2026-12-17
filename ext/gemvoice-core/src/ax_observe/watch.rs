//! A miss breaks consecutiveness but never spends the focus-away budget.
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

pub(super) const MAX_VALUE_CHARS: usize = 32768;
pub(super) const WINDOW: Duration = Duration::from_secs(60);
pub(super) const TICK: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(crate) struct Generation(AtomicU64);
impl Generation {
    pub(crate) fn advance(&self) -> u64 {
        self.0.fetch_add(1, Ordering::AcqRel).wrapping_add(1)
    }
    pub(crate) fn current(&self, id: u64) -> bool {
        self.0.load(Ordering::Acquire) == id
    }
}

pub(super) enum Sample {
    Value(String),
    Miss,
    Away,
    Stop,
}
pub(super) enum Step {
    Pending,
    End,
    Settled(String, String),
}

pub(super) fn is_paste_landing(value: &str, inserted: &str) -> bool {
    !inserted.trim().is_empty() && value.contains(inserted)
}

#[derive(Default)]
pub(super) struct Watch {
    baseline: Option<String>,
    candidate: Option<String>,
    misses: u8,
    away: u8,
}

impl Watch {
    pub(super) fn tick(&mut self, sample: Sample, inserted: &str) -> Step {
        match sample {
            Sample::Stop => return Step::End,
            Sample::Miss => self.misses += 1,
            Sample::Away => self.away += 1,
            Sample::Value(value) => {
                if value.chars().nth(MAX_VALUE_CHARS).is_some() {
                    return Step::End;
                }
                self.misses = 0;
                self.away = 0;
                if let Some(base) = self.baseline.as_ref() {
                    if base != &value {
                        if self.candidate.as_ref() == Some(&value) {
                            return Step::Settled(self.baseline.take().unwrap(), value);
                        }
                        self.candidate = Some(value);
                        return Step::Pending;
                    }
                } else if is_paste_landing(&value, inserted) {
                    self.baseline = Some(value);
                }
            }
        }
        self.candidate = None;
        if self.misses > 3 || self.away > 3 { Step::End } else { Step::Pending }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn landing_then_two_consecutive_ticks() {
        let mut w = Watch::default();
        for s in ["", "app", "app foo", "app foo", "app food"] {
            assert!(matches!(w.tick(Sample::Value(s.into()), "foo"), Step::Pending));
        }
        assert!(matches!(w.tick(Sample::Miss, "foo"), Step::Pending));
        assert!(matches!(w.tick(Sample::Value("app food".into()), "foo"), Step::Pending));
        assert!(
            matches!(w.tick(Sample::Value("app food".into()),"foo"),Step::Settled(a,b) if a=="app foo"&&b=="app food")
        );
    }
    #[test]
    fn budgets_are_independent_and_bounded() {
        for last in [Sample::Miss, Sample::Away] {
            let mut w = Watch::default();
            for _ in 0..3 {
                for s in [Sample::Miss, Sample::Away] {
                    assert!(matches!(w.tick(s, "x"), Step::Pending));
                }
            }
            assert!(matches!(w.tick(last, "x"), Step::End));
        }
        assert!(matches!(Watch::default().tick(Sample::Value("x".repeat(MAX_VALUE_CHARS + 1)), "x"), Step::End));
        assert!(matches!(Watch::default().tick(Sample::Stop, "x"), Step::End));
    }
    #[test]
    fn superseded_generation_never_revives() {
        let g = Generation::default();
        let first = g.advance();
        assert!(g.current(first));
        let second = g.advance();
        assert!(!g.current(first) && g.current(second));
    }
}
