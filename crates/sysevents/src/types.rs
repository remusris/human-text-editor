//! The event records captured at each layer of the input stack.
//!
//! Every timestamp is **nanoseconds of system uptime** on the
//! `mach_absolute_time` clock (see [`crate::clock`]). All three layers report
//! on that clock natively, which is what makes cross-layer matching exact
//! rather than a guess.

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

/// A physical (or virtual) HID keyboard, as IOKit describes it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HidDevice {
    /// IORegistry entry id. Stable for as long as the device stays attached.
    pub registry_id: u64,
    pub vendor_id: u32,
    pub product_id: u32,
    pub product: String,
    pub manufacturer: String,
    /// e.g. "SPI" / "FIFO" (built-in), "USB", "Bluetooth", "Bluetooth Low Energy", "Virtual".
    pub transport: String,
    pub location_id: u32,
    /// `kIOHIDBuiltInKey`: true for the laptop's own keyboard.
    pub built_in: bool,
}

/// Layer 0: one key transition reported by a keyboard device to IOKit HID.
/// Synthetic events posted with `CGEventPost` never appear here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HidKeyEvent {
    pub seq: Seq,
    /// `IOHIDValueGetTimeStamp`, converted to nanoseconds.
    pub uptime_ns: u64,
    /// Always 0x07 (Keyboard/Keypad) for the events we keep.
    pub usage_page: u32,
    /// HID usage id, 0x04 ('a') ..= 0xE7 (right GUI).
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
/// routed to any application.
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

/// Layer 2: the `NSEvent` AppKit delivered to this application.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppKeyEvent {
    pub seq: Seq,
    pub phase: KeyPhase,
    pub keycode: u16,
    /// `NSEvent.timestamp`, converted to nanoseconds of uptime.
    pub uptime_ns: u64,
    /// `NSEvent.modifierFlags`.
    pub modifier_flags: u64,
    /// `NSEvent.characters` (None for `FlagsChanged`).
    pub characters: Option<String>,
    pub characters_ignoring_modifiers: Option<String>,
    pub is_repeat: bool,
    pub window_number: i64,
    /// Fields of the `CGEvent` backing this `NSEvent`, when it has one.
    /// Available without any permission, so it is the one provenance signal
    /// we always have.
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

/// Whether the user has granted Input Monitoring (TCC `ListenEvent`), which
/// both the HID and the event-tap layer require.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Access {
    Granted,
    Denied,
    /// Never asked.
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayerState {
    Active,
    /// Not running, with a human-readable reason.
    Inactive(String),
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
