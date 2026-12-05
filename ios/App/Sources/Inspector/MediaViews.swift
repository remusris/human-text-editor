import AVFoundation
import HTECore
import UIKit

/// Plays a slice of an audio segment.
@MainActor
final class ClipPlayer {
    private(set) var isPlaying = false {
        didSet { if isPlaying != oldValue { onChange?() } }
    }

    var onChange: (() -> Void)?
    private var player: AVAudioPlayer?
    private var stopTask: Task<Void, Never>?

    /// Play `fromMs..<toMs` of a WAV file. Returns why not, if it cannot.
    func play(_ wav: Data, fromMs: UInt32, toMs: UInt32) -> String? {
        stop()
        do {
            let session = AVAudioSession.sharedInstance()
            // While the microphone is on the session is already set up for
            // both. Otherwise: play, and not only when the ringer is on.
            if session.category != .playAndRecord {
                try session.setCategory(.playback)
                try session.setActive(true)
            }
            let player = try AVAudioPlayer(data: wav)
            player.currentTime = Double(fromMs) / 1000
            guard player.play() else { return "The recording could not be played." }
            self.player = player
            isPlaying = true
            let length = Double(toMs > fromMs ? toMs - fromMs : 0) / 1000
            stopTask = Task { [weak self] in
                try? await Task.sleep(for: .seconds(length))
                if !Task.isCancelled { self?.stop() }
            }
            return nil
        } catch {
            return "Could not play audio: \(error.localizedDescription)"
        }
    }

    func stop() {
        stopTask?.cancel()
        stopTask = nil
        player?.stop()
        player = nil
        isPlaying = false
    }
}

/// A plot of one media segment against time, with the slice that belongs to
/// the key press shaded and a line at every key press in the segment. What
/// is plotted between the two is the subclass's.
class SegmentPlotView: UIView {
    var durationMs: UInt32 = 1
    var marksMs: [UInt32] = []
    var keyMs: UInt32 = 0
    /// The part of the segment that belongs to the key press.
    var slice: (from: UInt32, to: UInt32) = (0, 0)

    init(height: CGFloat) {
        super.init(frame: .zero)
        backgroundColor = .secondarySystemGroupedBackground
        layer.cornerRadius = 6
        layer.masksToBounds = true
        contentMode = .redraw
        isAccessibilityElement = true
        translatesAutoresizingMaskIntoConstraints = false
        heightAnchor.constraint(equalToConstant: height).isActive = true
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) is not used")
    }

    func x(_ ms: CGFloat) -> CGFloat {
        bounds.width * min(max(ms / CGFloat(max(durationMs, 1)), 0), 1)
    }

    /// Between the shading and the key press lines.
    func drawContent() {}

    override func draw(_ rect: CGRect) {
        tintColor.withAlphaComponent(0.14).setFill()
        UIRectFillUsingBlendMode(
            CGRect(x: x(CGFloat(slice.from)), y: 0, width: x(CGFloat(slice.to)) - x(CGFloat(slice.from)), height: bounds.height),
            .normal
        )
        drawContent()
        for mark in marksMs {
            // The key press being inspected stands out.
            let thisKey = mark == keyMs
            (thisKey ? tintColor : UIColor.tertiaryLabel)?.setFill()
            UIRectFill(CGRect(x: x(CGFloat(mark)), y: 0, width: thisKey ? 2 : 1, height: bounds.height))
        }
    }
}

/// The audio around a key press, as peaks.
final class WaveformView: SegmentPlotView {
    var peaks: [Float] = []

    init() {
        super.init(height: 56)
        accessibilityLabel = "Audio waveform"
    }

    override func drawContent() {
        guard !peaks.isEmpty else { return }
        let columns = max(Int(bounds.width / 2), 1)
        let loudest = max(peaks.max() ?? 0, 0.02)
        UIColor.secondaryLabel.setFill()
        for column in 0..<columns {
            let start = column * peaks.count / columns
            let end = min(max((column + 1) * peaks.count / columns, start + 1), peaks.count)
            guard start < end else { continue }
            let peak = CGFloat((peaks[start..<end].max() ?? 0) / loudest)
            let half = (bounds.height / 2 - 2) * min(peak, 1) + 0.5
            UIRectFill(CGRect(x: CGFloat(column) * 2, y: bounds.height / 2 - half, width: 1, height: half * 2))
        }
    }
}

/// How the phone moved around a key press. Two rows: the accelerometer with
/// gravity taken out, and the gyroscope, each with its three axes.
final class MotionPlotView: SegmentPlotView {
    static let axisColors: [UIColor] = [.systemRed, .systemGreen, .systemBlue]

    var trace = MotionTrace()

    init() {
        super.init(height: 110)
        accessibilityIdentifier = "motion-plot"
        accessibilityLabel = "Accelerometer and gyroscope around the key press"
    }

    override func drawContent() {
        let rowHeight = (bounds.height - 6) / 2
        // Each row is scaled to its own largest value. The floors keep
        // sensor noise from filling a row when nothing moved.
        let rows: [(values: [[Float]], scale: Float)] = [
            (trace.movementAxes, max(trace.peakOverall.movement, 0.02)),
            (trace.rotationAxes, max(trace.peakOverall.rotation, 0.05)),
        ]
        for (row, content) in rows.enumerated() {
            let middle = rowHeight * (CGFloat(row) + 0.5) + CGFloat(row) * 6
            UIColor.separator.setFill()
            UIRectFill(CGRect(x: 0, y: middle, width: bounds.width, height: 0.5))
            for axis in 0..<3 {
                let path = UIBezierPath()
                for (i, sample) in content.values.enumerated() {
                    let value = CGFloat(max(-1, min(1, sample[axis] / content.scale)))
                    let point = CGPoint(x: x(CGFloat(trace.offsetsMs[i])), y: middle - value * (rowHeight / 2 - 2))
                    if i == 0 { path.move(to: point) } else { path.addLine(to: point) }
                }
                MotionPlotView.axisColors[axis].withAlphaComponent(0.85).setStroke()
                path.lineWidth = 1
                path.stroke()
            }
        }
    }
}

/// The frames of a video segment: the one at the key press, the ones either
/// side, and the segment played back.
final class VideoClipView: UIView {
    private let segment: Segment
    private let video: VideoInfo
    private let media: MediaSource
    private let keyFrame: Int
    private let slice: (from: UInt32, to: UInt32)
    private let image = UIImageView()
    private let unreadable = UI.label("Frame file could not be read", color: Theme.warn)
    private let caption = UI.label("", font: UI.font(.caption2, monospaced: true), color: .secondaryLabel)
    private var index: Int
    private var playback: (fromMs: UInt32, toMs: UInt32, started: Date)?
    private var link: CADisplayLink?
    /// Only the last frame is held: stepping shows one at a time.
    private var loaded: (index: Int, image: UIImage?)?

    init(segment: Segment, video: VideoInfo, clip: ClipRef, media: MediaSource) {
        self.segment = segment
        self.video = video
        self.media = media
        keyFrame = video.frameIndex(atMs: clip.offsetMs)
        slice = clipWindow(clip, durationMs: segment.durationMs)
        index = keyFrame
        super.init(frame: .zero)

        image.contentMode = .scaleAspectFit
        image.layer.cornerRadius = 6
        image.layer.masksToBounds = true
        image.isAccessibilityElement = true
        image.accessibilityLabel = "Video frame"
        image.translatesAutoresizingMaskIntoConstraints = false
        image.heightAnchor.constraint(equalToConstant: 260).isActive = true
        unreadable.textAlignment = .center

        let last = video.frames.count - 1
        let buttons = UI.stack(.horizontal, spacing: 6, [
            UI.button("◀") { [weak self] in self.map { $0.step(to: max($0.index - 1, 0)) } },
            UI.button("▶") { [weak self] in self.map { $0.step(to: min($0.index + 1, last)) } },
            UI.button("Key press") { [weak self] in self.map { $0.step(to: $0.keyFrame) } },
            UI.button("▶ Around", identifier: "video-play-key") { [weak self] in self.map { $0.play($0.slice.from, $0.slice.to) } },
            UI.button("▶ All") { [weak self] in self?.play(0, segment.durationMs) },
            UI.spacer(),
        ])
        let stack = UI.stack(.vertical, spacing: 6, [image, unreadable, caption, buttons])
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        NSLayoutConstraint.activate([
            stack.topAnchor.constraint(equalTo: topAnchor), stack.bottomAnchor.constraint(equalTo: bottomAnchor),
            stack.leadingAnchor.constraint(equalTo: leadingAnchor), stack.trailingAnchor.constraint(equalTo: trailingAnchor),
        ])
        show()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) is not used")
    }

    private func show() {
        let frame = video.frames[index]
        if loaded?.index != index {
            loaded = (index, media.data(at: segment.path + "/" + frame.file).flatMap(UIImage.init(data:)))
        }
        image.image = loaded?.image
        image.isHidden = loaded?.image == nil
        unreadable.isHidden = loaded?.image != nil
        caption.text = String(format: "frame %d/%d · %.3f s", index + 1, video.frames.count, Double(frame.offsetMs) / 1000)
            + (index == keyFrame ? " · the key press" : "")
    }

    private func step(to target: Int) {
        stop()
        index = target
        show()
    }

    private func play(_ from: UInt32, _ to: UInt32) {
        stop()
        playback = (from, to, Date())
        let link = CADisplayLink(target: self, selector: #selector(tick))
        link.preferredFrameRateRange = CAFrameRateRange(minimum: 15, maximum: 30)
        link.add(to: .main, forMode: .common)
        self.link = link
    }

    @objc private func tick() {
        guard let playback else { return stop() }
        let elapsed = UInt32(max(Date().timeIntervalSince(playback.started), 0) * 1000)
        let at = playback.fromMs.saturatingAdd(elapsed)
        index = video.frameIndex(atMs: min(at, playback.toMs))
        show()
        if at >= playback.toMs { stop() }
    }

    func stop() {
        link?.invalidate()
        link = nil
        playback = nil
    }

    override func willMove(toWindow newWindow: UIWindow?) {
        super.willMove(toWindow: newWindow)
        // The display link holds on to the view: let go when it leaves.
        if newWindow == nil { stop() }
    }
}

/// Decoded motion for the inspector, so a segment is read once.
@MainActor
final class MediaCache {
    private var traces: [String: MotionTrace] = [:]

    func trace(_ path: String, from media: MediaSource) -> MotionTrace? {
        if let cached = traces[path] { return cached }
        let trace = media.data(at: path)
            .flatMap { try? JSONDecoder().decode(MotionSamples.self, from: $0) }
            .map(MotionTrace.init)
            .flatMap { $0.isEmpty ? nil : $0 }
        // A failure is not kept: the file may only not be finished yet.
        if let trace { traces[path] = trace }
        return trace
    }
}
