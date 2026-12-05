// The pre-roll / debounce state machine, with no I/O and no threads. A port
// of the desktop app's (`crates/media/src/segmenter.rs`); the comments there
// say why each rule is what it is.
//
// A segmenter is fed timestamped chunks of media in arrival order and key
// press times. It keeps the last `preRoll` of chunks in a ring. A key press
// opens a segment starting `preRoll` earlier (or at the oldest data it still
// has); each further key press moves the segment's deadline to
// `keyPress + debounce`. The first chunk that reaches the deadline closes it.

import Foundation

/// A piece of media covering `startNs..<endNs` on the uptime clock.
public protocol Chunk {
    var startNs: UInt64 { get }
    var endNs: UInt64 { get }
}

/// A segment that is done growing, ready to be written out.
public struct Closed<C: Chunk> {
    public var id: UInt64
    /// What every `ClipRef.offsetMs` handed out for this segment is relative to.
    public var startNs: UInt64
    /// Last key press + debounce, or where the data stopped if cut short.
    public var endNs: UInt64
    /// Ascending.
    public var keystrokesNs: [UInt64]
    /// In arrival order; every chunk overlaps `startNs..<endNs`.
    public var chunks: [C]

    public init(id: UInt64, startNs: UInt64, endNs: UInt64, keystrokesNs: [UInt64], chunks: [C]) {
        self.id = id
        self.startNs = startNs
        self.endNs = endNs
        self.keystrokesNs = keystrokesNs
        self.chunks = chunks
    }

    public var durationMs: UInt32 {
        nsToMs(endNs >= startNs ? endNs - startNs : 0)
    }

    public var keystrokeOffsetsMs: [UInt32] {
        keystrokesNs.map { nsToMs($0 >= startNs ? $0 - startNs : 0) }
    }
}

public func nsToMs(_ ns: UInt64) -> UInt32 {
    UInt32(min((ns &+ 500_000) / 1_000_000, UInt64(UInt32.max)))
}

public struct Segmenter<C: Chunk> {
    /// Extra history kept beyond the pre-roll, so that a key press stamped a
    /// little before the newest chunk still gets its full pre-roll.
    static var ringSlackNs: UInt64 { 250_000_000 }
    /// Longest a single segment may grow: unbroken typing never lets the
    /// debounce expire. The key press that crosses the cap starts a new one.
    static var maxSegmentNs: UInt64 { 30_000_000_000 }

    private let preRollNs: UInt64
    private let debounceNs: UInt64
    public private(set) var nextID: UInt64
    private var ring: [C] = []
    private var open: Open?

    private struct Open {
        var id: UInt64
        var startNs: UInt64
        var deadlineNs: UInt64
        var keystrokesNs: [UInt64]
        var chunks: [C]
    }

    public init(preRollNs: UInt64, debounceNs: UInt64, firstID: UInt64) {
        self.preRollNs = preRollNs
        self.debounceNs = debounceNs
        self.nextID = firstID
    }

    /// A key was pressed at `tNs`. Returns where it sits, and a previous
    /// segment it forced closed (the stream stalled, or the segment was full).
    public mutating func keystroke(_ tNs: UInt64) -> (clip: ClipRef, closed: Closed<C>?) {
        var closed: Closed<C>?
        if var current = open {
            let full = tNs >= current.startNs && tNs - current.startNs >= Segmenter.maxSegmentNs
            if tNs <= current.deadlineNs && !full {
                current.deadlineNs = max(current.deadlineNs, tNs + debounceNs)
                current.keystrokesNs.append(tNs)
                open = current
                let offset = tNs >= current.startNs ? tNs - current.startNs : 0
                return (ClipRef(segment: current.id, offsetMs: nsToMs(offset)), nil)
            }
            closed = closeAtDataEnd()
        }

        // Start one pre-roll back, but not before the data we still hold, and
        // never after the key press itself.
        let startNs: UInt64
        if let oldest = ring.first {
            let wanted = tNs >= preRollNs ? tNs - preRollNs : 0
            startNs = min(max(wanted, oldest.startNs), tNs)
        } else {
            startNs = tNs
        }
        let id = nextID
        // The first id comes from segments read from disk, so it can be the
        // largest there is; past it, ids repeat rather than trap.
        nextID = nextID.saturatingAdd(1)
        open = Open(
            id: id, startNs: startNs, deadlineNs: tNs + debounceNs, keystrokesNs: [tNs],
            chunks: ring.filter { $0.endNs > startNs }
        )
        return (ClipRef(segment: id, offsetMs: nsToMs(tNs - startNs)), closed)
    }

    /// New media arrived. Returns the open segment if this chunk completed it.
    public mutating func push(_ chunk: C) -> Closed<C>? {
        let newestEnd = chunk.endNs
        let keepNs = preRollNs + Segmenter.ringSlackNs
        ring.append(chunk)
        let stale = ring.prefix { $0.endNs &+ keepNs <= newestEnd }.count
        if stale > 0 { ring.removeFirst(stale) }

        guard var current = open else { return nil }
        if chunk.startNs >= current.deadlineNs {
            // Entirely after the segment.
            return close(at: nil)
        }
        if chunk.endNs > current.startNs {
            current.chunks.append(chunk)
            open = current
        }
        if newestEnd >= current.deadlineNs {
            return close(at: nil)
        }
        return nil
    }

    /// Close the open segment now, wherever its data ends.
    public mutating func flush() -> Closed<C>? {
        closeAtDataEnd()
    }

    /// Forget buffered pre-roll (the device was stopped).
    public mutating func clearRing() {
        ring.removeAll()
    }

    public var isOpen: Bool { open != nil }

    /// End time of the most recent chunk still buffered.
    public var newestNs: UInt64? { ring.last?.endNs }

    var ringCount: Int { ring.count }

    private mutating func closeAtDataEnd() -> Closed<C>? {
        guard let current = open else { return nil }
        let dataEnd = current.chunks.last?.endNs ?? current.startNs
        return close(at: min(max(dataEnd, current.startNs), current.deadlineNs))
    }

    /// `endNs` nil closes at the deadline.
    private mutating func close(at endNs: UInt64?) -> Closed<C>? {
        guard let current = open else { return nil }
        open = nil
        return Closed(
            id: current.id, startNs: current.startNs, endNs: endNs ?? current.deadlineNs,
            keystrokesNs: current.keystrokesNs.sorted(), chunks: current.chunks
        )
    }
}
