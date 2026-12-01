//! Layer 0: key transitions straight from keyboard devices, via evdev
//! (`/dev/input/event*`).
//!
//! This is the lowest point user space can observe without parsing raw HID
//! reports: the kernel's input layer, one stream of key events per device,
//! each stamped by the kernel. Events injected above the kernel (XTEST, a
//! Wayland virtual keyboard, a remote-desktop portal) never reach it. Events
//! injected *into* the kernel through `/dev/uinput` do, as a device of their
//! own, which [`describe`] recognises by where the kernel keeps it.
//!
//! Reading a device needs read permission on its node, which is normally
//! reserved for root and the `input` group. Nothing here tries to obtain it:
//! keyboards that cannot be opened are counted, and picked up as soon as
//! they can be.

use crate::clock;
use crate::keymap;
use crate::log::EventLog;
use crate::types::HidDevice;
use std::collections::HashSet;
use std::ffi::CString;
use std::fs;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

const DEV_INPUT: &str = "/dev/input";
const SYS_CLASS_INPUT: &str = "/sys/class/input";
/// Where the kernel puts input devices that have no parent device, which is
/// what a device created through `/dev/uinput` is.
const SYS_UINPUT_PARENT: &str = "/sys/devices/virtual/input";

/// Without inotify, how often `/dev/input` is looked at again.
const RESCAN_POLL_MS: libc::c_int = 2_000;

const EV_KEY: u16 = 0x01;
/// `KEY_MAX` is 0x2ff: the key bitmap is 0x300 bits.
const KEY_BITMAP_BYTES: usize = 0x300 / 8;

/// `struct input_event` as evdev writes it on every Linux ABI we build for:
/// two native words of time, then type, code and value.
#[repr(C)]
#[derive(Clone, Copy)]
struct InputEvent {
    sec: libc::c_ulong,
    usec: libc::c_ulong,
    kind: u16,
    code: u16,
    value: i32,
}

/// `struct input_id`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct InputId {
    bustype: u16,
    vendor: u16,
    product: u16,
    version: u16,
}

/// evdev ioctl request numbers (`linux/input.h`), built the way `_IOC` does.
mod request {
    #[cfg(any(
        target_arch = "mips",
        target_arch = "mips64",
        target_arch = "powerpc",
        target_arch = "powerpc64",
        target_arch = "sparc",
        target_arch = "sparc64"
    ))]
    const LAYOUT: (u32, u32, u32) = (13, 2, 4); // size bits, _IOC_READ, _IOC_WRITE
    #[cfg(not(any(
        target_arch = "mips",
        target_arch = "mips64",
        target_arch = "powerpc",
        target_arch = "powerpc64",
        target_arch = "sparc",
        target_arch = "sparc64"
    )))]
    const LAYOUT: (u32, u32, u32) = (14, 2, 1);

    const fn ioc(direction: u32, number: u32, size: usize) -> libc::Ioctl {
        let (size_bits, _, _) = LAYOUT;
        ((direction << (16 + size_bits)) | ((size as u32) << 16) | ((b'E' as u32) << 8) | number)
            as libc::Ioctl
    }

    /// `EVIOCGID`: read the device's `struct input_id`.
    pub(super) const fn id() -> libc::Ioctl {
        ioc(LAYOUT.1, 0x02, size_of::<super::InputId>())
    }

    /// `EVIOCGNAME(len)`.
    pub(super) const fn name(len: usize) -> libc::Ioctl {
        ioc(LAYOUT.1, 0x06, len)
    }

    /// `EVIOCGBIT(event_type, len)`: which codes of that type the device has.
    pub(super) const fn bits(event_type: u16, len: usize) -> libc::Ioctl {
        ioc(LAYOUT.1, 0x20 + event_type as u32, len)
    }

    /// `EVIOCSCLOCKID`: choose the clock this open file's events are stamped on.
    pub(super) const fn set_clock() -> libc::Ioctl {
        ioc(LAYOUT.2, 0xA0, size_of::<libc::c_int>())
    }
}

/// What the reader currently has, for [`super::Platform`] to report.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Snapshot {
    /// Keyboards open and being read.
    pub(crate) keyboards: usize,
    /// Keyboards that exist but may not be opened by this user.
    pub(crate) unreadable: usize,
    /// `/dev/input` itself could not be looked at.
    pub(crate) error: Option<String>,
}

struct Shared {
    snapshot: Mutex<Snapshot>,
    stop: AtomicBool,
}

impl Shared {
    fn publish(&self, snapshot: Snapshot) {
        *self.snapshot.lock().unwrap_or_else(|e| e.into_inner()) = snapshot;
    }
}

/// The thread reading every keyboard. Stops and joins on drop.
pub(crate) struct Reader {
    shared: Arc<Shared>,
    wake: Arc<OwnedFd>,
    join: Option<JoinHandle<()>>,
}

impl Reader {
    /// Open the keyboards that can be opened and start reading them.
    ///
    /// The first look at `/dev/input` happens here, on the caller's thread,
    /// so [`Reader::snapshot`] is meaningful as soon as this returns.
    pub(crate) fn spawn(log: Arc<EventLog>) -> Result<Self, String> {
        // SAFETY: plain syscall; the result is checked before it is owned.
        let wake = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
        if wake < 0 {
            return Err(format!("eventfd failed: {}", io::Error::last_os_error()));
        }
        // SAFETY: `wake` is a freshly created descriptor nothing else owns.
        let wake = Arc::new(unsafe { OwnedFd::from_raw_fd(wake) });

        let mut keyboards = Keyboards::new(log, DEV_INPUT.into(), SYS_CLASS_INPUT.into());
        let shared = Arc::new(Shared {
            snapshot: Mutex::new(keyboards.scan()),
            stop: AtomicBool::new(false),
        });

        let thread_shared = shared.clone();
        let thread_wake = wake.clone();
        let join = thread::Builder::new()
            .name("hte-evdev".into())
            .spawn(move || run(keyboards, &thread_shared, &thread_wake))
            .map_err(|e| format!("could not spawn the evdev thread: {e}"))?;
        Ok(Self {
            shared,
            wake,
            join: Some(join),
        })
    }

    pub(crate) fn snapshot(&self) -> Snapshot {
        self.shared
            .snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Look at `/dev/input` again soon (a keyboard may have become readable).
    pub(crate) fn rescan(&self) {
        self.wake_thread();
    }

    fn wake_thread(&self) {
        let one = 1u64.to_ne_bytes();
        // SAFETY: writes 8 bytes from a live buffer to our own eventfd. A
        // failure (counter saturated) means a wake-up is already pending.
        unsafe { libc::write(self.wake.as_raw_fd(), one.as_ptr().cast(), one.len()) };
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.wake_thread();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

/// Body of the evdev thread: wait for key events, hot-plug notifications and
/// wake-ups, until told to stop.
fn run(mut keyboards: Keyboards, shared: &Shared, wake: &OwnedFd) {
    let watch = Watch::new(&keyboards.dev_dir);
    // Anything plugged in between the first look and the watch starting.
    shared.publish(keyboards.scan());
    while !shared.stop.load(Ordering::Acquire) {
        let mut fds = vec![pollfd(wake.as_raw_fd())];
        if let Some(watch) = &watch {
            fds.push(pollfd(watch.fd.as_raw_fd()));
        }
        let first_device = fds.len();
        fds.extend(keyboards.open.iter().map(|k| pollfd(k.fd.as_raw_fd())));

        let timeout = if watch.is_some() { -1 } else { RESCAN_POLL_MS };
        // SAFETY: `fds` is a live array of `fds.len()` pollfd structs.
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
        if ready < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            // Nothing sensible to wait on any more; do not spin.
            shared.publish(Snapshot {
                error: Some(format!("poll failed: {}", io::Error::last_os_error())),
                ..Snapshot::default()
            });
            return;
        }

        // Devices first, so one that just vanished is dropped before the
        // directory is looked at again.
        let mut gone = Vec::new();
        for (keyboard, fd) in keyboards.open.iter().zip(&fds[first_device..]) {
            if fd.revents == 0 {
                continue;
            }
            if !keyboard.drain(&keyboards.log) {
                gone.push(keyboard.node.clone());
            }
        }
        let mut rescan = ready == 0 || !gone.is_empty();
        keyboards.open.retain(|k| !gone.contains(&k.node));

        if fds[0].revents != 0 {
            drain_counter(wake.as_raw_fd());
            rescan = true;
        }
        if let Some(watch) = &watch
            && fds[1].revents != 0
        {
            rescan |= watch.drain();
        }
        if rescan && !shared.stop.load(Ordering::Acquire) {
            shared.publish(keyboards.scan());
        }
    }
}

fn pollfd(fd: RawFd) -> libc::pollfd {
    libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    }
}

/// Reset an eventfd's counter.
fn drain_counter(fd: RawFd) {
    let mut count = [0u8; 8];
    // SAFETY: reads at most 8 bytes into a live 8-byte buffer.
    unsafe { libc::read(fd, count.as_mut_ptr().cast(), count.len()) };
}

/// An inotify watch on `/dev/input`: devices coming, going, and changing
/// owner or mode (which is how a node becomes readable after it appears).
struct Watch {
    fd: OwnedFd,
}

impl Watch {
    fn new(dir: &Path) -> Option<Self> {
        let path = CString::new(dir.as_os_str().as_bytes()).ok()?;
        // SAFETY: plain syscall; the result is checked before it is owned.
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if fd < 0 {
            return None;
        }
        // SAFETY: `fd` is a freshly created descriptor nothing else owns.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        let mask = libc::IN_CREATE | libc::IN_DELETE | libc::IN_ATTRIB | libc::IN_MOVED_TO;
        // SAFETY: `path` is a valid NUL-terminated string for the call.
        let added = unsafe { libc::inotify_add_watch(fd.as_raw_fd(), path.as_ptr(), mask) };
        (added >= 0).then_some(Self { fd })
    }

    /// Consume pending notifications. True if any concerns an event node.
    fn drain(&self) -> bool {
        const HEADER: usize = size_of::<libc::inotify_event>();
        let mut relevant = false;
        let mut buffer = [0u8; 4096];
        loop {
            // SAFETY: reads at most `buffer.len()` bytes into a live buffer.
            let n = unsafe {
                libc::read(
                    self.fd.as_raw_fd(),
                    buffer.as_mut_ptr().cast(),
                    buffer.len(),
                )
            };
            if n <= 0 {
                return relevant;
            }
            let mut rest = &buffer[..n as usize];
            while rest.len() >= HEADER {
                // The header's last field is the length of the name after it.
                let len = u32::from_ne_bytes(rest[HEADER - 4..HEADER].try_into().unwrap()) as usize;
                let Some(name) = rest.get(HEADER..HEADER + len) else {
                    break;
                };
                // A notification with no name is about the directory itself
                // (or says the queue overflowed): look again to be safe.
                relevant |= len == 0 || name.starts_with(b"event");
                rest = &rest[HEADER + len..];
            }
        }
    }
}

/// One open keyboard.
struct Keyboard {
    fd: OwnedFd,
    /// File name in `/dev/input`, e.g. `event3`.
    node: String,
    info: Arc<HidDevice>,
    /// The device would not switch clocks: its events carry wall-clock time.
    wall_clock: bool,
}

impl Keyboard {
    /// Record every key transition that is waiting to be read. False once
    /// the device is gone (unplugged, or its node revoked).
    fn drain(&self, log: &EventLog) -> bool {
        let mut events = [InputEvent {
            sec: 0,
            usec: 0,
            kind: 0,
            code: 0,
            value: 0,
        }; 64];
        loop {
            // SAFETY: reads at most the size of `events` into it; any bit
            // pattern is a valid `InputEvent`.
            let n = unsafe {
                libc::read(
                    self.fd.as_raw_fd(),
                    events.as_mut_ptr().cast(),
                    size_of_val(&events),
                )
            };
            if n < 0 {
                return match io::Error::last_os_error().kind() {
                    io::ErrorKind::WouldBlock => true,
                    io::ErrorKind::Interrupted => continue,
                    _ => false, // ENODEV: unplugged
                };
            }
            if n == 0 {
                return false;
            }
            for event in &events[..n as usize / size_of::<InputEvent>()] {
                if let Some((uptime_ns, usage, pressed)) = decode(event, self.wall_clock) {
                    log.record_hid(
                        uptime_ns,
                        keymap::USAGE_PAGE_KEYBOARD,
                        usage,
                        pressed,
                        self.info.clone(),
                    );
                }
            }
        }
    }
}

/// The key transition in `event`, if it is one: (uptime ns, HID usage, pressed).
///
/// Everything else a keyboard sends is dropped here: sync markers, scan
/// codes, LEDs, keys with no HID keyboard usage (media keys), and the
/// kernel's own auto-repeat (value 2), which is not a transition.
fn decode(event: &InputEvent, wall_clock: bool) -> Option<(u64, u32, bool)> {
    if event.kind != EV_KEY {
        return None;
    }
    let pressed = match event.value {
        0 => false,
        1 => true,
        _ => return None,
    };
    let usage = keymap::usage_for_evdev_code(event.code)?;
    // The fields are native words: 32 bits wide on 32-bit targets.
    #[allow(clippy::unnecessary_cast)]
    let (sec, usec) = (event.sec as u64, event.usec as u64);
    let stamp = sec
        .saturating_mul(1_000_000_000)
        .saturating_add(usec.saturating_mul(1_000));
    let uptime_ns = if wall_clock {
        // What the wall clock is ahead of the uptime clock by, now.
        let ahead = clock::clock_ns(libc::CLOCK_REALTIME).saturating_sub(clock::uptime_ns());
        stamp.saturating_sub(ahead)
    } else {
        stamp
    };
    Some((uptime_ns, usage, pressed))
}

/// The set of keyboards being read, and how to find more.
struct Keyboards {
    log: Arc<EventLog>,
    dev_dir: PathBuf,
    sys_dir: PathBuf,
    open: Vec<Keyboard>,
}

impl Keyboards {
    fn new(log: Arc<EventLog>, dev_dir: PathBuf, sys_dir: PathBuf) -> Self {
        Self {
            log,
            dev_dir,
            sys_dir,
            open: Vec::new(),
        }
    }

    /// Bring `open` in line with the event nodes that exist now: open
    /// keyboards that are new (or newly readable), forget ones whose node is
    /// gone. Devices that are not keyboards are never opened.
    fn scan(&mut self) -> Snapshot {
        let entries = match fs::read_dir(&self.dev_dir) {
            Ok(entries) => entries,
            Err(error) => {
                self.open.clear();
                return Snapshot {
                    error: Some(format!("cannot read {}: {error}", self.dev_dir.display())),
                    ..Snapshot::default()
                };
            }
        };
        let nodes: HashSet<String> = entries
            .flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| name.starts_with("event"))
            .collect();
        self.open.retain(|k| nodes.contains(&k.node));

        let mut unreadable = 0;
        for node in &nodes {
            if self.open.iter().any(|k| &k.node == node) {
                continue;
            }
            // sysfs says what a device is without the device being opened.
            let known = sysfs_key_bitmap(&self.sys_dir.join(node));
            if known.as_deref().is_some_and(|keys| !types_text(keys)) {
                continue;
            }
            let fd = match open_node(&self.dev_dir.join(node)) {
                Ok(fd) => fd,
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                    // A keyboard, or a device nothing can be said about.
                    unreadable += 1;
                    continue;
                }
                Err(_) => continue, // vanished while we were looking
            };
            if known.is_none() && !ioctl_key_bitmap(&fd).is_some_and(|keys| types_text(&keys)) {
                continue;
            }
            self.open.push(Keyboard {
                wall_clock: !use_uptime_clock(&fd),
                info: Arc::new(describe(&fd, &self.sys_dir.join(node))),
                node: node.clone(),
                fd,
            });
        }
        Snapshot {
            keyboards: self.open.len(),
            unreadable,
            error: None,
        }
    }
}

fn open_node(path: &Path) -> io::Result<OwnedFd> {
    let path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    // SAFETY: `path` is a valid NUL-terminated string for the call.
    let fd = unsafe {
        libc::open(
            path.as_ptr(),
            libc::O_RDONLY | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` is a freshly opened descriptor nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// Have the kernel stamp this open file's events on the uptime clock.
fn use_uptime_clock(fd: &OwnedFd) -> bool {
    let clock: libc::c_int = libc::CLOCK_MONOTONIC;
    // SAFETY: the request reads one `c_int` from the pointer.
    unsafe { libc::ioctl(fd.as_raw_fd(), request::set_clock(), &clock) == 0 }
}

/// True if a device with this key bitmap has keys that type: anything on the
/// HID keyboard page other than a modifier. A power button, a lid switch or
/// a mouse has none; a numeric keypad does.
fn types_text(keys: &[u8]) -> bool {
    let has = |code: u16| {
        keys.get(code as usize / 8)
            .is_some_and(|byte| byte & (1 << (code % 8)) != 0)
    };
    keymap::evdev_codes()
        .filter(|code| keymap::usage_for_evdev_code(*code).is_some_and(|usage| usage < 0xE0))
        .any(has)
}

/// The device's key bitmap as the device itself reports it (bit `n` of the
/// result is key code `n`).
fn ioctl_key_bitmap(fd: &OwnedFd) -> Option<Vec<u8>> {
    let mut keys = vec![0u8; KEY_BITMAP_BYTES];
    // SAFETY: the request writes at most `keys.len()` bytes to the pointer.
    let n = unsafe {
        libc::ioctl(
            fd.as_raw_fd(),
            request::bits(EV_KEY, keys.len()),
            keys.as_mut_ptr(),
        )
    };
    (n >= 0).then_some(keys)
}

/// The same bitmap from `/sys/class/input/eventN/device/capabilities/key`,
/// which is world-readable. `None` if sysfs has no such file.
fn sysfs_key_bitmap(sys_node: &Path) -> Option<Vec<u8>> {
    let text = fs::read_to_string(sys_node.join("device/capabilities/key")).ok()?;
    parse_key_bitmap(&text)
}

/// sysfs prints a bitmap as hexadecimal machine words, most significant first.
fn parse_key_bitmap(text: &str) -> Option<Vec<u8>> {
    const WORD: usize = size_of::<libc::c_ulong>();
    let mut keys = Vec::new();
    for word in text.split_ascii_whitespace().rev() {
        let word = u64::from_str_radix(word, 16).ok()?;
        keys.extend_from_slice(&word.to_le_bytes()[..WORD]);
    }
    (!keys.is_empty()).then_some(keys)
}

/// Who a device is: what it says about itself, and where the kernel has it.
fn describe(fd: &OwnedFd, sys_node: &Path) -> HidDevice {
    let mut id = InputId::default();
    // SAFETY: the request writes one `InputId` to the pointer. On failure
    // `id` stays zeroed.
    unsafe { libc::ioctl(fd.as_raw_fd(), request::id(), &mut id) };

    let mut name = [0u8; 256];
    // SAFETY: the request writes at most `name.len()` bytes to the pointer.
    let n = unsafe { libc::ioctl(fd.as_raw_fd(), request::name(name.len()), name.as_mut_ptr()) };
    let name = &name[..(n.max(0) as usize).min(name.len())];
    let name = name.split(|byte| *byte == 0).next().unwrap_or_default();

    // `.../device` links to the input device's own directory under /sys/devices.
    let sys_device = fs::canonicalize(sys_node.join("device")).ok();
    let virtual_device = sys_device.as_deref().is_some_and(is_uinput);
    let registry_id = sys_device
        .as_deref()
        .and_then(input_number)
        .or_else(|| fd_device_number(fd))
        .unwrap_or(0);

    HidDevice {
        registry_id,
        vendor_id: id.vendor.into(),
        product_id: id.product.into(),
        product: String::from_utf8_lossy(name).into_owned(),
        manufacturer: sys_device
            .as_deref()
            .and_then(manufacturer)
            .unwrap_or_default(),
        transport: if virtual_device {
            "Virtual (uinput)".into()
        } else {
            bus_name(id.bustype)
        },
        location_id: 0,
        built_in: !virtual_device && is_internal_bus(id.bustype),
        virtual_device,
    }
}

/// True for an input device whose sysfs directory is directly under
/// `/sys/devices/virtual/input`: it has no parent, which is what a device
/// made through `/dev/uinput` looks like. (A Bluetooth LE keyboard is also
/// "virtual" to the kernel, but hangs off `virtual/misc/uhid`.)
fn is_uinput(sys_device: &Path) -> bool {
    sys_device.parent() == Some(Path::new(SYS_UINPUT_PARENT))
}

/// The `N` of a sysfs input device directory named `inputN`.
fn input_number(sys_device: &Path) -> Option<u64> {
    sys_device
        .file_name()?
        .to_str()?
        .strip_prefix("input")?
        .parse()
        .ok()
}

fn fd_device_number(fd: &OwnedFd) -> Option<u64> {
    let file = fs::File::from(fd.try_clone().ok()?);
    file.metadata().ok().map(|meta| meta.rdev())
}

/// The maker's name, which for a USB or Bluetooth keyboard is a few levels
/// up from the input device.
fn manufacturer(sys_device: &Path) -> Option<String> {
    sys_device
        .ancestors()
        .skip(1)
        .take(5)
        .find_map(|dir| fs::read_to_string(dir.join("manufacturer")).ok())
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
}

/// `BUS_*` from `linux/input.h`.
fn bus_name(bustype: u16) -> String {
    match bustype {
        0x01 => "PCI",
        0x03 => "USB",
        0x05 => "Bluetooth",
        0x06 => "Virtual",
        0x10 => "ISA",
        0x11 => "PS/2",
        0x18 => "I2C",
        0x19 => "Host",
        0x1C => "SPI",
        0x1D => "RMI",
        other => return format!("bus {other:#04x}"),
    }
    .into()
}

/// The buses a machine's own keyboard sits on.
fn is_internal_bus(bustype: u16) -> bool {
    matches!(bustype, 0x10 | 0x11 | 0x18 | 0x1C | 0x1D)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::HidKeyEvent;

    fn event(kind: u16, code: u16, value: i32, sec: u64, usec: u64) -> InputEvent {
        InputEvent {
            sec: sec as libc::c_ulong,
            usec: usec as libc::c_ulong,
            kind,
            code,
            value,
        }
    }

    fn bitmap(codes: &[u16]) -> Vec<u8> {
        let mut keys = vec![0u8; KEY_BITMAP_BYTES];
        for code in codes {
            keys[*code as usize / 8] |= 1 << (code % 8);
        }
        keys
    }

    #[test]
    fn request_numbers_match_the_kernel_headers() {
        // Values of the macros in linux/input.h on the common ABIs.
        if cfg!(any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "x86",
            target_arch = "arm",
            target_arch = "riscv64"
        )) {
            assert_eq!(request::id() as u64 & 0xFFFF_FFFF, 0x8008_4502);
            assert_eq!(request::name(256) as u64 & 0xFFFF_FFFF, 0x8100_4506);
            assert_eq!(request::bits(EV_KEY, 96) as u64 & 0xFFFF_FFFF, 0x8060_4521);
            assert_eq!(request::set_clock() as u64 & 0xFFFF_FFFF, 0x4004_45A0);
        }
        assert_eq!(
            size_of::<InputEvent>(),
            2 * size_of::<libc::c_ulong>() + 8,
            "struct input_event"
        );
    }

    #[test]
    fn only_key_transitions_of_typing_keys_are_decoded() {
        // KEY_A down at 12.000345 s of uptime.
        assert_eq!(
            decode(&event(EV_KEY, 30, 1, 12, 345), false),
            Some((12_000_345_000, 0x04, true))
        );
        assert_eq!(
            decode(&event(EV_KEY, 30, 0, 12, 400), false),
            Some((12_000_400_000, 0x04, false))
        );
        // The kernel's auto-repeat is not a transition.
        assert_eq!(decode(&event(EV_KEY, 30, 2, 13, 0), false), None);
        // EV_SYN, EV_MSC (scan code), a mouse button, a media key.
        assert_eq!(decode(&event(0, 0, 0, 12, 345), false), None);
        assert_eq!(decode(&event(4, 4, 0x7001E, 12, 345), false), None);
        assert_eq!(decode(&event(EV_KEY, 0x110, 1, 12, 345), false), None);
        assert_eq!(decode(&event(EV_KEY, 113, 1, 12, 345), false), None);
    }

    #[test]
    fn wall_clock_stamps_are_brought_onto_the_uptime_clock() {
        let wall_ns = clock::clock_ns(libc::CLOCK_REALTIME);
        let uptime_before = clock::uptime_ns();
        let stamped = event(
            EV_KEY,
            57,
            1,
            wall_ns / 1_000_000_000,
            wall_ns % 1_000_000_000 / 1_000,
        );
        let (uptime_ns, usage, pressed) = decode(&stamped, true).unwrap();
        assert_eq!((usage, pressed), (0x2C, true));
        // The stamp was truncated to microseconds and the two clocks were
        // read a moment apart; a few milliseconds covers both.
        assert!(
            uptime_ns.abs_diff(uptime_before) < 5_000_000,
            "{uptime_ns} vs {uptime_before}"
        );
    }

    #[test]
    fn a_keyboard_is_a_device_with_keys_that_type() {
        assert!(types_text(&bitmap(&[30, 44, 57]))); // letters and space
        assert!(types_text(&bitmap(&[79, 80, 96]))); // a numeric keypad
        assert!(!types_text(&bitmap(&[116]))); // KEY_POWER
        assert!(!types_text(&bitmap(&[0x110, 0x111, 0x112]))); // a mouse
        assert!(!types_text(&bitmap(&[42, 29]))); // modifiers alone
        assert!(!types_text(&[]));
    }

    #[test]
    fn sysfs_key_capabilities_parse_to_the_same_bitmap() {
        if size_of::<libc::c_ulong>() != 8 {
            return;
        }
        // A real "AT Translated Set 2 keyboard".
        let keyboard = "402000000 3803078f800d001 feffffdfffefffff fffffffffffffffe\n";
        let keys = parse_key_bitmap(keyboard).unwrap();
        assert!(types_text(&keys));
        let has = |code: usize| keys[code / 8] & (1 << (code % 8)) != 0;
        assert!(has(1) && has(30) && has(57) && has(111));
        assert!(!has(0));

        // A power button: KEY_POWER (116) only.
        let power = parse_key_bitmap("10000000000000 0").unwrap();
        assert!(power[116 / 8] & (1 << (116 % 8)) != 0);
        assert!(!types_text(&power));
        // A mouse: buttons 0x110..0x117 only.
        assert!(!types_text(&parse_key_bitmap("ff0000 0 0 0 0").unwrap()));

        assert_eq!(parse_key_bitmap(""), None);
        assert_eq!(parse_key_bitmap("xyz"), None);
    }

    #[test]
    fn a_uinput_device_is_told_apart_by_where_the_kernel_keeps_it() {
        let uinput = Path::new("/sys/devices/virtual/input/input23");
        let usb = Path::new(
            "/sys/devices/pci0000:00/0000:00:14.0/usb1/1-2/1-2:1.0/0003:046D:C31C.0001/input/input5",
        );
        let ps2 = Path::new("/sys/devices/platform/i8042/serio0/input/input3");
        let bluetooth_le =
            Path::new("/sys/devices/virtual/misc/uhid/0005:046D:B342.0005/input/input25");
        assert!(is_uinput(uinput));
        assert!(!is_uinput(usb) && !is_uinput(ps2) && !is_uinput(bluetooth_le));

        assert_eq!(input_number(uinput), Some(23));
        assert_eq!(input_number(usb), Some(5));
        assert_eq!(
            input_number(Path::new("/sys/devices/virtual/input/mice")),
            None
        );

        assert_eq!(bus_name(0x03), "USB");
        assert_eq!(bus_name(0x11), "PS/2");
        assert_eq!(bus_name(0x7F), "bus 0x7f");
        assert!(is_internal_bus(0x11) && !is_internal_bus(0x03) && !is_internal_bus(0x05));
    }

    /// A pipe stands in for an event node: `read` hands back the same bytes.
    fn pipe() -> (OwnedFd, OwnedFd) {
        let mut fds = [0; 2];
        // SAFETY: `fds` is a valid out-array of two descriptors.
        assert_eq!(
            unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) },
            0
        );
        // SAFETY: both descriptors were just created and are owned here only.
        unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) }
    }

    fn send(to: &OwnedFd, events: &[InputEvent]) {
        // SAFETY: writes the bytes of a live slice of plain-data structs.
        let n = unsafe { libc::write(to.as_raw_fd(), events.as_ptr().cast(), size_of_val(events)) };
        assert_eq!(n as usize, size_of_val(events));
    }

    #[test]
    fn a_keyboard_stream_is_recorded_until_the_device_goes_away() {
        let (read_end, write_end) = pipe();
        let log = EventLog::new();
        let keyboard = Keyboard {
            fd: read_end,
            node: "event3".into(),
            info: Arc::new(HidDevice {
                product: "Test Keyboard".into(),
                ..HidDevice::default()
            }),
            wall_clock: false,
        };

        // Nothing waiting is not an error.
        assert!(keyboard.drain(&log));
        assert_eq!(log.totals().hid, 0);

        // "h" down, sync, "h" up, sync, then a held key's auto-repeat.
        send(
            &write_end,
            &[
                event(4, 4, 0x7000B, 5, 100),
                event(EV_KEY, 35, 1, 5, 100),
                event(0, 0, 0, 5, 100),
                event(EV_KEY, 35, 0, 5, 80_100),
                event(0, 0, 0, 5, 80_100),
                event(EV_KEY, 35, 2, 5, 90_000),
            ],
        );
        assert!(keyboard.drain(&log));
        let seen: Vec<HidKeyEvent> = log.read(|view| view.hid.iter().cloned().collect());
        assert_eq!(seen.len(), 2);
        assert_eq!(
            (seen[0].uptime_ns, seen[0].usage, seen[0].pressed),
            (5_000_100_000, 0x0B, true)
        );
        assert_eq!(
            (seen[1].uptime_ns, seen[1].usage, seen[1].pressed),
            (5_080_100_000, 0x0B, false)
        );
        assert_eq!(seen[0].usage_page, keymap::USAGE_PAGE_KEYBOARD);
        assert_eq!(seen[0].device.product, "Test Keyboard");

        // More events than one read holds are all picked up.
        let burst: Vec<InputEvent> = (0..150)
            .map(|i| event(EV_KEY, 30, i % 2, 6, i as u64))
            .collect();
        send(&write_end, &burst);
        assert!(keyboard.drain(&log));
        assert_eq!(log.totals().hid, 152);

        // The other end closing is the device going away.
        drop(write_end);
        assert!(!keyboard.drain(&log));
    }

    #[test]
    fn scanning_opens_keyboards_only_and_counts_the_ones_it_may_not_read() {
        let root = std::env::temp_dir().join(format!(
            "hte-evdev-test-{}-{}",
            std::process::id(),
            clock::uptime_ns()
        ));
        let (dev, sys) = (root.join("dev"), root.join("sys"));
        let node = |name: &str, keys: &str, mode: u32| {
            use std::os::unix::fs::PermissionsExt;
            fs::create_dir_all(sys.join(name).join("device/capabilities")).unwrap();
            fs::write(sys.join(name).join("device/capabilities/key"), keys).unwrap();
            fs::create_dir_all(&dev).unwrap();
            fs::write(dev.join(name), b"").unwrap();
            fs::set_permissions(dev.join(name), fs::Permissions::from_mode(mode)).unwrap();
        };
        const KEYBOARD: &str = "402000000 3803078f800d001 feffffdfffefffff fffffffffffffffe";
        node("event0", "10000000000000 0", 0o600); // power button
        node("event1", KEYBOARD, 0o600);
        node("event2", "ff0000 0 0 0 0", 0o000); // a mouse nobody may read
        fs::write(dev.join("mice"), b"").unwrap();

        let mut keyboards = Keyboards::new(EventLog::new(), dev.clone(), sys.clone());
        if size_of::<libc::c_ulong>() == 8 {
            assert_eq!(
                keyboards.scan(),
                Snapshot {
                    keyboards: 1,
                    unreadable: 0,
                    error: None
                }
            );
            assert_eq!(keyboards.open[0].node, "event1");
            // Scanning again changes nothing and opens nothing twice.
            assert_eq!(keyboards.scan().keyboards, 1);
            assert_eq!(keyboards.open.len(), 1);

            // A second keyboard appears, unreadable (root reads anything, so
            // only a normal user can see this half).
            node("event7", KEYBOARD, 0o000);
            let unreadable = fs::File::open(dev.join("event7")).is_err();
            let snapshot = keyboards.scan();
            if unreadable {
                assert_eq!((snapshot.keyboards, snapshot.unreadable), (1, 1));
                // ... and becomes readable.
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(dev.join("event7"), fs::Permissions::from_mode(0o600)).unwrap();
                let snapshot = keyboards.scan();
                assert_eq!((snapshot.keyboards, snapshot.unreadable), (2, 0));
            }

            // Unplugged.
            fs::remove_file(dev.join("event1")).unwrap();
            let snapshot = keyboards.scan();
            assert!(keyboards.open.iter().all(|k| k.node != "event1"));
            assert_eq!(snapshot.keyboards, keyboards.open.len());
        }

        fs::remove_dir_all(&dev).unwrap();
        let snapshot = keyboards.scan();
        assert!(snapshot.error.is_some_and(|e| e.contains("cannot read")));
        assert!(keyboards.open.is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn hot_plug_notifications_are_noticed_only_for_event_nodes() {
        let dir = std::env::temp_dir().join(format!(
            "hte-evdev-watch-{}-{}",
            std::process::id(),
            clock::uptime_ns()
        ));
        fs::create_dir_all(&dir).unwrap();
        let watch = Watch::new(&dir).expect("inotify");
        assert!(!watch.drain(), "nothing has happened yet");

        fs::write(dir.join("mouse0"), b"").unwrap();
        fs::write(dir.join("js0"), b"").unwrap();
        assert!(!watch.drain(), "not event nodes");

        fs::write(dir.join("event9"), b"").unwrap();
        assert!(watch.drain());
        assert!(!watch.drain(), "consumed");

        // A change of mode is how a node becomes readable.
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir.join("event9"), fs::Permissions::from_mode(0o640)).unwrap();
        assert!(watch.drain());
        fs::remove_file(dir.join("event9")).unwrap();
        assert!(watch.drain());
        let _ = fs::remove_dir_all(&dir);
    }
}
