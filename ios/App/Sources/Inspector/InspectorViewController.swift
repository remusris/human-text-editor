import HTECore
import UIKit

/// The metadata panel: for the selected (or tapped) characters, the input
/// record behind each one, and the audio, video and motion captured around
/// it. The counterpart of the desktop app's inspector
/// (`crates/app/src/editor/inspector.rs`).
final class InspectorViewController: UIViewController {
    private let session: EditorSession
    private let scroll = UIScrollView()
    private let content = UIStackView()
    private let resize = UIButton(type: .system)
    private let cache = MediaCache()
    private let player = ClipPlayer()
    /// Which of several selected characters is shown.
    private var index = 0
    /// What the panel was last built for; it is rebuilt when this changes.
    private var shown: Shown?
    private var stopButton: UIButton?
    private var audioProblem: UILabel?

    var onClose: (() -> Void)?
    var onResize: (() -> Void)?

    private struct Shown: Equatable {
        var selection: NSRange
        var inspected: NSRange?
        var index: Int
        var revision: Int
    }

    init(session: EditorSession) {
        self.session = session
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) is not used")
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemGroupedBackground

        let title = UI.label("Keystroke metadata", font: UI.font(.subheadline, weight: .semibold))
        resize.addAction(UIAction { [weak self] _ in self?.onResize?() }, for: .primaryActionTriggered)
        setExpanded(false)
        var closeConfiguration = UIButton.Configuration.plain()
        closeConfiguration.title = "Close"
        let close = UIButton(configuration: closeConfiguration, primaryAction: UIAction { [weak self] _ in self?.onClose?() })
        close.accessibilityIdentifier = "inspector-close"
        let header = UI.stack(.horizontal, spacing: 4, alignment: .center, [title, UI.spacer(), resize, close])
        header.isLayoutMarginsRelativeArrangement = true
        header.directionalLayoutMargins = NSDirectionalEdgeInsets(top: 0, leading: 14, bottom: 0, trailing: 4)

        scroll.accessibilityIdentifier = "inspector"
        scroll.alwaysBounceVertical = true
        content.axis = .vertical
        content.spacing = 18
        content.translatesAutoresizingMaskIntoConstraints = false
        scroll.addSubview(content)

        let stack = UI.stack(.vertical, spacing: 0, [UI.hairline(), header, UI.hairline(), scroll])
        stack.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(stack)
        NSLayoutConstraint.activate([
            stack.topAnchor.constraint(equalTo: view.topAnchor),
            stack.bottomAnchor.constraint(equalTo: view.bottomAnchor),
            stack.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            header.heightAnchor.constraint(equalToConstant: 40),
            content.topAnchor.constraint(equalTo: scroll.contentLayoutGuide.topAnchor, constant: 14),
            content.bottomAnchor.constraint(equalTo: scroll.contentLayoutGuide.bottomAnchor, constant: -14),
            content.leadingAnchor.constraint(equalTo: scroll.frameLayoutGuide.leadingAnchor, constant: 14),
            content.trailingAnchor.constraint(equalTo: scroll.frameLayoutGuide.trailingAnchor, constant: -14),
        ])
        player.onChange = { [weak self] in
            guard let self else { return }
            stopButton?.isHidden = !player.isPlaying
        }
    }

    func setExpanded(_ expanded: Bool) {
        resize.setImage(UIImage(systemName: expanded ? "chevron.down" : "chevron.up"), for: .normal)
        resize.accessibilityLabel = expanded ? "Make the panel smaller" : "Make the panel larger"
    }

    override func viewDidDisappear(_ animated: Bool) {
        super.viewDidDisappear(animated)
        stopPlayback()
    }

    /// Stop the audio and the video that are playing, if any are.
    func stopPlayback() {
        player.stop()
        func stop(_ view: UIView) {
            (view as? VideoClipView)?.stop()
            view.subviews.forEach(stop)
        }
        if isViewLoaded { stop(content) }
    }

    // MARK: Building

    /// Show what the session now points at, if that is not what is showing.
    func refresh() {
        loadViewIfNeeded()
        var target = Shown(selection: session.selection, inspected: session.inspected, index: index, revision: session.revision)
        if let shown, shown.selection != target.selection || shown.inspected != target.inspected {
            // Different characters: start from the first of them.
            index = 0
            target.index = 0
        }
        guard target != shown else { return }
        let moved = shown.map { $0.selection != target.selection || $0.inspected != target.inspected || $0.index != target.index } ?? true
        shown = target
        player.stop()
        stopButton = nil
        audioProblem = nil
        content.arrangedSubviews.forEach { $0.removeFromSuperview() }
        build().forEach(content.addArrangedSubview)
        // A new character starts from the top; the same one, redrawn because
        // a recording arrived, stays where it was being read.
        if moved { scroll.setContentOffset(.zero, animated: false) }
    }

    private func build() -> [UIView] {
        let (cells, total) = session.inspectedCells()
        guard !cells.isEmpty else {
            return [UI.label(
                session.selection.length > 0
                    ? "Nothing in the selection is a character."
                    : "Tap a character, or select some text, to see how it got here.",
                color: .secondaryLabel
            )]
        }
        var views: [UIView] = []
        let chosen = min(index, cells.count - 1)
        if total > 1 {
            views.append(summary(cells, total))
            views.append(chips(cells, total, selected: chosen))
        }
        let cell = cells[chosen]
        let record = session.ledger[cell.origin]
        views.append(character(cell, record))
        if let record {
            views += recordViews(record)
        } else {
            views.append(section("Record", [UI.label(
                "This character has no input record: it was not entered through this editor's input path.",
                color: .secondaryLabel
            )]))
        }
        return views
    }

    // MARK: Pieces

    private func section(_ title: String, _ views: [UIView]) -> UIView {
        let heading = UI.label(title.uppercased(), font: UI.font(.caption2, weight: .semibold), color: .secondaryLabel)
        return UI.stack(.vertical, spacing: 8, [heading] + views)
    }

    private func row(_ label: String, _ value: String) -> UIView {
        let name = UI.label(label, color: .secondaryLabel)
        name.translatesAutoresizingMaskIntoConstraints = false
        name.widthAnchor.constraint(equalToConstant: 124).isActive = true
        let value = UI.label(value, font: UI.font(.caption1, monospaced: true))
        return UI.stack(.horizontal, spacing: 8, alignment: .firstBaseline, [name, value])
    }

    private func mono(_ text: String) -> UIView {
        UI.boxed(UI.label(text, font: UI.font(.caption1, monospaced: true)))
    }

    private func small(_ text: String) -> UILabel {
        UI.label(text, font: UI.font(.caption2, monospaced: true), color: .tertiaryLabel)
    }

    private func muted(_ text: String) -> UILabel {
        UI.label(text, color: .secondaryLabel)
    }

    private static func glyph(_ scalar: Unicode.Scalar) -> String {
        switch scalar {
        case " ": return "␣"
        case "\n": return "↵"
        case "\t": return "⇥"
        default: return String(scalar)
        }
    }

    private static func preview(_ text: String, _ limit: Int) -> String {
        text.count > limit ? String(text.prefix(limit)) + "…" : text
    }

    private static func quoted(_ text: String) -> String {
        "\"" + text.replacingOccurrences(of: "\n", with: "\\n").replacingOccurrences(of: "\t", with: "\\t") + "\""
    }

    // MARK: Selection

    private func summary(_ cells: [Cell], _ total: Int) -> UIView {
        var tally: [Trust: Int] = [:]
        for cell in cells { tally[session.ledger.trust(cell.origin), default: 0] += 1 }
        let counts = NSMutableAttributedString()
        for trust in Trust.allCases {
            guard let count = tally[trust] else { continue }
            counts.append(NSAttributedString(string: "● ", attributes: [.foregroundColor: Theme.color(trust)]))
            counts.append(NSAttributedString(string: "\(count) \(trust.short)   "))
        }
        let line = UI.label("")
        line.attributedText = counts
        line.font = UI.font(.footnote)
        return UI.stack(.vertical, spacing: 6, [
            muted(total > cells.count ? "\(total) characters selected (first \(cells.count) shown)" : "\(total) characters selected"),
            line,
        ])
    }

    private func chips(_ cells: [Cell], _ total: Int, selected: Int) -> UIView {
        let flow = FlowView()
        for (i, cell) in cells.enumerated() {
            let color = Theme.color(session.ledger.trust(cell.origin))
            var configuration = UIButton.Configuration.plain()
            configuration.title = InspectorViewController.glyph(cell.ch)
            configuration.baseForegroundColor = .label
            configuration.contentInsets = .zero
            configuration.titleTextAttributesTransformer = UIConfigurationTextAttributesTransformer { attributes in
                var attributes = attributes
                attributes.font = UI.font(.footnote)
                return attributes
            }
            let chip = UIButton(configuration: configuration, primaryAction: UIAction { [weak self] _ in
                self?.index = i
                self?.refresh()
            })
            chip.accessibilityIdentifier = "chip-\(i)"
            chip.backgroundColor = i == selected ? color.withAlphaComponent(0.25) : .clear
            chip.layer.cornerRadius = 4
            chip.layer.borderWidth = 1
            chip.layer.borderColor = (i == selected ? color : UIColor.separator).cgColor
            chip.layer.masksToBounds = true
            // The coloured underline is the character's provenance.
            let underline = UIView(frame: CGRect(x: 0, y: flow.itemSize - 2, width: flow.itemSize, height: 2))
            underline.backgroundColor = color
            underline.isUserInteractionEnabled = false
            chip.addSubview(underline)
            flow.addSubview(chip)
        }
        guard total > cells.count else { return flow }
        return UI.stack(.vertical, spacing: 6, [flow, muted("+\(total - cells.count) more")])
    }

    private func character(_ cell: Cell, _ record: Record?) -> UIView {
        let trust = record?.trust ?? .unknown
        let name: String
        switch cell.ch {
        case " ": name = "space"
        case "\n": name = "line break"
        case "\t": name = "tab"
        default: name = String(cell.ch)
        }
        let glyph = UI.label(name, font: UI.font(name.count == 1 ? .title2 : .caption1))
        glyph.textAlignment = .center
        glyph.translatesAutoresizingMaskIntoConstraints = false
        glyph.widthAnchor.constraint(greaterThanOrEqualToConstant: 28).isActive = true
        glyph.heightAnchor.constraint(greaterThanOrEqualToConstant: 28).isActive = true
        let box = UI.boxed(glyph, padding: 6)
        box.layer.cornerRadius = 8
        box.setContentHuggingPriority(.required, for: .horizontal)

        let label = UI.label(trust.label, font: UI.font(.footnote, weight: .semibold), color: Theme.color(trust))
        label.accessibilityIdentifier = "trust-label"
        let names: [(Style, String)] = [(.bold, "bold"), (.italic, "italic"), (.underline, "underline"), (.strike, "strikethrough")]
        let styles = names.filter { cell.style.contains($0.0) }.map(\.1).joined(separator: ", ")
        let code = UI.label(
            String(format: "U+%04X", cell.ch.value) + (styles.isEmpty ? "" : " · \(styles)"),
            font: UI.font(.caption2, monospaced: true), color: .secondaryLabel
        )
        let heading = UI.stack(.horizontal, spacing: 6, alignment: .center, [UI.dot(Theme.color(trust)), label])
        glyph.setContentHuggingPriority(.required, for: .horizontal)
        // The spacer takes the slack, so the box stays the size of its glyph.
        let top = UI.stack(.horizontal, spacing: 10, alignment: .center, [box, UI.stack(.vertical, spacing: 2, [heading, code]), UI.spacer()])
        return UI.stack(.vertical, spacing: 8, [top] + (record?.reasons ?? []).map(muted))
    }

    // MARK: One record

    /// Whether the record was made on iOS, where only the application layer
    /// of a key press exists. A document open for writing was recorded here.
    private var onIOS: Bool {
        session.viewing.map { $0.recordedOn?.isIOS == true } ?? true
    }

    private func recordViews(_ record: Record) -> [UIView] {
        var views: [UIView] = []
        switch record.kind {
        case .paste:
            views.append(section("Pasted text", [
                muted("\(record.text.count) characters arrived from the clipboard in one step. They were not typed."),
                mono(InspectorViewController.preview(record.text, 240)),
            ]))
        case .noKeyEvent:
            views.append(section("No key press", [
                muted("This text did not come from one press of a key. Dictation, suggestions, swiped words, text replacement and other programs insert text this way."),
                mono(InspectorViewController.preview(record.text, 240)),
            ]))
        case .touch:
            views.append(section("On-screen keyboard", [
                muted("One character from the phone's on-screen keyboard. iOS hands an app the text, not the touch that typed it, so there is no key event to check. What speaks for the tap is how the phone moved, and what the microphone and camera caught, at that moment."),
            ]))
        case .key:
            break
        }
        views.append(timing(record))
        if let chain = record.chain { views.append(layers(record, chain)) }
        views.append(audio(record))
        views.append(video(record))
        // Only a phone records motion: say nothing about it otherwise.
        if record.media.motion != nil || onIOS { views.append(motion(record)) }

        let copy = UI.button("Copy record as JSON", identifier: "copy-json") {
            let encoder = JSONEncoder()
            encoder.outputFormatting = [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes]
            UIPasteboard.general.string = (try? encoder.encode(record)).flatMap { String(data: $0, encoding: .utf8) }
        }
        views.append(UI.stack(.horizontal, spacing: 8, alignment: .center, [
            UI.label("Record #\(record.id)", color: .tertiaryLabel), UI.spacer(), copy,
        ]))
        return views
    }

    /// Milliseconds between two moments, if the second follows the first
    /// closely enough to be the same burst of typing.
    private func gap(from: UInt64, to: UInt64) -> Double? {
        guard to >= from, to - from < 10_000_000_000 else { return nil }
        return Double(to - from) / 1e6
    }

    private func timing(_ record: Record) -> UIView {
        var rows = [row("Entered at", formatLocalTime(unixMs: record.unixMs))]
        if let chain = record.chain {
            if let previous = session.ledger.previous(before: record.id, where: { $0.chain != nil }),
               let gap = gap(from: previous.originNs, to: chain.originNs) {
                rows.append(row("Since previous key", String(format: "%.1f ms", gap)))
            }
            if let dwell = chain.dwellNs {
                rows.append(row("Key held for", String(format: "%.1f ms", Double(dwell) / 1e6)))
            }
            rows.append(row("Key press → editor", String(format: "%.2f ms", (Double(record.handledUptimeNs) - Double(chain.originNs)) / 1e6)))
        } else if record.kind == .touch,
                  let previous = session.ledger.previous(before: record.id, where: { $0.kind == .touch }),
                  let gap = gap(from: previous.handledUptimeNs, to: record.handledUptimeNs) {
            rows.append(row("Since previous tap", String(format: "%.1f ms", gap)))
        }
        return section("Timing", rows)
    }

    /// What to say about a clip whose segment is not there (yet).
    private func missing(_ record: Record, _ clip: ClipRef) -> UILabel {
        if let viewing = session.viewing {
            return muted(viewing.mediaIncluded ? "Segment #\(clip.segment) is not in this export." : "Media was not included in this export.")
        }
        // A segment closes 250 ms after its last key press and is capped at
        // 30 s; well past that, it is not coming.
        let now = Clock.uptimeNs()
        let age = now >= record.handledUptimeNs ? now - record.handledUptimeNs : UInt64.max
        return muted(age < 40_000_000_000
            ? "Segment #\(clip.segment) is still recording; it closes 250 ms after the last key press."
            : "Segment #\(clip.segment) was never written: capture stopped before it could be closed.")
    }

    private func configure(_ plot: SegmentPlotView, _ segment: Segment, _ clip: ClipRef) {
        plot.durationMs = segment.durationMs
        plot.marksMs = segment.keystrokeOffsetsMs
        plot.keyMs = clip.offsetMs
        plot.slice = clipWindow(clip, durationMs: segment.durationMs)
    }

    // MARK: Audio

    private func audio(_ record: Record) -> UIView {
        guard let clip = record.media.audio else {
            return section("Audio", [muted(record.isKeyPress ? "The microphone was off for this key press." : "Audio is recorded around key presses only.")])
        }
        guard let segment = session.segment(.audio, clip), let info = segment.audio else {
            return section("Audio", [missing(record, clip)])
        }
        let waveform = WaveformView()
        waveform.peaks = info.peaks
        configure(waveform, segment, clip)
        let slice = waveform.slice

        let stop = UI.button("■ Stop") { [weak self] in self?.player.stop() }
        stop.isHidden = true
        stopButton = stop
        let problem = UI.label("", color: Theme.warn)
        problem.isHidden = true
        audioProblem = problem
        let buttons = UI.stack(.horizontal, spacing: 6, [
            UI.button("▶ This key press", identifier: "audio-play-key") { [weak self] in self?.play(segment, slice.from, slice.to) },
            UI.button("▶ Whole segment") { [weak self] in self?.play(segment, 0, segment.durationMs) },
            stop, UI.spacer(),
        ])
        return section("Audio", [
            muted(String(format: "Segment #%llu · %.2f s · %d key presses · this one at %.3f s", segment.id, Double(segment.durationMs) / 1000, segment.keystrokeOffsetsMs.count, Double(clip.offsetMs) / 1000)),
            waveform, buttons, problem,
            small("\(segment.path) · \(info.sampleRate) Hz · \(info.channels) ch"),
        ])
    }

    private func play(_ segment: Segment, _ from: UInt32, _ to: UInt32) {
        let problem = session.media.data(at: segment.path).map { player.play($0, fromMs: from, toMs: to) }
            ?? "The recording could not be read."
        audioProblem?.text = problem
        audioProblem?.isHidden = problem == nil
    }

    // MARK: Video

    private func video(_ record: Record) -> UIView {
        guard let clip = record.media.video else {
            return section("Video", [muted(record.isKeyPress ? "The camera was off for this key press." : "Video is recorded around key presses only.")])
        }
        guard let segment = session.segment(.video, clip) else {
            return section("Video", [missing(record, clip)])
        }
        guard let video = segment.video, !video.frames.isEmpty else {
            return section("Video", [UI.label("The segment has no frames.", color: Theme.warn)])
        }
        return section("Video", [
            muted(String(format: "Segment #%llu · %.2f s · %d frames · key press at %.3f s", segment.id, Double(segment.durationMs) / 1000, video.frames.count, Double(clip.offsetMs) / 1000)),
            VideoClipView(segment: segment, video: video, clip: clip, media: session.media),
            small("\(segment.path) · \(video.width)×\(video.height)"),
        ])
    }

    // MARK: Motion

    private func motion(_ record: Record) -> UIView {
        guard let clip = record.media.motion else {
            return section("Motion", [muted(record.isKeyPress ? "Motion recording was off for this key press." : "Motion is recorded around key presses only.")])
        }
        guard let segment = session.segment(.motion, clip) else {
            return section("Motion", [missing(record, clip)])
        }
        guard let trace = cache.trace(segment.path, from: session.media) else {
            return section("Motion", [UI.label("The motion samples could not be read.", color: Theme.warn)])
        }
        let plot = MotionPlotView()
        plot.trace = trace
        configure(plot, segment, clip)
        let near = trace.peak(nearMs: Float(clip.offsetMs))
        let overall = trace.peakOverall

        let axes = NSMutableAttributedString()
        for (i, axis) in ["x", "y", "z"].enumerated() {
            axes.append(NSAttributedString(string: "● ", attributes: [.foregroundColor: MotionPlotView.axisColors[i]]))
            axes.append(NSAttributedString(string: "\(axis)   ", attributes: [.foregroundColor: UIColor.secondaryLabel]))
        }
        let legend = UI.label("")
        legend.attributedText = axes
        legend.font = UI.font(.footnote)
        return section("Motion", [
            muted(String(format: "Segment #%llu · %.2f s · %d samples · this key press at %.3f s", segment.id, Double(segment.durationMs) / 1000, trace.count, Double(clip.offsetMs) / 1000)),
            plot,
            UI.stack(.vertical, spacing: 3, [
                muted(String(format: "Top: movement (accelerometer, gravity removed) · peak %.3f g", overall.movement)),
                muted(String(format: "Bottom: rotation (gyroscope) · peak %.3f rad/s", overall.rotation)),
                legend,
            ]),
            row("At the key press", String(format: "%.3f g · %.3f rad/s (%d ms before to %d ms after)", near.movement, near.rotation, Int(MotionTrace.beforeKeyMs), Int(MotionTrace.afterKeyMs))),
            small("\(segment.path) · \(segment.motion?.sampleRate ?? 0) Hz"),
        ])
    }

    // MARK: The key press at every layer

    private func layer(_ tag: String, _ name: String, offset: String? = nil, _ lines: [String], _ color: UIColor) -> UIView {
        let badge = UILabel()
        badge.text = tag
        badge.font = UI.font(.caption2, weight: .bold)
        badge.textColor = color
        badge.textAlignment = .center
        badge.backgroundColor = color.withAlphaComponent(0.18)
        badge.layer.cornerRadius = 4
        badge.layer.masksToBounds = true
        badge.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([badge.widthAnchor.constraint(equalToConstant: 24), badge.heightAnchor.constraint(equalToConstant: 18)])

        var heading: [UIView] = [UI.label(name)]
        if let offset {
            let time = UI.label(offset, font: UI.font(.caption2, monospaced: true), color: .secondaryLabel)
            time.setContentHuggingPriority(.required, for: .horizontal)
            time.setContentCompressionResistancePriority(.required, for: .horizontal)
            heading.append(time)
        }
        let details = lines.map { UI.label($0, font: UI.font(.caption2, monospaced: true), color: .secondaryLabel) }
        let body = UI.stack(.vertical, spacing: 2, [UI.stack(.horizontal, spacing: 6, alignment: .firstBaseline, heading)] + details)
        return UI.stack(.horizontal, spacing: 8, alignment: .top, [badge, body])
    }

    private func layers(_ record: Record, _ chain: KeyChain) -> UIView {
        let quoted = InspectorViewController.quoted
        func relative(_ ns: UInt64) -> String {
            String(format: "%+.3f ms", (Double(ns) - Double(chain.originNs)) / 1e6)
        }
        func cgLine(_ cg: CgKeyFields) -> String {
            let state: String
            switch cg.sourceStateID {
            case 1: state = "HID system"
            case 0: state = "combined session"
            case -1: state = "private"
            default: state = "other"
            }
            return "source state \(cg.sourceStateID) (\(state)) · source pid \(cg.sourcePid) · keyboard type \(cg.keyboardType) · auto-repeat \(cg.autorepeat ? "yes" : "no")"
        }
        func suspicious(_ cg: CgKeyFields) -> Bool {
            cg.sourcePid != 0 || cg.sourceStateID != 1
        }
        let faint = UIColor.tertiaryLabel
        var views: [UIView] = []

        if onIOS {
            views.append(layer("L0", "Keyboard device", ["iOS does not let an app observe the keyboard below UIKit"], faint))
        } else {
            if let hid = chain.hidDown {
                let device = hid.device
                let link = chain.hidLink == .autorepeat ? " · auto-repeat of this held key" : (chain.hidLink == .remapped ? " · remapped key, matched by time" : "")
                views.append(layer("L0", "Keyboard device", offset: relative(hid.uptimeNs), [
                    String(format: "usage 0x%02X/0x%02X (%@) · pressed%@", hid.usagePage, hid.usage, Keymap.name(forUsage: hid.usage) ?? "?", link),
                    "\(device.product.isEmpty ? "unnamed device" : device.product) · \(device.manufacturer.isEmpty ? "unknown maker" : device.manufacturer)",
                    String(format: "vendor 0x%04X · product 0x%04X · %@ · %@", device.vendorID, device.productID, device.transport.isEmpty ? "unknown transport" : device.transport, device.virtualDevice ? "virtual device (software)" : (device.builtIn ? "built-in" : "external")),
                ], device.virtualDevice ? Theme.warn : Theme.ok))
            } else {
                views.append(layer("L0", "Keyboard device", ["This layer did not see the key press, or was not being observed"], faint))
            }
            if let tap = chain.tapDown {
                views.append(layer("L1", "Window server (CGEventTap)", offset: relative(tap.cg.uptimeNs), [
                    String(format: "keycode %d (%@) · flags 0x%llX", tap.keycode, Keymap.name(forKeycode: tap.keycode) ?? "?", tap.cg.flags),
                    cgLine(tap.cg),
                ], suspicious(tap.cg) ? Theme.bad : Theme.ok))
            } else {
                views.append(layer("L1", "Window server (CGEventTap)", ["This layer did not see the key press, or does not exist on the machine that recorded it"], faint))
            }
        }

        let app = chain.appDown
        var appLines = [
            String(format: "keyDown · keyCode %d (%@) · characters %@ · modifierFlags 0x%llX", app.keycode, Keymap.name(forKeycode: app.keycode) ?? "?", quoted(app.characters ?? ""), app.modifierFlags),
            onIOS ? "repeat \(app.isRepeat ? "yes" : "no")" : "window \(app.windowNumber) · repeat \(app.isRepeat ? "yes" : "no")",
        ]
        var appColor = Theme.ok
        if let cg = app.cg {
            appLines.append("backing CGEvent: \(cgLine(cg))")
            if suspicious(cg) { appColor = Theme.bad }
        }
        views.append(layer("L2", onIOS ? "Application (UIKit key press)" : "Application", offset: relative(app.matchNs), appLines, appColor))

        if !onIOS {
            if let key = record.gpui {
                views.append(layer("L3", "UI toolkit (GPUI)", offset: relative(key.uptimeNs), ["keystroke \(quoted(key.keystroke)) · key_char \(key.keyChar.map(quoted) ?? "none")"], Theme.ok))
            } else {
                views.append(layer("L3", "UI toolkit (GPUI)", ["Consumed by the input method before key dispatch"], faint))
            }
        }
        views.append(layer("L4", "Editor", offset: relative(record.handledUptimeNs), ["\(record.action) · text \(quoted(InspectorViewController.preview(record.text, 40)))"], Theme.ok))

        var release: [String] = []
        if let up = chain.hidUp { release.append("device \(relative(up.uptimeNs))") }
        if let up = chain.tapUp { release.append("window server \(relative(up.cg.uptimeNs))") }
        if let up = chain.appUp { release.append("application \(relative(up.matchNs))") }
        views.append(layer("↑", "Key release", [release.isEmpty ? "Not seen yet" : release.joined(separator: " · ")], release.isEmpty ? faint : Theme.ok))

        return section(record.kind == .paste ? "System events (the key press that triggered the paste)" : "System events", views)
    }
}
