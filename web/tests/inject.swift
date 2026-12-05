// Type text into one application the way a program does: by posting key
// events to the system. No keyboard is involved.
//
//   inject <pid> <text> [--global] [--gap-ms N]
//
// Default: the events are addressed to <pid> only (CGEventPostToPid), so
// they cannot land anywhere else.
// --global: the events are posted to the session, as AppleScript, a text
// expander or a computer-use agent posts them, and go to whichever
// application is frontmost. Each one is posted only while <pid> is.
//
// The event source claims the hardware state, as a forger's would.

import AppKit
import CoreGraphics

let keycodes: [Character: CGKeyCode] = [
    "a": 0, "s": 1, "d": 2, "f": 3, "h": 4, "g": 5, "z": 6, "x": 7, "c": 8, "v": 9,
    "b": 11, "q": 12, "w": 13, "e": 14, "r": 15, "y": 16, "t": 17, "1": 18, "2": 19,
    "3": 20, "4": 21, "6": 22, "5": 23, "9": 25, "7": 26, "8": 28, "0": 29, "o": 31,
    "u": 32, "i": 34, "p": 35, "l": 37, "j": 38, "k": 40, "n": 45, "m": 46, " ": 49,
]

var args = Array(CommandLine.arguments.dropFirst())
let global = args.contains("--global")
args.removeAll { $0 == "--global" }
var gapMs: UInt32 = 60
if let i = args.firstIndex(of: "--gap-ms"), i + 1 < args.count {
    gapMs = UInt32(args[i + 1]) ?? gapMs
    args.removeSubrange(i...(i + 1))
}
guard args.count == 2, let pid = pid_t(args[0]) else {
    FileHandle.standardError.write("usage: inject <pid> <text> [--global] [--gap-ms N]\n".data(using: .utf8)!)
    exit(2)
}
let text = args[1]

guard CGPreflightPostEventAccess() else {
    print("{\"error\":\"posting events is not permitted (Accessibility)\"}")
    exit(4)
}

func frontmost() -> pid_t { NSWorkspace.shared.frontmostApplication?.processIdentifier ?? -1 }

/// Bring an application to the front. A background tool is not allowed to
/// do that by asking politely; Accessibility is.
func bringToFront(_ pid: pid_t) {
    NSRunningApplication(processIdentifier: pid)?.activate(options: [])
    AXUIElementSetAttributeValue(
        AXUIElementCreateApplication(pid), kAXFrontmostAttribute as CFString, kCFBooleanTrue)
}

let before = frontmost()
if global {
    bringToFront(pid)
    let deadline = Date().addingTimeInterval(3)
    while frontmost() != pid && Date() < deadline { usleep(50_000) }
}
// Hand the screen back to whatever had it.
defer { if global && before > 0 && before != pid { bringToFront(before) } }
if global && frontmost() != pid {
    print("{\"error\":\"the target never became frontmost\",\"frontmost\":\(frontmost())}")
    exit(3)
}
usleep(200_000)

let source = CGEventSource(stateID: .hidSystemState)
var posted = 0
/// When each key-down was posted, in microseconds of uptime: the clock the
/// keyboard's own reports are stamped on.
var postedAt: [UInt64] = []
for char in text {
    guard let keycode = keycodes[char] else { continue }
    for down in [true, false] {
        guard let event = CGEvent(keyboardEventSource: source, virtualKey: keycode, keyDown: down) else { continue }
        // A new event carries flags a key press does not (WebKit reads one
        // of them as "numeric keypad"). Clear them, as a careful forger would.
        event.flags = []
        if global {
            // Never type into anything but the target.
            guard frontmost() == pid else {
                print("{\"error\":\"the target lost focus\",\"posted\":\(posted)}")
                if before > 0 && before != pid { bringToFront(before) }
                exit(3)
            }
            event.post(tap: .cghidEventTap)
        } else {
            event.postToPid(pid)
        }
        if down { postedAt.append(clock_gettime_nsec_np(CLOCK_UPTIME_RAW) / 1000) }
        usleep(down ? 35_000 : gapMs * 1000)
    }
    posted += 1
}
print("{\"posted\":\(posted),\"posted_at_us\":\(postedAt),\"mode\":\"\(global ? "session" : "pid")\",\"injector_pid\":\(getpid()),\"frontmost\":\(frontmost())}")
