//! What the process is busy with.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// Requests and games being served.
static INFLIGHT: AtomicUsize = AtomicUsize::new(0);

/// Unix seconds of last request activity.
static LAST_ACTIVITY: AtomicU64 = AtomicU64::new(0);

/// Restart the idle clock.
pub fn touch_activity() {
    LAST_ACTIVITY.store(crate::core::time::now_unix(), Ordering::SeqCst);
}

/// Counts as busy while it lives.
pub struct InflightGuard;

impl InflightGuard {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        INFLIGHT.fetch_add(1, Ordering::SeqCst);
        touch_activity();
        Self
    }
}

impl Drop for InflightGuard {
    fn drop(&mut self) {
        INFLIGHT.fetch_sub(1, Ordering::SeqCst);
        touch_activity();
    }
}

/// Requests and games being served now.
pub fn inflight() -> usize {
    INFLIGHT.load(Ordering::SeqCst)
}

/// Unix seconds of the last activity.
pub fn last_activity() -> u64 {
    LAST_ACTIVITY.load(Ordering::SeqCst)
}
