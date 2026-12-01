//! A background thread that owns a `CFRunLoop`.
//!
//! IOKit HID and Quartz event taps both deliver through run-loop sources.
//! Each gets its own thread so neither can stall the UI (a slow event-tap
//! callback makes the window server disable the tap) and so one layer failing
//! to start does not take the other down.

use objc2_core_foundation::{CFRetained, CFRunLoop, CFRunLoopRunResult, kCFRunLoopDefaultMode};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// How long `spawn` waits for the thread to finish installing its sources.
const SETUP_TIMEOUT: Duration = Duration::from_secs(5);
/// Upper bound on how long the loop sleeps before re-checking the stop flag.
/// `CFRunLoopStop` wakes it immediately; this only covers a stop that races
/// with the loop not having started running yet.
const POLL_SECONDS: f64 = 0.25;

/// `CFRunLoop` is documented thread-safe (`CFRunLoopStop` / `CFRunLoopWakeUp`
/// exist to be called from other threads); the binding just does not say so.
struct SendRunLoop(CFRetained<CFRunLoop>);
// SAFETY: see above. We only ever call `stop` through this handle.
unsafe impl Send for SendRunLoop {}

pub(crate) struct RunLoopThread {
    stop: Arc<AtomicBool>,
    run_loop: SendRunLoop,
    join: Option<JoinHandle<()>>,
}

impl RunLoopThread {
    /// Spawn a thread, run `setup` on it with that thread's run loop, and keep
    /// the loop running until this handle is dropped.
    ///
    /// `setup` installs run-loop sources and returns a guard that owns them;
    /// the guard is dropped on the same thread when the loop stops. If `setup`
    /// fails the thread exits and its error is returned.
    pub(crate) fn spawn<G: 'static>(
        name: &str,
        setup: impl FnOnce(&CFRunLoop) -> Result<G, String> + Send + 'static,
    ) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let (tx, rx) = mpsc::channel::<Result<SendRunLoop, String>>();

        let join = thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || {
                let Some(run_loop) = CFRunLoop::current() else {
                    let _ = tx.send(Err("thread has no CFRunLoop".into()));
                    return;
                };
                let guard = match setup(&run_loop) {
                    Ok(guard) => guard,
                    Err(error) => {
                        let _ = tx.send(Err(error));
                        return;
                    }
                };
                if tx.send(Ok(SendRunLoop(run_loop.clone()))).is_err() {
                    return; // The spawner gave up waiting; `guard` drops here.
                }
                while !thread_stop.load(Ordering::Acquire) {
                    // SAFETY: reading an immutable CoreFoundation constant.
                    let mode = unsafe { kCFRunLoopDefaultMode };
                    let result = CFRunLoop::run_in_mode(mode, POLL_SECONDS, false);
                    if result == CFRunLoopRunResult::Finished {
                        // No sources left (should not happen while the guard
                        // lives): do not spin.
                        thread::sleep(Duration::from_millis(50));
                    }
                }
                drop(guard);
            })
            .map_err(|e| format!("could not spawn {name} thread: {e}"))?;

        match rx.recv_timeout(SETUP_TIMEOUT) {
            Ok(Ok(run_loop)) => Ok(Self {
                stop,
                run_loop,
                join: Some(join),
            }),
            Ok(Err(error)) => {
                let _ = join.join();
                Err(error)
            }
            Err(_) => {
                // Leave the thread to finish on its own; it will notice the
                // closed channel and exit.
                stop.store(true, Ordering::Release);
                Err(format!("{name}: timed out installing run-loop sources"))
            }
        }
    }
}

impl Drop for RunLoopThread {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.run_loop.0.stop();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}
