//! Reconnect running input. Dictation keeps its source and format; a level
//! meter has no recording buffer to protect and may follow the current default.
use super::super::audio_reopen::ReopenPolicy;
use super::{
    Active, Arc, AtomicBool, DeviceCache, DeviceSelection, Instant, Levels, Ordering, debug_log, json, open_stream,
};

pub(super) struct Recovery {
    clock: Instant,
    policy: ReopenPolicy,
    configured_device: Option<String>,
    cancelled: Arc<AtomicBool>,
}

impl Recovery {
    pub(super) fn new(configured_device: Option<String>, cancelled: Arc<AtomicBool>) -> Self {
        Self { clock: Instant::now(), policy: ReopenPolicy::default(), configured_device, cancelled }
    }

    pub(super) fn service(&mut self, active: &mut Active, levels: &Arc<Levels>, cache: &mut DeviceCache) {
        let clock = self.clock;
        self.service_with(
            active,
            levels,
            || clock.elapsed(),
            |selection| {
                *cache = DeviceCache::default();
                open_stream(selection, false, levels, Instant::now(), cache).ok()
            },
        );
    }

    fn service_with(
        &mut self,
        active: &mut Active,
        levels: &Levels,
        elapsed: impl Fn() -> std::time::Duration,
        open: impl FnOnce(DeviceSelection<'_>) -> Option<Active>,
    ) {
        let now = elapsed();
        if self.cancelled.load(Ordering::Acquire) {
            if levels.failed()
                && let Some(lost) = active.monitor_lost.take()
            {
                lost();
            }
            return;
        }
        if levels.failed() {
            active.stream.close();
            self.policy.lost(now);
        } else if levels.first_sample_seen() {
            self.policy.healthy(now);
        }
        if self.policy.should_warn(now) {
            debug_log::event("audio.reopen_slow", json!({ "collect": active.collect }));
        }
        if !self.policy.ready(now) {
            return;
        }

        // Preserve cumulative capture counters across stream replacements.
        levels.first_sample_seen.store(false, Ordering::Release);
        levels.failed.store(false, Ordering::Relaxed);
        let selection = if active.collect {
            active.device_id.as_deref().map(DeviceSelection::Exact)
        } else {
            Some(DeviceSelection::Initial(self.configured_device.as_deref()))
        };
        let opened = selection.and_then(open);
        if let Some(next) = opened
            && (!active.collect
                || (active.device_id.as_ref(), active.sample_rate, active.channels)
                    == (next.device_id.as_ref(), next.sample_rate, next.channels))
            && !self.cancelled.load(Ordering::Acquire)
            && next.stream.play().is_ok()
        {
            active.sample_rate = next.sample_rate;
            active.channels = next.channels;
            active.device = next.device;
            active.device_id = next.device_id;
            active.stream = next.stream;
            active.chunks = next.chunks;
            active.recycle = next.recycle;
            active.last_chunk = Instant::now();
            self.policy.opened();
        } else {
            levels.failed.store(true, Ordering::Relaxed);
            self.policy.retry(elapsed());
        }
    }
}

#[cfg(all(test, feature = "test-hooks"))]
#[test]
fn recovery_waits_for_original_device_and_compatible_format_then_resumes() {
    use super::injected::recovery_fixture;
    use std::time::Duration;

    let levels = Arc::new(Levels::new());
    let mut active = recovery_fixture(true, &levels);
    active.buffer.push(0.125);
    let mut recovery = Recovery::new(None, Arc::new(AtomicBool::new(false)));
    levels.failed.store(true, Ordering::Relaxed);
    levels.recovering.store(true, Ordering::Relaxed);
    recovery.service_with(
        &mut active,
        &levels,
        || Duration::ZERO,
        |selection| {
            assert!(matches!(selection, DeviceSelection::Exact("fixture")));
            selection.resolve(None, || panic!("recovery must not open the default mic"))
        },
    );
    assert!(levels.failed() && levels.recovering.load(Ordering::Acquire));

    let mut attempt = |ms, wrong_id, wrong_rate| {
        recovery.service_with(
            &mut active,
            &levels,
            || Duration::from_millis(ms),
            |selection| {
                assert!(matches!(selection, DeviceSelection::Exact("fixture")));
                let mut next = recovery_fixture(false, &levels);
                if wrong_id {
                    next.device_id = Some("built in".into());
                }
                if wrong_rate {
                    next.sample_rate = 48_000;
                }
                Some(next)
            },
        );
    };
    attempt(250, true, false);
    assert!(levels.failed());
    attempt(750, false, true);
    assert!(levels.failed());
    attempt(1750, false, false);
    assert!(!levels.failed());
    assert_eq!(active.device_id.as_deref(), Some("fixture"));
    assert_eq!(active.sample_rate, 16_000);
    assert_eq!(active.buffer, [0.125]);
}

#[cfg(all(test, feature = "test-hooks"))]
#[test]
fn monitor_reopens_replacement_default_after_unplug() {
    use super::injected::recovery_fixture;
    use std::time::Duration;

    let levels = Arc::new(Levels::new());
    let mut active = recovery_fixture(false, &levels);
    let mut recovery = Recovery::new(None, Arc::new(AtomicBool::new(false)));
    levels.failed.store(true, Ordering::Relaxed);
    recovery.service_with(
        &mut active,
        &levels,
        || Duration::ZERO,
        |selection| {
            assert!(matches!(selection, DeviceSelection::Initial(None)));
            selection.resolve(None, || {
                let mut next = recovery_fixture(false, &levels);
                next.device_id = Some("built in".into());
                next.sample_rate = 48_000;
                Some(next)
            })
        },
    );
    assert!(!levels.failed());
    assert_eq!(active.device_id.as_deref(), Some("built in"));
    assert_eq!(active.sample_rate, 48_000);
    assert!(active.buffer.is_empty());
}
