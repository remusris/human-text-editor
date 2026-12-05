import HTECore
import UIKit

/// Colours, following the system light/dark appearance. The same palette as
/// the desktop app (`crates/app/src/theme.rs`).
enum Theme {
    private static func dynamic(light: UInt32, dark: UInt32) -> UIColor {
        UIColor { traits in
            let hex = traits.userInterfaceStyle == .dark ? dark : light
            return UIColor(
                red: CGFloat((hex >> 16) & 0xFF) / 255, green: CGFloat((hex >> 8) & 0xFF) / 255,
                blue: CGFloat(hex & 0xFF) / 255, alpha: 1
            )
        }
    }

    static let ok = dynamic(light: 0x0F7B6C, dark: 0x4DAB9A)
    static let warn = dynamic(light: 0xB7791F, dark: 0xD9A441)
    static let bad = dynamic(light: 0xD44C47, dark: 0xE5675F)
    static let paste = dynamic(light: 0x7A54C7, dark: 0xA78BDA)
    static let neutral = dynamic(light: 0x91918E, dark: 0x7F7F7C)
    static let accent = dynamic(light: 0x2383E2, dark: 0x529CCA)

    /// The colour that stands for a provenance judgement everywhere in the UI.
    static func color(_ trust: Trust) -> UIColor {
        switch trust {
        case .hardware: return ok
        case .unverified: return warn
        case .touch: return accent
        case .pending: return neutral
        case .synthetic: return bad
        case .pasted: return paste
        case .noKeyEvent: return bad
        case .unknown: return neutral
        }
    }
}

/// `2026-11-30 19:52:03.123` in the local time zone.
func formatLocalTime(unixMs: UInt64, milliseconds: Bool = true) -> String {
    let formatter = DateFormatter()
    formatter.locale = Locale(identifier: "en_US_POSIX")
    formatter.dateFormat = milliseconds ? "yyyy-MM-dd HH:mm:ss.SSS" : "yyyy-MM-dd HH:mm:ss"
    return formatter.string(from: Date(timeIntervalSince1970: Double(unixMs) / 1000))
}
