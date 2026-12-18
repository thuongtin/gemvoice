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
        Ok(Prepared::Committed { mark }) => {
            if external_copy {
                sequence.set(7);
            }
            finish_committed(
                mark,
                || Ok(chord_target("msedge.exe")),
                || false,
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
        Ok(Prepared::Reversible(_)) => panic!("a skipped snapshot has no restore"),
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
    let pending = Pending { owner: Owner::inert(), generation, delay: Duration::ZERO };
    let mut ticks = 0;
    let looks = Cell::new(0);
    let (outcome, pending) = finish_reversible(
        &slot,
        ReversiblePaste { mark, pending },
        || {
            assert_eq!(looks.replace(1), 0, "a cancelled lead-in must not recheck the target");
            Ok(chord_target("mstsc.exe"))
        },
        |delay| {
            assert_eq!(delay, Duration::from_millis(20));
            ticks += 1;
            if ticks == cancel_on_tick {
                assert!(slot.cancel());
            }
        },
        || panic!("a cancelled lead-in must not reach modifier checks"),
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

#[test]
fn reversible_local_to_remote_during_prepare_uses_fresh_pacing_and_destination() {
    for (after_wait, restore_ms) in [("mstsc.exe", 3000), ("WindowsTerminal.exe", 500)] {
        let slot = Slot::new();
        slot.arm(None);
        let foreground = Cell::new((10, "msedge.exe"));
        let elapsed = Cell::new(Duration::ZERO);
        let captures = Cell::new(0);
        // Delayed rendering switches from Edge to RDP before publication returns.
        let mut board = ClipboardRestore::new();
        assert_eq!(foreground.replace((20, "mstsc.exe")), (10, "msedge.exe"));
        let generation = board.publish(5, 6, Some("original"));
        let prepared =
            ReversiblePaste { mark: 6, pending: Pending { owner: Owner::inert(), generation, delay: Duration::ZERO } };
        let (outcome, pending) = finish_reversible(
            &slot,
            prepared,
            || {
                let seen = captures.get();
                captures.set(seen + 1);
                assert_eq!(elapsed.get(), Duration::from_millis(400 * seen));
                let (thread, app) = foreground.get();
                Ok(ChordTarget { thread, app: app.into() })
            },
            |duration| {
                assert_eq!(duration, Duration::from_millis(20));
                elapsed.set(elapsed.get() + duration);
                if elapsed.get() == Duration::from_millis(400) {
                    foreground.set((30, after_wait));
                }
            },
            || {
                assert_eq!(captures.get(), 2);
                false
            },
            || 6,
            |thread, shifted| {
                assert_eq!(elapsed.get(), Duration::from_millis(400));
                assert_eq!(captures.get(), 2);
                assert_eq!(thread, 30);
                assert_eq!(shifted, after_wait == "WindowsTerminal.exe");
                Sent::Complete
            },
        );
        assert_eq!(outcome, PasteOutcome::Pasted);
        assert_eq!(pending.unwrap().delay, Duration::from_millis(restore_ms));
    }
}

/// Simulate a foreground/modifier change while the clipboard owner handles publication.
fn committed_with_changed_target(
    after_write: Result<ChordTarget, PasteOutcome>,
    modifiers_after_write: bool,
) -> (PasteOutcome, Option<(u32, bool)>) {
    let slot = Slot::new();
    slot.arm(None);
    let foreground = Cell::new(Some(Ok(chord_target("msedge.exe"))));
    let modifiers = Cell::new(false);
    let Prepared::Committed { mark } = commit_without_restore(
        &slot,
        || foreground.take().unwrap(),
        || modifiers.get(),
        || {
            foreground.set(Some(after_write));
            modifiers.set(modifiers_after_write);
            Some(6)
        },
    )
    .unwrap() else {
        panic!("Edge publication should commit");
    };
    let chord = Cell::new(None);
    let outcome = finish_committed(
        mark,
        || foreground.take().unwrap(),
        || modifiers.get(),
        || 6,
        |thread, shifted| {
            assert!(chord.replace(Some((thread, shifted))).is_none());
            Sent::Complete
        },
    );
    (outcome, chord.get())
}

#[test]
fn committed_edge_to_terminal_uses_new_thread_and_shifted_chord() {
    let target = ChordTarget { thread: 99, app: "WindowsTerminal.exe".into() };
    assert_eq!(committed_with_changed_target(Ok(target), false), (PasteOutcome::Pasted, Some((99, true))));
}

#[test]
fn committed_foreground_or_modifier_refusals_never_send_a_chord() {
    for reason in [PasteOutcome::Shell, PasteOutcome::Elevated, PasteOutcome::NoTarget, PasteOutcome::ReadOnly] {
        assert_eq!(committed_with_changed_target(Err(reason), false), (reason, None));
    }
    assert_eq!(
        committed_with_changed_target(Ok(chord_target("mstsc.exe")), false),
        (PasteOutcome::ClipboardUnsafe, None),
    );
    assert_eq!(
        committed_with_changed_target(Ok(chord_target("msedge.exe")), true),
        (PasteOutcome::ModifiersHeld, None),
    );
}

#[test]
fn committed_clipboard_change_during_target_checks_never_sends_a_chord() {
    let sequence = Cell::new(6);
    let outcome = finish_committed(
        Some(6),
        || {
            sequence.set(7);
            Ok(chord_target("msedge.exe"))
        },
        || false,
        || sequence.get(),
        |_, _| panic!("the user's newer clipboard item must not be pasted"),
    );
    assert_eq!(outcome, PasteOutcome::ClipboardChanged);
}

proptest! {
    #[test]
    fn committed_or_reversible_short_chord_never_retries(
        reversible: bool, reached_v: bool, newer_copy: bool,
    ) {
        let calls = Cell::new(0);
        let slot = Slot::new();
        slot.arm(None);
        let sequence = || if newer_copy && calls.get() > 0 { 7 } else { 6 };
        let current = || Ok(chord_target("msedge.exe"));
        let emit = |_, _| {
            calls.set(calls.get() + 1);
            if reached_v { Sent::PartialPaste } else { Sent::Refused }
        };
        let outcome = if reversible {
            let prepared = ReversiblePaste {
                mark: 6,
                pending: Pending { owner: Owner::inert(), generation: 1, delay: Duration::ZERO },
            };
            let (outcome, pending) = finish_reversible(&slot, prepared, current,
                |_| panic!("local chord"), || false, sequence, emit);
            prop_assert_eq!(pending.unwrap().delay, Duration::from_millis(if reached_v { 500 } else { 0 }));
            prop_assert!(slot.take().is_err());
            outcome
        } else {
            finish_committed(Some(6), current, || false, sequence, emit)
        };
        prop_assert_eq!(calls.get(), 1);
        prop_assert_eq!(outcome, if newer_copy && !reached_v { PasteOutcome::ClipboardChanged } else { PasteOutcome::ChordRefused });
    }
}

#[test]
fn overlapping_writer_cannot_block_previous_owner_pump_or_timeout_cleanup() {
    use std::sync::mpsc::channel;
    let mut original = ClipboardRestore::new();
    let generation = original.publish(5, 6, Some("original"));
    let state = Mutex::new(original);
    let deadline = Duration::from_secs(3);
    for timeout in [false, true] {
        std::thread::scope(|scope| {
            let (locked, locked_rx) = channel();
            let (owner_released, owner_released_rx) = channel();
            let state = &state;
            let writer = scope.spawn(move || {
                let mut state = state.lock().unwrap();
                locked.send(()).unwrap();
                // EmptyClipboard holds the state lock and waits for the old
                // owner to pump or disappear before it can publish.
                if owner_released_rx.recv_timeout(deadline).is_ok() {
                    if timeout {
                        state.publish(7, 8, Some("new original"));
                    }
                    true
                } else {
                    false
                }
            });
            locked_rx.recv_timeout(deadline).unwrap();
            assert!(!known_superseded(state, generation), "a contended probe must leave the owner responsive");
            if timeout {
                assert_eq!(abandon_restore(state, generation, || owner_released.send(()).unwrap()), "superseded");
            } else {
                owner_released.send(()).unwrap();
            }
            assert!(writer.join().unwrap(), "the owner must stay responsive while RESTORE is held");
        });
    }
    assert!(known_superseded(&state, generation));
    assert!(state.lock().unwrap().owns(8));
}

#[test]
fn concealed_remote_cancel_cannot_publish_or_schedule_clear() {
    use clipboard::SaveError;
    let concealed = SnapshotOutcome::Skipped(Some(SaveError::Concealed));
    assert_eq!(publication_mode(false, false, &concealed, Restrictions::Normal), Ok(false));
    for cancel in [false, true] {
        let (outcome, writes, sends) = without_snapshot(true, cancel, false, None, false);
        assert_eq!(outcome, if cancel { PasteOutcome::Cancelled } else { PasteOutcome::ClipboardUnsafe });
        assert_eq!((writes, sends), (0, 0));
    }
    assert_eq!(without_snapshot(false, true, false, None, false), (PasteOutcome::Cancelled, 0, 0));
    assert_eq!(without_snapshot(false, false, false, None, false), (PasteOutcome::Pasted, 1, 1));
}

#[test]
fn production_snapshot_budget_refusal_preserves_previous_copy() {
    use clipboard::SaveError;
    for reason in [SaveError::Metadata, SaveError::TooLarge, SaveError::TimedOut] {
        let slot = Slot::new();
        slot.arm(None);
        let previous = Cell::new("previous copy");
        let result = publication_mode(false, false, &SnapshotOutcome::Skipped(Some(reason)), Restrictions::Normal)
            .and_then(|reversible| {
                assert!(!reversible);
                commit_without_restore(
                    &slot,
                    || Ok(chord_target("msedge.exe")),
                    || false,
                    || {
                        previous.set("overwritten");
                        Some(1)
                    },
                )
            });
        assert!(matches!(result, Err(PasteOutcome::ClipboardUnsafe)));
        assert_eq!(previous.get(), "previous copy");
    }
    #[cfg(feature = "test-hooks")]
    assert_eq!(
        publication_mode(
            false,
            false,
            &SnapshotOutcome::Skipped(Some(SaveError::TooLarge)),
            Restrictions::TinySnapshot
        ),
        Ok(false)
    );
}

fn assert_settle_paths(written: u32, current: u32, probe: Option<(bool, u32)>, accepted: bool, superseded: bool) {
    let mut state = ClipboardRestore::new();
    let generation = state.publish(0, written, Some("original"));
    let newer_mark = if current.wrapping_add(1) == written { current.wrapping_add(2) } else { current.wrapping_add(1) };
    let newer = superseded.then(|| state.publish(written, newer_mark, None));
    let mark = settled_mark_from(written, || probe);
    if mark != written {
        state.remark(generation, mark);
    }
    assert_eq!(mark, if accepted { current } else { written });
    assert!(state.owns(if superseded { newer_mark } else { mark }));
    assert_eq!(state.owns(current), accepted && !superseded);

    let expected = if accepted { PasteOutcome::Pasted } else { PasteOutcome::ClipboardChanged };
    let look = || Ok(chord_target("msedge.exe"));
    let sends = Cell::new(0);
    let emit = |_, _| {
        sends.set(sends.get() + 1);
        Sent::Complete
    };
    assert_eq!(finish_committed(Some(mark), look, || false, || current, emit), expected);
    let slot = Slot::new();
    slot.arm(None);
    let prepared =
        ReversiblePaste { mark, pending: Pending { owner: Owner::inert(), generation, delay: Duration::ZERO } };
    let (outcome, pending) =
        finish_reversible(&slot, prepared, look, |_| panic!("local chord"), || false, || current, emit);
    assert_eq!(outcome, expected);
    assert_eq!(sends.get(), if accepted { 2 } else { 0 });
    let pending = pending.unwrap();
    let owner_matches = probe.is_none_or(|(owns, _)| owns);
    let restored = state.finish_owned(pending.generation, current, owner_matches);
    if let Some(newer) = newer {
        assert_eq!(restored, Decision::Superseded);
        assert_eq!(state.finish_owned(newer, newer_mark, true), Decision::Restore("original"));
    } else if accepted {
        assert_eq!(restored, Decision::Restore("original"));
    } else {
        assert_eq!(restored, Decision::ChangedExternally);
    }
}

#[test]
fn settled_mark_boundaries_gate_both_paste_paths_and_restore() {
    assert_settle_paths(u32::MAX, 1, Some((true, 1)), true, false);
    assert_settle_paths(u32::MAX, 1, None, false, false);
    assert_settle_paths(u32::MAX, 1, Some((false, 1)), false, false);
    assert_settle_paths(u32::MAX, 0, Some((true, 0)), false, false);
    assert_settle_paths(0, 1, Some((true, 1)), true, true);
}

proptest! {
    #[test]
    fn settled_mark_only_adopts_a_verified_sequence(
        written in any::<u32>(), current in 1..=u32::MAX, superseded in any::<bool>(),
    ) {
        prop_assume!(written != 0 && written != current);
        for (observed, probe, accepted) in [
            (current, None, false),
            (current, Some((false, current)), false),
            (0, Some((true, 0)), false),
            (current, Some((true, current)), true),
        ] {
            assert_settle_paths(written, observed, probe, accepted, superseded);
        }
    }
}
