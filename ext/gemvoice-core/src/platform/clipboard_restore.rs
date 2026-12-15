//! The caller serializes preparation, publication and completion with the
//! native clipboard operations. Never hold that lock across a restore delay.

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Decision<S> {
    Restore(S),
    ChangedExternally,
    Superseded,
}

pub(super) struct ClipboardRestore<S, M> {
    generation: u64,
    pending: Option<(M, S)>,
}

impl<S, M: Eq + Copy> ClipboardRestore<S, M> {
    pub const fn new() -> Self {
        Self { generation: 0, pending: None }
    }

    /// A matching mark means the board still holds our temporary data.
    /// Do not even read it: that could fulfill our own lazy promise.
    pub fn owns(&self, mark: M) -> bool {
        self.pending.as_ref().is_some_and(|(expected, _)| *expected == mark)
    }

    /// Commit only after the new write succeeded. A failed preparation
    /// therefore cannot steal the previous worker's restore.
    pub fn publish(&mut self, before: M, after: M, saved: Option<S>) -> u64 {
        let original = if self.owns(before) { self.pending.take().map(|(_, s)| s) } else { saved };
        self.generation = self.generation.wrapping_add(1);
        self.pending = original.map(|s| (after, s));
        self.generation
    }

    pub fn keep(&mut self, generation: u64) {
        if generation == self.generation {
            self.pending = None;
        }
    }

    pub fn finish(&mut self, generation: u64, current: M) -> Decision<S> {
        if self.generation != generation {
            return Decision::Superseded;
        }
        match self.pending.take() {
            Some((mark, snapshot)) if mark == current => Decision::Restore(snapshot),
            Some(_) => Decision::ChangedExternally,
            None => Decision::Superseded,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn intervening_copy_becomes_the_new_original() {
        let mut state = ClipboardRestore::new();
        let a = state.publish(0, 1, Some("first"));
        let b = state.publish(2, 3, Some("second"));
        state.keep(a);
        assert_eq!(state.finish(a, 3), Decision::Superseded);
        assert_eq!(state.finish(b, 3), Decision::Restore("second"));
        assert_eq!(state.finish(b, 3), Decision::Superseded);
        let c = state.publish(4, 5, Some("third"));
        state.keep(c);
        assert_eq!(state.finish(c, 5), Decision::Superseded);
    }

    proptest! {
        #[test]
        fn only_the_latest_unchanged_write_can_restore(n in 1..100u32, external: bool) {
            let mut state = ClipboardRestore::new();
            let mut last = state.publish(0, 1, Some(0));
            for i in 1..n {
                prop_assert!(state.owns(i));
                let previous = last;
                last = state.publish(i, i + 1, None);
                prop_assert_eq!(state.finish(previous, i + 1), Decision::Superseded);
            }
            let result = state.finish(last, n + u32::from(external));
            prop_assert_eq!(result, if external { Decision::ChangedExternally } else { Decision::Restore(0) });
            prop_assert!(!state.owns(n));
        }
    }
}
