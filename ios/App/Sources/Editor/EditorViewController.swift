import HTECore
import UIKit

/// One document, open for writing, or one export, open for reading.
///
/// Top to bottom: what is being recorded (or, for an export, who signed
/// it), the text, the metadata panel when it is open, and a line of counts.
final class EditorViewController: UIViewController, UINavigationItemRenameDelegate {
    private var entry: LibraryEntry
    private let library: Library
    /// What to start recording straight away: nil is the default for a
    /// document that has just been opened.
    private let resume: [MediaKind]?
    private var session: EditorSession?
    private var text: EditorTextCoordinator?
    private var inspector: InspectorViewController?
    private var captureBar: CaptureBar?
    private let statusBar = StatusBar()
    private let content = UIStackView()
    private let spinner = UIActivityIndicatorView(style: .medium)
    private var inspectorHeight: NSLayoutConstraint?
    private var inspectorExpanded = false
    private var exporting = false
    private var observers: [NSObjectProtocol] = []

    private lazy var inspectButton: UIBarButtonItem = {
        let item = UIBarButtonItem(
            image: UIImage(systemName: "info.circle"),
            primaryAction: UIAction { [weak self] _ in
                guard let session = self?.session else { return }
                session.inspecting.toggle()
            }
        )
        item.accessibilityLabel = "Keystroke metadata"
        item.accessibilityIdentifier = "inspector-toggle"
        return item
    }()

    private lazy var moreButton: UIBarButtonItem = {
        let item = UIBarButtonItem(image: UIImage(systemName: "ellipsis.circle"), menu: makeMenu())
        item.accessibilityLabel = "More"
        item.accessibilityIdentifier = "more-menu"
        return item
    }()

    init(entry: LibraryEntry, library: Library, resume: [MediaKind]? = nil) {
        self.entry = entry
        self.library = library
        self.resume = resume
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) is not used")
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        title = entry.name
        navigationItem.largeTitleDisplayMode = .never
        // Tap the title to rename.
        navigationItem.renameDelegate = self
        view.backgroundColor = .systemBackground

        content.axis = .vertical
        content.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(content)
        NSLayoutConstraint.activate([
            content.topAnchor.constraint(equalTo: view.safeAreaLayoutGuide.topAnchor),
            content.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            content.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            // The counts ride on top of the keyboard.
            content.bottomAnchor.constraint(equalTo: view.keyboardLayoutGuide.topAnchor),
        ])

        // The status line's colour runs on to the bottom edge of the screen.
        let footing = UIView()
        footing.backgroundColor = .secondarySystemBackground
        footing.translatesAutoresizingMaskIntoConstraints = false
        view.insertSubview(footing, belowSubview: content)

        spinner.translatesAutoresizingMaskIntoConstraints = false
        spinner.hidesWhenStopped = true
        view.addSubview(spinner)
        NSLayoutConstraint.activate([
            footing.topAnchor.constraint(equalTo: content.bottomAnchor),
            footing.bottomAnchor.constraint(equalTo: view.bottomAnchor),
            footing.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            footing.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            spinner.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            spinner.centerYAnchor.constraint(equalTo: view.centerYAnchor),
        ])

        open()

        // The app going to the background takes the camera and microphone
        // away, and the app may not come back: save, and pick up again later.
        let center = NotificationCenter.default
        observers = [
            center.addObserver(forName: UIApplication.didEnterBackgroundNotification, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.session?.suspend() }
            },
            center.addObserver(forName: UIApplication.willEnterForegroundNotification, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.session?.resume() }
            },
        ]
    }

    override func viewDidDisappear(_ animated: Bool) {
        super.viewDidDisappear(animated)
        // Popped off the stack: the document is done with.
        if isMovingFromParent || navigationController == nil {
            session?.close()
        }
    }

    deinit {
        observers.forEach(NotificationCenter.default.removeObserver)
    }

    // MARK: Opening

    private func open() {
        switch entry.kind {
        case .document:
            do {
                let session = try EditorSession(document: entry)
                if let resume {
                    // The same document under a new name: carry on recording
                    // what was being recorded.
                    for kind in resume { session.capture?.set(kind, on: true) }
                } else if session.capture?.motionAvailable == true {
                    // The phone's own trace of each tap: on unless there are
                    // no sensors. The microphone and camera start off, as on
                    // the desktop, and ask before they first run.
                    session.capture?.set(.motion, on: true)
                }
                library.lastOpened = entry.name
                show(session)
            } catch {
                fail(error.localizedDescription)
            }
        case .imported:
            // Checked every time it is opened: a kept copy changed on disk
            // is refused too.
            spinner.startAnimating()
            let (url, name) = (entry.url, entry.name)
            Task {
                do {
                    let verified = try await Task.detached { try Export.verify(Data(contentsOf: url)) }.value
                    spinner.stopAnimating()
                    show(EditorSession(viewing: verified, named: name))
                } catch {
                    spinner.stopAnimating()
                    fail(error.localizedDescription)
                }
            }
        }
    }

    private func fail(_ problem: String) {
        var configuration = UIContentUnavailableConfiguration.empty()
        configuration.image = UIImage(systemName: "exclamationmark.triangle")
        configuration.text = "Could not open"
        configuration.secondaryText = problem
        contentUnavailableConfiguration = configuration
    }

    private func show(_ session: EditorSession) {
        self.session = session
        let text = EditorTextCoordinator(session: session)
        self.text = text
        let inspector = InspectorViewController(session: session)
        self.inspector = inspector
        inspector.onClose = { [weak session] in session?.inspecting = false }
        inspector.onResize = { [weak self] in self?.toggleInspectorSize() }

        if let viewing = session.viewing {
            content.addArrangedSubview(ViewingBanner(viewing: viewing))
        } else if let capture = session.capture {
            let bar = CaptureBar(capture: capture)
            captureBar = bar
            content.addArrangedSubview(bar)
        }
        content.addArrangedSubview(UI.hairline())
        content.addArrangedSubview(text.textView)

        addChild(inspector)
        content.addArrangedSubview(inspector.view)
        inspector.didMove(toParent: self)
        // A share of the room between the bars, and never all of it: the
        // text has to stay in sight to be tapped.
        let height = inspector.view.heightAnchor.constraint(equalTo: content.heightAnchor, multiplier: 0.5)
        // Below required: a hidden panel takes no room at all.
        height.priority = UILayoutPriority(999)
        inspectorHeight = height
        height.isActive = true
        inspector.view.isHidden = true

        content.addArrangedSubview(UI.hairline())
        content.addArrangedSubview(statusBar)
        text.textView.setContentHuggingPriority(.defaultLow - 1, for: .vertical)
        text.textView.setContentCompressionResistancePriority(.defaultLow - 1, for: .vertical)

        navigationItem.rightBarButtonItems = [moreButton, inspectButton]
        session.onChange = { [weak self] in self?.refresh() }
        refresh()
    }

    // MARK: Following the session

    /// Bring everything on screen in line with the session.
    private func refresh() {
        guard let session, let text, let inspector else { return }
        text.sync()
        captureBar?.refresh()
        statusBar.show(session)
        inspectButton.image = UIImage(systemName: session.inspecting ? "info.circle.fill" : "info.circle")
        if inspector.view.isHidden == session.inspecting {
            inspector.view.isHidden = !session.inspecting
            // Hidden is not gone: nothing would stop what it is playing.
            if !session.inspecting { inspector.stopPlayback() }
        }
        if session.inspecting { inspector.refresh() }
    }

    private func toggleInspectorSize() {
        guard let inspector, let old = inspectorHeight else { return }
        inspectorExpanded.toggle()
        old.isActive = false
        let height = inspector.view.heightAnchor.constraint(equalTo: content.heightAnchor, multiplier: inspectorExpanded ? 0.78 : 0.5)
        height.priority = UILayoutPriority(999)
        height.isActive = true
        inspectorHeight = height
        inspector.setExpanded(inspectorExpanded)
        UIView.animate(withDuration: 0.25) { self.view.layoutIfNeeded() }
    }

    // MARK: Renaming

    func navigationItem(_: UINavigationItem, shouldEndRenamingWith title: String) -> Bool {
        (try? Library.validate(name: title)) != nil
    }

    func navigationItem(_: UINavigationItem, didEndRenamingWith title: String) {
        // Once the navigation bar has finished with its own text field.
        DispatchQueue.main.async { [weak self] in self?.rename(to: title) }
    }

    private func rename(to proposed: String) {
        // An export in progress is reading the document where it is.
        guard !exporting else {
            title = entry.name
            report("The document is being exported. Rename it once that is done.")
            return
        }
        do {
            guard let name = try library.planRename(entry, to: proposed) else {
                title = entry.name
                return
            }
            guard entry.kind == .document, let session else {
                // An import is one file, already read: only its name changes.
                entry = try library.rename(entry, to: name)
                title = entry.name
                return
            }
            // A document is a directory that the open session writes into,
            // so it is closed, moved and opened again where it now is.
            let recording = MediaKind.allCases.filter { session.capture?.state($0).isWanted == true }
            session.close()
            var renamed = entry
            var problem: String?
            do {
                renamed = try library.rename(entry, to: name)
            } catch {
                problem = error.localizedDescription
            }
            let reopened = EditorViewController(entry: renamed, library: library, resume: recording)
            if let navigation = navigationController {
                navigation.setViewControllers(navigation.viewControllers.map { $0 === self ? reopened : $0 }, animated: false)
            }
            if let problem {
                DispatchQueue.main.async { reopened.report(problem) }
            }
        } catch {
            title = entry.name
            report(error.localizedDescription)
        }
    }

    // MARK: The menu

    private func makeMenu() -> UIMenu {
        // Built each time it opens, so the tick is where the setting is.
        UIMenu(children: [
            UIDeferredMenuElement.uncached { [weak self] done in
                guard let self, let session else { return done([]) }
                var items: [UIMenuElement] = [
                    UIAction(title: "Show Provenance", image: UIImage(systemName: "paintbrush"), state: session.showTrust ? .on : .off) { _ in
                        session.showTrust.toggle()
                    },
                ]
                items.append(UIAction(title: "Rename…", image: UIImage(systemName: "pencil")) { [weak self] _ in
                    guard let self else { return }
                    promptToRename(entry) { [weak self] name in self?.rename(to: name) }
                })
                if !session.isReadOnly {
                    let export = UIMenu(options: .displayInline, children: [
                        UIAction(title: "Export…", image: UIImage(systemName: "square.and.arrow.up")) { [weak self] _ in
                            self?.export(includeMedia: true)
                        },
                        UIAction(title: "Export Without Media…", image: UIImage(systemName: "square.and.arrow.up.on.square")) { [weak self] _ in
                            self?.export(includeMedia: false)
                        },
                    ])
                    items.append(export)
                }
                done(items)
            },
        ])
    }

    /// Sign the document into one file and hand it to the share sheet:
    /// AirDrop to the Mac, Save to Files, Mail, ...
    private func export(includeMedia: Bool) {
        guard !exporting, let session,
              let job = session.exportJob(includeMedia: includeMedia, signingKey: library.signingKeyURL)
        else { return }
        exporting = true
        moreButton.isEnabled = false
        Task {
            defer {
                exporting = false
                moreButton.isEnabled = true
            }
            do {
                let outcome = try await Task.detached { try job.write() }.value
                session.notice = outcome.notice
                let share = UIActivityViewController(activityItems: [outcome.file], applicationActivities: nil)
                share.popoverPresentationController?.barButtonItem = moreButton
                present(share, animated: true)
            } catch {
                session.notice = "Export failed: \(error.localizedDescription)"
            }
        }
    }
}

// MARK: - Bars

/// What is being recorded around each key press, and the switches for it.
final class CaptureBar: UIView {
    private let capture: CaptureController
    private var chips: [(kind: MediaKind, button: UIButton, dot: UIView)] = []

    init(capture: CaptureController) {
        self.capture = capture
        super.init(frame: .zero)
        let kinds: [(MediaKind, String, String)] = [
            (.audio, "Microphone", "mic"), (.video, "Camera", "camera"), (.motion, "Motion", "gyroscope"),
        ]
        let stack = UI.stack(.horizontal, spacing: 8, alignment: .center, [])
        for (kind, label, symbol) in kinds {
            var configuration = UIButton.Configuration.gray()
            configuration.title = label
            configuration.image = UIImage(systemName: symbol)
            configuration.imagePadding = 5
            configuration.preferredSymbolConfigurationForImage = UIImage.SymbolConfiguration(scale: .small)
            configuration.cornerStyle = .capsule
            configuration.buttonSize = .small
            configuration.baseForegroundColor = .label
            configuration.titleLineBreakMode = .byTruncatingTail
            configuration.titleTextAttributesTransformer = UIConfigurationTextAttributesTransformer { attributes in
                var attributes = attributes
                attributes.font = UI.font(.caption1)
                return attributes
            }
            // Room on the right for the dot that shows the state.
            configuration.contentInsets = NSDirectionalEdgeInsets(top: 5, leading: 9, bottom: 5, trailing: 22)
            let button = UIButton(configuration: configuration, primaryAction: UIAction { [weak self] _ in
                self?.capture.toggle(kind)
                self?.refresh()
            })
            button.accessibilityIdentifier = "capture-\(kind.rawValue.lowercased())"
            button.setContentCompressionResistancePriority(.required, for: .horizontal)
            button.setContentHuggingPriority(.required, for: .horizontal)
            let dot = UI.dot(.tertiaryLabel, size: 7)
            dot.isUserInteractionEnabled = false
            button.addSubview(dot)
            NSLayoutConstraint.activate([
                dot.trailingAnchor.constraint(equalTo: button.trailingAnchor, constant: -9),
                dot.centerYAnchor.constraint(equalTo: button.centerYAnchor),
            ])
            chips.append((kind, button, dot))
            stack.addArrangedSubview(button)
        }
        stack.addArrangedSubview(UI.spacer())
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        NSLayoutConstraint.activate([
            stack.topAnchor.constraint(equalTo: topAnchor, constant: 8),
            stack.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -8),
            stack.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 12),
            stack.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -12),
        ])
        refresh()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) is not used")
    }

    func refresh() {
        for chip in chips {
            let state = capture.state(chip.kind)
            let color: UIColor
            let value: String
            switch state {
            case .off: (color, value) = (.tertiaryLabel, "off")
            case .starting: (color, value) = (Theme.neutral, "starting")
            case .on where capture.isStalled(chip.kind): (color, value) = (Theme.warn, "on, not delivering")
            case .on: (color, value) = (Theme.ok, "on")
            case .failed(let reason): (color, value) = (Theme.warn, reason)
            }
            chip.dot.backgroundColor = color
            chip.button.configuration?.baseBackgroundColor = state == .on && !capture.isStalled(chip.kind) ? Theme.ok.withAlphaComponent(0.16) : nil
            chip.button.accessibilityValue = value
        }
    }
}

/// Who signed the export being viewed, and that it cannot be edited.
final class ViewingBanner: UIView {
    init(viewing: Viewing) {
        super.init(frame: .zero)
        let badge = UILabel()
        badge.text = "  Read-only  "
        badge.font = UI.font(.caption2, weight: .semibold)
        badge.backgroundColor = .tertiarySystemFill
        badge.layer.cornerRadius = 5
        badge.layer.masksToBounds = true
        badge.setContentHuggingPriority(.required, for: .horizontal)
        badge.setContentCompressionResistancePriority(.required, for: .horizontal)

        let signature = UILabel()
        signature.text = "Signature valid · signed by \(viewing.fingerprint)"
        signature.font = UI.font(.caption1)
        signature.adjustsFontSizeToFitWidth = true
        signature.minimumScaleFactor = 0.7

        var parts = [viewing.title]
        if let source = viewing.recordedOn { parts.append("recorded on \(source.label)") }
        parts.append("exported \(formatLocalTime(unixMs: viewing.exportedUnixMs, milliseconds: false))")
        parts.append(viewing.mediaIncluded ? "media included" : "media not included")
        let details = UI.label(parts.joined(separator: " · "), font: UI.font(.caption2), color: .secondaryLabel)

        let top = UI.stack(.horizontal, spacing: 8, alignment: .center, [badge, UI.dot(Theme.ok, size: 7), signature])
        let stack = UI.stack(.vertical, spacing: 4, [top, details])
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        NSLayoutConstraint.activate([
            stack.topAnchor.constraint(equalTo: topAnchor, constant: 8),
            stack.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -8),
            stack.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 12),
            stack.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -12),
        ])
        // One thing to read, for VoiceOver and for the tests.
        isAccessibilityElement = true
        accessibilityIdentifier = "viewing-banner"
        accessibilityLabel = "Read-only. \(signature.text ?? ""). \(details.text ?? "")"
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) is not used")
    }
}

/// How much of the text is of each provenance, and anything worth knowing
/// about what is (not) being recorded.
final class StatusBar: UIView {
    private let counts = UILabel()
    private let notes = UILabel()

    init() {
        super.init(frame: .zero)
        backgroundColor = .secondarySystemBackground
        counts.font = UI.font(.caption2)
        counts.adjustsFontSizeToFitWidth = true
        counts.minimumScaleFactor = 0.75
        counts.accessibilityIdentifier = "trust-counts"
        notes.font = UI.font(.caption2)
        notes.textColor = .secondaryLabel
        notes.numberOfLines = 0
        let stack = UI.stack(.vertical, spacing: 3, [counts, notes])
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        NSLayoutConstraint.activate([
            stack.topAnchor.constraint(equalTo: topAnchor, constant: 6),
            stack.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -6),
            stack.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 12),
            stack.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -12),
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) is not used")
    }

    func show(_ session: EditorSession) {
        let tally = session.trustCounts
        let total = tally.reduce(0) { $0 + $1.count }
        let text = NSMutableAttributedString(
            string: "\(total) characters", attributes: [.foregroundColor: UIColor.secondaryLabel]
        )
        for item in tally {
            text.append(NSAttributedString(string: "   ● ", attributes: [.foregroundColor: Theme.color(item.trust)]))
            text.append(NSAttributedString(string: "\(item.count) \(item.trust.short)", attributes: [.foregroundColor: UIColor.label]))
        }
        counts.attributedText = text

        let lines = session.warnings + (session.capture?.failures ?? []) + (session.notice.map { [$0] } ?? [])
        notes.text = lines.joined(separator: "\n")
        notes.isHidden = lines.isEmpty
    }
}
