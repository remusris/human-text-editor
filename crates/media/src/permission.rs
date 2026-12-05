//! Microphone / camera authorisation (TCC), via `AVCaptureDevice`.

use crate::MediaKind;
use block2::RcBlock;
use objc2::runtime::Bool;
use objc2_av_foundation::{
    AVAuthorizationStatus, AVCaptureDevice, AVMediaType, AVMediaTypeAudio, AVMediaTypeVideo,
};
use objc2_foundation::{NSBundle, NSString};
use std::sync::mpsc;
use std::time::Duration;

/// What macOS currently allows this process to capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Auth {
    Authorized,
    /// The user said no; only System Settings can change that.
    Denied,
    /// Blocked by device policy; the user cannot change it.
    Restricted,
    /// Never asked. Turning capture on will show the system prompt, and the
    /// device stays in `CaptureState::Starting` until it is answered.
    NotDetermined,
}

fn media_type(kind: MediaKind) -> Option<&'static AVMediaType> {
    // SAFETY: immutable framework constants.
    unsafe {
        match kind {
            MediaKind::Audio => AVMediaTypeAudio,
            MediaKind::Video => AVMediaTypeVideo,
            // Not something this crate captures, so nothing to authorise.
            MediaKind::Motion => None,
        }
    }
}

fn names(kind: MediaKind) -> (&'static str, &'static str, &'static str) {
    match kind {
        MediaKind::Audio => ("Microphone", "Microphone", "NSMicrophoneUsageDescription"),
        MediaKind::Video => ("Camera", "Camera", "NSCameraUsageDescription"),
        MediaKind::Motion => ("Motion", "Motion & Fitness", "NSMotionUsageDescription"),
    }
}

/// Current microphone (`Audio`) or camera (`Video`) authorisation.
/// Never prompts.
pub fn status(kind: MediaKind) -> Auth {
    let Some(media_type) = media_type(kind) else {
        return Auth::Restricted;
    };
    // SAFETY: class method taking a valid media type constant.
    let status = unsafe { AVCaptureDevice::authorizationStatusForMediaType(media_type) };
    if status == AVAuthorizationStatus::Authorized {
        Auth::Authorized
    } else if status == AVAuthorizationStatus::Denied {
        Auth::Denied
    } else if status == AVAuthorizationStatus::Restricted {
        Auth::Restricted
    } else {
        Auth::NotDetermined
    }
}

/// Whether this executable's Info.plist (bundle, or `__TEXT,__info_plist`
/// section) carries the usage string TCC requires before it will prompt.
fn has_usage_description(kind: MediaKind) -> bool {
    let key = NSString::from_str(names(kind).2);
    NSBundle::mainBundle()
        .objectForInfoDictionaryKey(&key)
        .is_some()
}

fn denied(kind: MediaKind) -> String {
    let (what, pane, _) = names(kind);
    format!(
        "{what} access denied \u{2014} enable it in System Settings \u{203a} Privacy & Security \u{203a} {pane}"
    )
}

/// Make sure capture of `kind` is authorised, prompting if the user has
/// never been asked. Blocks until the prompt is answered or `cancelled()`
/// turns true (polled), so call it from a worker thread.
pub(crate) fn ensure(kind: MediaKind, cancelled: &dyn Fn() -> bool) -> Result<(), String> {
    let (what, _, usage_key) = names(kind);
    match status(kind) {
        Auth::Authorized => return Ok(()),
        Auth::Denied => return Err(denied(kind)),
        Auth::Restricted => {
            return Err(format!(
                "{what} access is restricted on this Mac (device policy)"
            ));
        }
        Auth::NotDetermined => {}
    }

    // macOS kills a process that asks for capture access without a usage
    // string. Refuse instead of taking the whole editor down.
    if !has_usage_description(kind) {
        return Err(format!(
            "{what} permission cannot be requested: this build has no {usage_key} in its Info.plist"
        ));
    }
    let Some(media_type) = media_type(kind) else {
        return Err(format!("{what} capture is unavailable"));
    };

    let (answer_tx, answer_rx) = mpsc::channel::<bool>();
    let handler = RcBlock::new(move |granted: Bool| {
        let _ = answer_tx.send(granted.as_bool());
    });
    // SAFETY: valid media type; the block is copied by AVFoundation and only
    // sends on a channel, from whatever queue it is called on.
    unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(media_type, &handler) };

    loop {
        match answer_rx.recv_timeout(Duration::from_millis(100)) {
            Ok(true) => return Ok(()),
            Ok(false) => return Err(denied(kind)),
            Err(mpsc::RecvTimeoutError::Timeout) if cancelled() => {
                return Err(format!("{what} permission request abandoned"));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                // The handler was dropped without being called.
                return match status(kind) {
                    Auth::Authorized => Ok(()),
                    _ => Err(denied(kind)),
                };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_query_never_blocks_or_prompts() {
        // Whatever the answer is on this machine, asking is side-effect free.
        for kind in [MediaKind::Audio, MediaKind::Video] {
            let first = status(kind);
            assert_eq!(status(kind), first);
        }
    }

    #[test]
    fn a_binary_without_an_info_plist_has_no_usage_strings() {
        // Test binaries carry no Info.plist, which is exactly the situation
        // `ensure` must refuse to prompt in.
        assert!(!has_usage_description(MediaKind::Audio));
        assert!(!has_usage_description(MediaKind::Video));
    }

    #[test]
    fn denial_message_names_the_settings_pane() {
        assert_eq!(
            denied(MediaKind::Audio),
            "Microphone access denied \u{2014} enable it in System Settings \u{203a} Privacy & Security \u{203a} Microphone"
        );
        assert!(denied(MediaKind::Video).starts_with("Camera access denied"));
    }
}
