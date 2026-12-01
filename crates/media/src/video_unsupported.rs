//! Camera capture on platforms it is not implemented for: it fails at once,
//! with a reason the user can read.

use crate::shared::Shared;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

/// Body of the video worker thread.
pub(crate) fn run(shared: Arc<Shared>, generation: u64, _stop: Arc<AtomicBool>) {
    shared.fail_video(
        generation,
        "Camera capture is only implemented on macOS".into(),
    );
}
