//! Wakes the workbench's background pump when a worker thread has something for the UI.
//!
//! The pump (`sabicode-ui`) runs at ~30 Hz while the user works and sleeps when nothing happens. Worker
//! threads (terminal readers, language-server / extension-host / debug-adapter readers, the file watcher,
//! webview IPC) call [`wake`] after queueing output, so an idle editor wakes immediately instead of
//! polling. Calls are coalesced: only the first `wake` after the pump took the signal reaches the waker.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

static WAKER: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();
static PENDING: AtomicBool = AtomicBool::new(false);

/// Installs the function that wakes the pump (once per process; later calls are ignored).
pub fn set_waker(f: impl Fn() + Send + Sync + 'static) {
    let _ = WAKER.set(Box::new(f));
}

/// Signals that queued work is ready. Cheap and safe to call from any thread, as often as needed.
pub fn wake() {
    if !PENDING.swap(true, Ordering::AcqRel)
        && let Some(f) = WAKER.get()
    {
        f();
    }
}

/// Clears the signal; returns whether a wake arrived since the last call.
pub fn take() -> bool {
    PENDING.swap(false, Ordering::AcqRel)
}

/// A channel sender that wakes the pump after every message it sends.
pub struct WakingSender<T>(pub std::sync::mpsc::Sender<T>);

impl<T> WakingSender<T> {
    pub fn send(&self, value: T) -> Result<(), std::sync::mpsc::SendError<T>> {
        let r = self.0.send(value);
        wake();
        r
    }
}

impl<T> Clone for WakingSender<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn wakes_are_coalesced_until_taken() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        set_waker(|| {
            CALLS.fetch_add(1, Ordering::SeqCst);
        });
        take();
        wake();
        wake();
        assert_eq!(CALLS.load(Ordering::SeqCst), 1);
        assert!(take());
        assert!(!take());
        wake();
        assert_eq!(CALLS.load(Ordering::SeqCst), 2);
    }
}
