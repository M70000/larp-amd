//! Zero-overhead opt-in per-subsystem CPU breakdown (`LARP_PROFILE_BREAKDOWN=1`).
//!
//! When disabled (default), [`scope`] performs a single relaxed atomic load of
//! `ENABLED` (initialized once at first use) and returns `None` without calling
//! `Instant::now()`. When enabled, every guarded scope accumulates elapsed
//! nanoseconds and call count into lock-free atomics and logs a per-frame
//! breakdown every 5 seconds alongside the main `host` FPS line.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum Bucket {
    BarriersRead = 0,
    BarriersD3d12 = 1,
    DescriptorMirror = 2,
    WatchVeh = 3,
    ShadowLookup = 4,
    TexEvents = 5,
    DrawRecord = 6,
    SlotFree = 7,
}

const COUNT: usize = 8;

const NAMES: [&str; COUNT] = [
    "barriers_read",
    "barriers_d3d12",
    "desc_mirror",
    "watch_veh",
    "shadow",
    "texevents",
    "draw",
    "slotfree",
];

static NS: [AtomicU64; COUNT] = [const { AtomicU64::new(0) }; COUNT];
static CALLS: [AtomicU64; COUNT] = [const { AtomicU64::new(0) }; COUNT];

#[inline(always)]
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("LARP_PROFILE_BREAKDOWN")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true"))
    })
}

pub(crate) struct Guard {
    bucket: usize,
    start: Instant,
}

impl Drop for Guard {
    #[inline]
    fn drop(&mut self) {
        let elapsed = self.start.elapsed().as_nanos() as u64;
        NS[self.bucket].fetch_add(elapsed, Relaxed);
        CALLS[self.bucket].fetch_add(1, Relaxed);
    }
}

#[inline(always)]
pub(crate) fn scope(bucket: Bucket) -> Option<Guard> {
    if !enabled() {
        return None;
    }
    Some(Guard { bucket: bucket as usize, start: Instant::now() })
}

/// Logs the per-frame CPU breakdown over `frames` frames when enabled.
pub(crate) fn report(frames: f64) {
    if !enabled() || frames <= 0.0 {
        return;
    }
    let mut parts = Vec::with_capacity(COUNT);
    let mut total_ms = 0.0;
    for i in 0..COUNT {
        let ns = NS[i].swap(0, Relaxed);
        let calls = CALLS[i].swap(0, Relaxed);
        if calls > 0 {
            let ms = (ns as f64 / 1_000_000.0) / frames;
            total_ms += ms;
            parts.push(format!("{}={:.2}ms ({:.0}/f)", NAMES[i], ms, calls as f64 / frames));
        }
    }
    if !parts.is_empty() {
        tracing::info!(
            "profile breakdown (thread-sum {:.2} ms/frame): {}",
            total_ms,
            parts.join(", ")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guard_accumulates_bucket_stats() {
        let idx = Bucket::BarriersRead as usize;
        NS[idx].store(0, Relaxed);
        CALLS[idx].store(0, Relaxed);
        {
            let _g = Guard { bucket: idx, start: Instant::now() };
            std::hint::black_box(42u64);
        }
        assert_eq!(CALLS[idx].swap(0, Relaxed), 1);
        let _ = NS[idx].swap(0, Relaxed);
    }
}
