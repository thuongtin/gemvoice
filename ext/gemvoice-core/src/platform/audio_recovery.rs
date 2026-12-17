//! Reconnect a running capture without moving its buffer or Live converter
//! to a stream with a different input format or source.
use super::super::audio_reopen::ReopenPolicy;
use super::{Active, Arc, AtomicBool, DeviceCache, Instant, Levels, Ordering, debug_log, json, open_stream};

pub(super) struct Recovery {
    clock: Instant,
    policy: ReopenPolicy,
    device: Option<String>,
    cancelled: Arc<AtomicBool>,
    terminal: bool,
}

impl Recovery {
    pub(super) fn new(device: Option<String>, cancelled: Arc<AtomicBool>) -> Self {
        Self { clock: Instant::now(), policy: ReopenPolicy::default(), device, cancelled, terminal: false }
    }

    pub(super) fn service(&mut self, active: &mut Active, levels: &Arc<Levels>, cache: &mut DeviceCache) {
        if self.terminal {
            return;
        }
        let now = self.clock.elapsed();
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

        *cache = DeviceCache::default();
        // Preserve cumulative capture counters across stream replacements.
        levels.first_sample_seen.store(false, Ordering::Release);
        levels.failed.store(false, Ordering::Relaxed);
        let opened = open_stream(self.device.as_deref(), false, levels, Instant::now(), cache).ok();
        if let Some(next) = &opened
            && active.collect
            && (active.device_id.is_none()
                || (active.sample_rate, active.channels, &active.device_id)
                    != (next.sample_rate, next.channels, &next.device_id))
        {
            // Never append a different source or format to an active recording.
            levels.failed.store(true, Ordering::Relaxed);
            levels.recovering.store(false, Ordering::Release);
            self.terminal = true;
            return;
        }
        if let Some(next) = opened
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
            self.policy.retry(self.clock.elapsed());
        }
    }
}
