//! The event records captured at each layer of the input stack.
//!
//! Every timestamp is **nanoseconds of system uptime** (see [`crate::clock`]).
//! On macOS all three layers report on that clock natively, which is what
//! makes cross-layer matching exact rather than a guess. On Linux the device
//! layer does too; the application layer is stamped when the toolkit hands
//! the key over.
//!
//! The records keep the names of the macOS stack they were first written
//! for. What each one holds on Linux is noted on the type.

use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Monotonic id assigned by the [`crate::EventLog`] when an event is recorded.
/// Unique across all layers for the lifetime of the process.
pub type Seq = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum KeyPhase {
    Down,
    Up,
    /// A modifier key changed state (shift, cmd, ...). Carries no text.
    FlagsChanged,
}

/// A physical (or virtual) keyboard: as IOKit describes it on macOS, as
/// evdev and sysfs describe it on Linux.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HidDevice {
    /// macOS: IORegistry entry id. Linux: the kernel's input device number
    /// (the `N` of `/sys/class/input/inputN`). Either way it is stable for as
    /// long as the device stays attached and not reused afterwards.
    pub registry_id: u64,
    pub vendor_id: u32,
    pub product_id: u32,
    pub product: String,
    pub manufacturer: String,
    /// macOS: e.g. "SPI" / "FIFO" (built-in), "USB", "Bluetooth",
    /// "Bluetooth Low Energy", "Virtual". Linux: the bus the device says it
    /// is on ("USB", "Bluetooth", "PS/2", "I2C", ...).
    pub transport: String,
    pub location_id: u32,
    /// macOS: `kIOHIDBuiltInKey`. Linux: the device sits on a bus only a
    /// machine's own keyboard uses (PS/2, I2C, SPI). True for the laptop's
    /// own keyboard.
    pub built_in: bool,
    /// The device is known to be software: on Linux, one created through
    /// `/dev/uinput` (a key remapper, an injector such as `ydotool`). Such a
    /// device may claim any bus and any vendor, which is why this is decided
    /// from where the kernel keeps it, not from what it says about itself.
    /// A report from it does not vouch for a physical key press. Never set
    /// on macOS, where a virtual HID driver cannot be told apart.
    #[serde(default)]
    pub virtual_device: bool,
}

/// Layer 0: one key transition reported by a keyboard device: to IOKit HID
/// on macOS, to the kernel input layer (evdev) on Linux. Events posted to
/// the window server or compositor (`CGEventPost`, XTEST, a Wayland virtual
/// keyboard, a remote-desktop portal) never appear here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HidKeyEvent {
    pub seq: Seq,
    /// macOS: `IOHIDValueGetTimeStamp`. Linux: the kernel's timestamp on the
    /// `input_event`. Nanoseconds of uptime.
    pub uptime_ns: u64,
    /// Always 0x07 (Keyboard/Keypad) for the events we keep.
    pub usage_page: u32,
    /// HID usage id, 0x04 ('a') ..= 0xE7 (right GUI). On Linux it is
    /// translated back from the evdev key code (see [`crate::keymap`]).
    pub usage: u32,
    pub pressed: bool,
    pub device: Arc<HidDevice>,
}

/// The fields of a Quartz `CGEvent` that say where a keyboard event came from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CgKeyFields {
    /// `CGEventGetTimestamp`, converted to nanoseconds of uptime.
    pub uptime_ns: u64,
    /// `CGEventGetFlags`.
    pub flags: u64,
    /// `kCGKeyboardEventAutorepeat`.
    pub autorepeat: bool,
    /// `kCGKeyboardEventKeyboardType`.
    pub keyboard_type: i64,
    /// `kCGEventSourceStateID`: 1 = HID system state (hardware),
    /// 0 = combined session state, -1 = private. Synthetic events usually are not 1.
    pub source_state_id: i64,
    /// `kCGEventSourceUnixProcessID`: 0 for hardware, the posting pid for injected events.
    pub source_pid: i64,
    /// `kCGEventSourceUserID`.
    pub source_uid: i64,
    /// `kCGEventSourceUserData`: free-form tag injectors sometimes set.
    pub source_user_data: i64,
}

/// Layer 1: a keyboard event observed by a listen-only `CGEventTap` at the
/// HID tap point, i.e. as the window server receives it and before it is
/// routed to any application. macOS only: Linux has no such layer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TapKeyEvent {
    pub seq: Seq,
    pub phase: KeyPhase,
    /// macOS virtual keycode (`kVK_*`).
    pub keycode: u16,
    pub cg: CgKeyFields,
}

impl TapKeyEvent {
    pub fn uptime_ns(&self) -> u64 {
        self.cg.uptime_ns
    }
}

/// Layer 2: the key event delivered to this application. On macOS the
/// `NSEvent` from AppKit; on Linux what the UI toolkit reported through
/// [`crate::Capture::toolkit_key_down`] / [`crate::Capture::toolkit_key_up`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppKeyEvent {
    pub seq: Seq,
    pub phase: KeyPhase,
    /// macOS virtual keycode (`kVK_*`), which is this crate's name for a key
    /// at this layer on every platform. On Linux it is looked up from the
    /// toolkit's key name, or [`crate::keymap::KEYCODE_UNKNOWN`].
    pub keycode: u16,
    /// macOS: `NSEvent.timestamp`, converted to nanoseconds of uptime.
    /// Linux: when the toolkit reported the event.
    pub uptime_ns: u64,
    /// `NSEvent.modifierFlags` (0 on Linux).
    pub modifier_flags: u64,
    /// `NSEvent.characters` (None for `FlagsChanged`).
    pub characters: Option<String>,
    pub characters_ignoring_modifiers: Option<String>,
    pub is_repeat: bool,
    pub window_number: i64,
    /// Fields of the `CGEvent` backing this `NSEvent`, when it has one.
    /// Available without any permission, so on macOS it is the one
    /// provenance signal we always have. `None` on Linux, where the
    /// compositor passes nothing of the kind on to applications.
    pub cg: Option<CgKeyFields>,
}

impl AppKeyEvent {
    /// The best timestamp for matching against the tap layer: the backing
    /// CGEvent's own timestamp when present (bit-identical to what the tap
    /// saw), otherwise the NSEvent timestamp.
    pub fn match_ns(&self) -> u64 {
        self.cg.as_ref().map_or(self.uptime_ns, |cg| cg.uptime_ns)
    }
}

/// Whether this process may observe the keyboard below the application.
///
/// macOS: Input Monitoring (TCC `ListenEvent`), which both the HID and the
/// event-tap layer require. Linux: read access to the keyboards' device
/// nodes in `/dev/input`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Access {
    Granted,
    Denied,
    /// Never asked. macOS only: Linux has no prompt to have asked with.
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayerState {
    Active,
    /// Not running, with a human-readable reason.
    Inactive(String),
    /// This platform has no such layer, with a human-readable reason.
    /// Nothing the user does will start it.
    Unsupported(String),
}

impl LayerState {
    pub fn is_active(&self) -> bool {
        matches!(self, LayerState::Active)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptureStatus {
    pub access: Access,
    pub hid: LayerState,
    pub tap: LayerState,
    pub app: LayerState,
}
