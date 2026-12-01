//! Microphone / camera authorisation on systems that have none to ask for
//! (Linux): whoever can open the device may use it.

use crate::MediaKind;

/// What the system currently allows this process to capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Auth {
    Authorized,
    /// The user said no. Never reported on this platform.
    Denied,
    /// Blocked by device policy. Never reported on this platform.
    Restricted,
    /// Never asked. Never reported on this platform.
    NotDetermined,
}

/// Current microphone (`Audio`) or camera (`Video`) authorisation: always
/// [`Auth::Authorized`], because there is no permission to withhold. Whether
/// a device can actually be opened shows when capture is turned on.
pub fn status(_kind: MediaKind) -> Auth {
    Auth::Authorized
}

/// Nothing to ask for.
pub(crate) fn ensure(_kind: MediaKind, _cancelled: &dyn Fn() -> bool) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_stands_between_the_process_and_its_devices() {
        for kind in [MediaKind::Audio, MediaKind::Video] {
            assert_eq!(status(kind), Auth::Authorized);
            assert_eq!(ensure(kind, &|| true), Ok(()));
        }
    }
}
