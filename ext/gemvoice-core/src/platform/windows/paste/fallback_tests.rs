use super::*;
use proptest::prelude::*;
use std::cell::Cell;

fn chord_target(app: &str) -> ChordTarget {
    ChordTarget { thread: 71, app: app.into() }
}

/// Model the clipboard and SendInput without touching the real desktop.
fn without_snapshot(
    remote: bool,
    cancelled: bool,
    held: bool,
    refusal: Option<PasteOutcome>,
    external_copy: bool,
) -> (PasteOutcome, u32, u32) {
    let slot = Slot::new();
    slot.arm(None);
    let writes = Cell::new(0);
    let sends = Cell::new(0);
    let sequence = Cell::new(5);
    let commit = commit_without_restore(
        &slot,
        || {
            if cancelled {
                assert!(slot.cancel());
            }
            match refusal {
                Some(reason) => Err(reason),
                None => Ok(chord_target(if remote { "mstsc.exe" } else { "msedge.exe" })),
            }
        },
        || held,
        || {
            assert_eq!(slot.peek(), Armed::Empty);
            assert!(!slot.cancel(), "publication is already committed");
            writes.set(writes.get() + 1);
            sequence.set(6);
            Some(6)
        },
    );
    let result = match commit {
        Err(reason) => slot.settle(reason),
        Ok(Prepared::Finished(reason)) => reason,
        Ok(Prepared::Committed { mark, target }) => {
            if external_copy {
                sequence.set(7);
            }
            finish_committed(
                mark,
                target,
                || sequence.get(),
                |thread, terminal| {
                    assert_eq!(thread, 71);
                    assert!(!terminal);
                    assert_eq!(writes.get(), 1);
                    sends.set(sends.get() + 1);
                    Sent::Complete
                },
            )
        }
        Ok(Prepared::Reversible { .. }) => panic!("a skipped snapshot has no restore"),
    };
    assert_eq!(slot.peek(), Armed::Empty);
    (result, writes.get(), sends.get())
}

#[test]
fn unsnapshotted_remote_never_publishes_or_sends() {
    assert_eq!(without_snapshot(true, false, false, None, false), (PasteOutcome::ClipboardUnsafe, 0, 0));
    assert!(PasteOutcome::ClipboardUnsafe.refused());
}

#[test]
fn unsnapshotted_local_checks_and_cancel_precede_publication() {
    assert_eq!(without_snapshot(false, true, false, None, false), (PasteOutcome::Cancelled, 0, 0));
    assert_eq!(without_snapshot(false, false, true, None, false), (PasteOutcome::ModifiersHeld, 0, 0));
    for reason in [PasteOutcome::NoTarget, PasteOutcome::Shell, PasteOutcome::Elevated, PasteOutcome::ReadOnly] {
        assert_eq!(without_snapshot(false, false, false, Some(reason), false), (reason, 0, 0));
    }
}

#[test]
fn unsnapshotted_local_commits_then_publishes_and_sends_once() {
    assert_eq!(without_snapshot(false, false, false, None, false), (PasteOutcome::Pasted, 1, 1));
    assert_eq!(without_snapshot(false, false, false, None, true), (PasteOutcome::ClipboardChanged, 1, 0));
}

fn reversible_remote_cancel(cancel_on_tick: usize) {
    let slot = Slot::new();
    slot.arm(None);
    let mut board = ClipboardRestore::new();
    let mark = 6;
    let generation = board.publish(5, mark, Some("original"));
    let pending = Pending { generation, delay: Duration::ZERO };
    let mut ticks = 0;
    let (outcome, pending) = finish_reversible(
        &slot,
        mark,
        pending,
        || {
            remote_lead_in(&slot, |delay| {
                assert_eq!(delay, Duration::from_millis(20));
                ticks += 1;
                if ticks == cancel_on_tick {
                    assert!(slot.cancel());
                }
            })
        },
        || panic!("a cancelled lead-in must not reach the chord checks"),
        || mark,
        |_, _| panic!("a cancelled lead-in must not send keys"),
    );
    assert_eq!(outcome, PasteOutcome::Cancelled);
    assert_eq!(ticks, cancel_on_tick);
    let pending = pending.expect("a cancelled reversible write retains its restore");
    assert_eq!(pending.delay, Duration::ZERO);
    assert_eq!(board.finish(pending.generation, mark), Decision::Restore("original"));
}

#[test]
fn reversible_remote_cancel_restores_at_once() {
    reversible_remote_cancel(1);
    reversible_remote_cancel(20);
}

proptest! {
    #[test]
    fn unsnapshotted_paste_mutates_only_after_commit(
        remote: bool, cancelled: bool, held: bool, external_copy: bool, gate in 0..5u8,
    ) {
        let refusal = match gate {
            1 => Some(PasteOutcome::Shell),
            2 => Some(PasteOutcome::Elevated),
            3 => Some(PasteOutcome::NoTarget),
            4 => Some(PasteOutcome::ReadOnly),
            _ => None,
        };
        let expected = if cancelled {
            (PasteOutcome::Cancelled, 0, 0)
        } else if let Some(reason) = refusal {
            (reason, 0, 0)
        } else if remote {
            (PasteOutcome::ClipboardUnsafe, 0, 0)
        } else if held {
            (PasteOutcome::ModifiersHeld, 0, 0)
        } else if external_copy {
            (PasteOutcome::ClipboardChanged, 1, 0)
        } else {
            (PasteOutcome::Pasted, 1, 1)
        };
        prop_assert_eq!(without_snapshot(remote, cancelled, held, refusal, external_copy), expected);
    }

    #[test]
    fn reversible_remote_cancellation_keeps_original_on_any_tick(tick in 1..=20usize) {
        reversible_remote_cancel(tick);
    }
}
