//! Work a shutdown must wait for.

use std::sync::atomic::{AtomicUsize, Ordering};

static CRITICAL: AtomicUsize = AtomicUsize::new(0);

/// Holds off shutdown while alive.
#[must_use = "shutdown waits only while held"]
pub struct Critical(());

impl Critical {
    /// Mark unsafe-to-interrupt work.
    pub fn enter() -> Self {
        CRITICAL.fetch_add(1, Ordering::SeqCst);
        Self(())
    }
}

impl Drop for Critical {
    fn drop(&mut self) {
        CRITICAL.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Critical sections currently held.
pub fn critical() -> usize {
    CRITICAL.load(Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_while_held() {
        let before = critical();
        let outer = Critical::enter();
        let inner = Critical::enter();
        assert!(critical() >= before + 2);
        drop(inner);
        drop(outer);
        assert_eq!(critical(), before);
    }
}
