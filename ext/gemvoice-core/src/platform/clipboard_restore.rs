//! The caller serializes preparation, publication and completion with the
//! native clipboard operations. Never hold that lock across a restore delay.

/// Adopt a post-close sequence only when the open session verifies ownership.
#[cfg(any(windows, test))]
pub(super) fn settled_mark_from(written: u32, probe: impl FnOnce() -> Option<(bool, u32)>) -> u32 {
    match probe() {
        Some((true, mark)) if mark != 0 => mark,
        _ => written,
    }
}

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

    /// The board's mark moved after publication without a new owner
    /// (Windows synthesizes text formats when the clipboard closes): the
    /// pending restore follows it. A newer generation is left alone.
    #[cfg(any(windows, test))]
    pub fn remark(&mut self, generation: u64, mark: M) {
        if self.generation == generation
            && let Some((expected, _)) = self.pending.as_mut()
        {
            *expected = mark;
        }
    }

    #[cfg(windows)]
    pub fn pending_generation(&self, generation: u64) -> bool {
        self.generation == generation && self.pending.is_some()
    }

    #[cfg(windows)]
    pub fn finish_owned(&mut self, generation: u64, current: M, owner_matches: bool) -> Decision<S> {
        if owner_matches {
            return self.finish(generation, current);
        }
        if self.generation != generation || self.pending.take().is_none() {
            Decision::Superseded
        } else {
            Decision::ChangedExternally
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

    #[test]
    fn settled_mark_follows_only_a_nonzero_owned_sequence() {
        for (probe, expected) in [(None, 1), (Some((false, 4)), 1), (Some((true, 0)), 1), (Some((true, 4)), 4)] {
            let mut state = ClipboardRestore::new();
            let generation = state.publish(0, 1, Some("original"));
            let mark = settled_mark_from(1, || probe);
            assert_eq!(mark, expected);
            if mark != 1 {
                state.remark(generation, mark);
            }
            assert!(state.owns(expected));
            assert!(!state.owns(if expected == 1 { 4 } else { 1 }));
        }
    }

    #[test]
    fn a_mark_moved_by_the_close_still_restores_and_carries_over() {
        let mut state = ClipboardRestore::new();
        let a = state.publish(0, 1, Some("user"));
        state.remark(a, 4);
        assert!(state.owns(4), "the next paste carries the original over");
        let b = state.publish(4, 5, Some("transcript"));
        state.remark(a, 9);
        assert!(state.owns(5), "an older generation does not move the newer mark");
        state.remark(b, 8);
        assert_eq!(state.finish(b, 8), Decision::Restore("user"));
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

#[cfg(any(windows, test))]
#[derive(Debug, PartialEq, Eq)]
pub(super) enum SnapshotOutcome<E> {
    Inherited,
    Saved,
    Skipped(Option<E>),
}

/// Select the original bytes, without deciding whether an unrestorable write is allowed.
#[cfg(any(windows, test))]
pub(super) fn resolve_snapshot<S, E>(
    owns: bool,
    save: impl FnOnce() -> Result<(S, usize), E>,
) -> (Option<S>, SnapshotOutcome<E>) {
    if owns {
        return (None, SnapshotOutcome::Inherited);
    }
    match save() {
        Ok((snapshot, 0)) => (Some(snapshot), SnapshotOutcome::Saved),
        Ok(_) => (None, SnapshotOutcome::Skipped(None)),
        Err(err) => (None, SnapshotOutcome::Skipped(Some(err))),
    }
}

#[cfg(test)]
mod preservation_tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn publishing_without_a_snapshot_supersedes_the_previous_restore() {
        for failed in [Err("too_large"), Err("unreadable"), Ok(("partial", 1))] {
            let mut state = ClipboardRestore::new();
            let old = state.publish(0, 1, Some("original"));
            let (saved, outcome) = resolve_snapshot(state.owns(17), || failed);
            assert_eq!(outcome, SnapshotOutcome::Skipped(failed.err()));
            let new = state.publish(17, 18, saved);
            assert!(!state.owns(18));
            assert_eq!(state.finish(old, 18), Decision::Superseded);
            assert_eq!(state.finish(new, 18), Decision::Superseded);
        }
    }

    proptest! {
        #[test]
        fn snapshot_choice_controls_restore(owns: bool, missing in 0..4usize, fails: bool, value: u32) {
            let mut state = ClipboardRestore::new();
            let old = state.publish(0, 1, Some(value));
            let before = if owns { 1 } else { 2 };
            let (saved, outcome) = resolve_snapshot(state.owns(before), || {
                assert!(!owns, "must not resnapshot");
                if fails { Err("unreadable") } else { Ok((value, missing)) }
            });
            let expected = if owns {
                SnapshotOutcome::Inherited
            } else if fails {
                SnapshotOutcome::Skipped(Some("unreadable"))
            } else if missing != 0 {
                SnapshotOutcome::Skipped(None)
            } else {
                SnapshotOutcome::Saved
            };
            prop_assert_eq!(outcome, expected);
            let mark = 3;
            let new = state.publish(before, mark, saved);
            prop_assert_eq!(state.finish(old, mark), Decision::Superseded);
            let restores = owns || (!fails && missing == 0);
            prop_assert_eq!(state.owns(mark), restores);
            prop_assert_eq!(state.finish(new, mark),
                if restores { Decision::Restore(value) } else { Decision::Superseded });
        }
    }
}
