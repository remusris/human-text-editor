// Finding where the members of a JSON object sit in a file, byte for byte.
//
// An export's signature covers the exact bytes of its payload as they appear
// in the file, so the payload has to be lifted out untouched before anything
// parses it. `JSONDecoder` gives values, not bytes; this gives the bytes.

import Foundation

enum JSONScanner {
    struct Malformed: Error, CustomStringConvertible {
        var description: String
    }

    /// The byte range of every member value of the object that `bytes` is,
    /// by key. Whitespace around a value is not part of its range.
    ///
    /// Stricter than JSON where being lenient would leave room for two
    /// readers to disagree about which bytes are the payload: a key may not
    /// repeat and may not use escapes.
    static func topLevelMembers(_ bytes: UnsafeBufferPointer<UInt8>) throws -> [String: Range<Int>] {
        var scanner = Scanner(bytes: bytes)
        var members: [String: Range<Int>] = [:]
        scanner.skipWhitespace()
        try scanner.expect(UInt8(ascii: "{"), "an object")
        scanner.skipWhitespace()
        if scanner.peek == UInt8(ascii: "}") {
            scanner.index += 1
        } else {
            while true {
                scanner.skipWhitespace()
                let key = try scanner.key()
                scanner.skipWhitespace()
                try scanner.expect(UInt8(ascii: ":"), "a colon after \"\(key)\"")
                scanner.skipWhitespace()
                let start = scanner.index
                try scanner.skipValue(depth: 0)
                if members.updateValue(start..<scanner.index, forKey: key) != nil {
                    throw Malformed(description: "duplicate field \"\(key)\"")
                }
                scanner.skipWhitespace()
                if scanner.peek == UInt8(ascii: ",") {
                    scanner.index += 1
                    continue
                }
                try scanner.expect(UInt8(ascii: "}"), "a comma or the end of the object")
                break
            }
        }
        scanner.skipWhitespace()
        if scanner.index != bytes.count {
            throw Malformed(description: "trailing characters after the object")
        }
        return members
    }

    private struct Scanner {
        let bytes: UnsafeBufferPointer<UInt8>
        var index = 0

        /// Far deeper than any export nests; a bound so that hostile input
        /// cannot exhaust the stack.
        static let maxDepth = 128

        var peek: UInt8? { index < bytes.count ? bytes[index] : nil }

        mutating func skipWhitespace() {
            while let byte = peek, byte == 0x20 || byte == 0x0A || byte == 0x0D || byte == 0x09 {
                index += 1
            }
        }

        mutating func expect(_ byte: UInt8, _ what: String) throws {
            guard peek == byte else {
                throw Malformed(description: "expected \(what) at byte \(index)")
            }
            index += 1
        }

        /// A member name. Leaves the index after its closing quote.
        mutating func key() throws -> String {
            let start = index + 1
            try skipString()
            let raw = UnsafeBufferPointer(rebasing: bytes[start..<(index - 1)])
            if raw.contains(UInt8(ascii: "\\")) {
                throw Malformed(description: "a field name uses escapes")
            }
            guard let key = String(bytes: raw, encoding: .utf8) else {
                throw Malformed(description: "a field name is not UTF-8")
            }
            return key
        }

        mutating func skipString() throws {
            try expect(UInt8(ascii: "\""), "a string")
            while let byte = peek {
                index += 1
                if byte == UInt8(ascii: "\"") { return }
                if byte == UInt8(ascii: "\\") { index += 1 }
            }
            throw Malformed(description: "unterminated string")
        }

        mutating func skipValue(depth: Int) throws {
            guard depth < Scanner.maxDepth else {
                throw Malformed(description: "nested too deeply")
            }
            guard let first = peek else {
                throw Malformed(description: "unexpected end of file")
            }
            switch first {
            case UInt8(ascii: "\""):
                try skipString()
            case UInt8(ascii: "{"), UInt8(ascii: "["):
                let close = first == UInt8(ascii: "{") ? UInt8(ascii: "}") : UInt8(ascii: "]")
                index += 1
                skipWhitespace()
                if peek == close {
                    index += 1
                    return
                }
                while true {
                    skipWhitespace()
                    if first == UInt8(ascii: "{") {
                        try skipString()
                        skipWhitespace()
                        try expect(UInt8(ascii: ":"), "a colon")
                        skipWhitespace()
                    }
                    try skipValue(depth: depth + 1)
                    skipWhitespace()
                    if peek == UInt8(ascii: ",") {
                        index += 1
                        continue
                    }
                    try expect(close, "a comma or a closing bracket")
                    return
                }
            default:
                // A number or a literal: up to the next delimiter. Whether it
                // is a valid one is for the parser that reads the value.
                let start = index
                while let byte = peek, !Scanner.endsScalar(byte) { index += 1 }
                if index == start {
                    throw Malformed(description: "expected a value at byte \(index)")
                }
            }
        }

        static func endsScalar(_ byte: UInt8) -> Bool {
            switch byte {
            case UInt8(ascii: ","), UInt8(ascii: "}"), UInt8(ascii: "]"), UInt8(ascii: ":"),
                UInt8(ascii: "\""), UInt8(ascii: "{"), UInt8(ascii: "["),
                0x20, 0x0A, 0x0D, 0x09:
                return true
            default:
                return false
            }
        }
    }
}
