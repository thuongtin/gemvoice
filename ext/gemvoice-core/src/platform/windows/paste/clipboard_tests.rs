use super::*;
use crate::platform::clipboard_restore::{ClipboardRestore, Decision};
use proptest::prelude::*;
use std::cell::Cell;

#[test]
fn cancellation_during_open_drops_the_session_before_returning() {
    use std::rc::Rc;
    let cancel = Cell::new(false);
    let token = Rc::new(());
    let session = open_until(
        OpenPhase::SnapshotPublish,
        || cancel.get(),
        || {
            cancel.set(true);
            Some(token.clone())
        },
        || Duration::ZERO,
        |_| panic!("should not wait"),
    );
    assert!(session.is_none());
    assert_eq!(Rc::strong_count(&token), 1);
}

#[test]
fn legacy_registration_failure_leaves_all_three_microsoft_formats() {
    let mut names = Vec::new();
    let snapshot = transient("sample", |name| {
        names.push(name.to_owned());
        (name != super::super::chord::LEGACY_MARKER).then_some(0xc000 + names.len() as u32)
    })
    .unwrap();
    assert_eq!(names.len(), 4);
    assert_eq!(snapshot.0.iter().map(|(id, _)| *id).collect::<Vec<_>>(), [0xc001, 0xc002, 0xc003, 13]);
}

proptest! {
    #[test]
    fn bounded_restore_rechecks_generation_owner_and_sequence_after_contention(
        busy in 0..450u64, cancel_at in 0..450u64, change_at in 0..450u64,
        change_kind in 0..4u8,
    ) {
        let clock = Cell::new(Duration::ZERO);
        let elapsed_ms = || clock.get().as_millis() as u64;
        let mut state = ClipboardRestore::new();
        let generation = state.publish(5, 6, Some("original"));
        let session = open_until(OpenPhase::Restore, || elapsed_ms() >= cancel_at,
            || (elapsed_ms() >= busy).then_some(()),
            || clock.get(), |d| {
                assert!(!d.is_zero() && d <= Duration::from_millis(20));
                clock.set(clock.get() + d);
            });
        prop_assert!(clock.get() <= OpenPhase::Restore.budget());
        if session.is_some() {
            prop_assert!(elapsed_ms() >= busy && elapsed_ms() < cancel_at);
            let changed = elapsed_ms() >= change_at;
            if changed && change_kind == 1 {
                state.publish(6, 7, None);
            }
            let owner = !(changed && change_kind == 2);
            let sequence = if changed && change_kind == 3 { 7 } else { 6 };
            let result = state.finish_owned(generation, sequence, owner);
            prop_assert_eq!(result == Decision::Restore("original"), !changed || change_kind == 0);
        } else {
            prop_assert!(elapsed_ms() >= cancel_at || elapsed_ms() == 350);
        }
    }

    #[test]
    fn temporary_marker_order_and_original_round_trip(
        failure in 0..5usize, bytes in proptest::collection::vec(1u8..=255, 1..32),
        include_legacy: bool,
    ) {
        let mut names = Vec::new();
        let temp = transient("sample", |name| {
            let i = names.len();
            names.push(name.to_owned());
            (i != failure).then_some(0xc000 + i as u32)
        });
        prop_assert_eq!(temp.is_none(), failure < 3);
        if let Some(temp) = temp {
            let codes: Vec<_> = temp.0.iter().map(|(id, _)| *id).collect();
            let expected = if failure == 3 { vec![0xc000, 0xc001, 0xc002, 13] } else { vec![0xc000, 0xc001, 0xc002, 0xc003, 13] };
            prop_assert_eq!(codes, expected);
            prop_assert_eq!(&names[..3], &super::super::chord::MARKERS);
            prop_assert_eq!(&names[3], super::super::chord::LEGACY_MARKER);
        }
        let ids = if include_legacy { vec![0xc003, 0xc001, 13] } else { vec![0xc001, 13] };
        let plan = clipboard_policy::plan(&ids, |_| false).unwrap();
        let saved = capture(plan, 1024, || false, |_, _, _| Read::Data(Data::Global(bytes.clone()))).unwrap();
        let mut restore = ClipboardRestore::new();
        let generation = restore.publish(0, 1, Some(saved));
        let Decision::Restore(original) = restore.finish_owned(generation, 1, true) else { panic!("current owner") };
        prop_assert_eq!(original.0.iter().map(|(id, data)| (*id, data.bytes())).collect::<Vec<_>>(),
            ids.into_iter().map(|id| (id, bytes.as_slice())).collect::<Vec<_>>());
    }
}
