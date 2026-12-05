import AVFoundation
import HTECore
import UIKit

/// The three things that can be recorded around a key press, and whether
/// each is on. The devices deliver on their own threads straight into the
/// recorder; this is the main thread's view of them.
@MainActor
final class CaptureController {
    private(set) var states: [MediaKind: CaptureState] = [.audio: .off, .video: .off, .motion: .off] {
        didSet { if states != oldValue { onChange?() } }
    }

    /// Called when a device's state has changed.
    var onChange: (() -> Void)?

    private let recorder: SegmentRecorder
    private let devices: DeviceCapture
    private let motion: MotionCapture
    /// What was on when the app went to the background.
    private var suspended: [MediaKind] = []

    init(recorder: SegmentRecorder) {
        self.recorder = recorder
        devices = DeviceCapture(recorder: recorder)
        motion = MotionCapture(recorder: recorder)
    }

    func state(_ kind: MediaKind) -> CaptureState {
        states[kind] ?? .off
    }

    func toggle(_ kind: MediaKind) {
        set(kind, on: !state(kind).isWanted)
    }

    func set(_ kind: MediaKind, on: Bool) {
        // By what the recorder says now, not by the last look at it: a
        // device must be started once for each time it is stopped.
        guard on != recorder.state(kind).isWanted else { return }
        switch (kind, on) {
        case (.motion, true): motion.start()
        case (.motion, false): motion.stop()
        case (_, true): devices.start(kind)
        case (_, false): devices.stop(kind)
        }
        refresh()
    }

    /// Whether this device can record motion at all (a simulator cannot).
    var motionAvailable: Bool { motion.isAvailable }

    /// Pick up what the devices have reported since the last look.
    func refresh() {
        let now = Clock.uptimeNs()
        var states = states
        var stalled = stalled
        for kind in MediaKind.allCases {
            states[kind] = recorder.state(kind)
            if recorder.isStalled(kind, now: now) { stalled.insert(kind) } else { stalled.remove(kind) }
        }
        self.stalled = stalled
        self.states = states
    }

    /// Kinds that are on but have stopped delivering: interrupted by a call
    /// or another app, or stalled. Key presses get nothing from them.
    private(set) var stalled: Set<MediaKind> = [] {
        didSet { if stalled != oldValue { onChange?() } }
    }

    func isStalled(_ kind: MediaKind) -> Bool {
        stalled.contains(kind)
    }

    /// The reasons anything that should be recording is not.
    var failures: [String] {
        MediaKind.allCases.compactMap { kind in
            if case .failed(let reason) = state(kind) { return reason }
            guard isStalled(kind) else { return nil }
            switch kind {
            case .audio: return "The microphone is on but not delivering (a call, or another app, has it?). Key presses get no audio until it does."
            case .video: return "The camera is on but not delivering (a call, or another app, has it?). Key presses get no video until it does."
            case .motion: return "The motion sensors are on but not delivering. Key presses get no motion until they do."
            }
        }
    }

    func suspend() {
        suspended = MediaKind.allCases.filter { state($0).isWanted }
        stopAll()
    }

    func resume() {
        for kind in suspended { set(kind, on: true) }
        suspended = []
    }

    func stopAll() {
        for kind in MediaKind.allCases { set(kind, on: false) }
    }

    #if targetEnvironment(simulator)
    /// See `MotionCapture.simulate`.
    func simulateTap() {
        if MotionCapture.simulate { motion.simulateTap() }
    }
    #endif
}

// MARK: - Microphone and camera

/// The microphone and the front camera, on one capture session: iOS runs
/// one session at a time, so the two share it, each joining and leaving as
/// it is switched on and off.
///
/// Audio buffers and video frames carry their time on the session's clock,
/// which converts to the uptime clock exactly. Video is kept as JPEG frames
/// about ten times a second, upright (a phone is held upright to type on):
/// 480 by 640.
final class DeviceCapture: NSObject, AVCaptureAudioDataOutputSampleBufferDelegate, AVCaptureVideoDataOutputSampleBufferDelegate, @unchecked Sendable {
    /// Video frames closer together than this are dropped.
    private static let frameIntervalNs: UInt64 = 100_000_000

    private struct Attached {
        var generation: UInt64
        var input: AVCaptureDeviceInput
        var output: AVCaptureOutput
    }

    private let recorder: SegmentRecorder
    /// Everything below is touched on this queue only; the session delivers
    /// on it too.
    private let queue = DispatchQueue(label: "hte.device-capture")
    private let session = AVCaptureSession()
    private let context = CIContext()
    /// The generation each kind was last switched on under, until it is
    /// switched off: what a late permission answer is checked against.
    private var wanted: [MediaKind: UInt64] = [:]
    private var attached: [MediaKind: Attached] = [:]
    private var lastFrameNs: UInt64 = 0
    private var cameraFacesUser = true
    private var observer: NSObjectProtocol?

    init(recorder: SegmentRecorder) {
        self.recorder = recorder
    }

    deinit {
        if let observer { NotificationCenter.default.removeObserver(observer) }
    }

    private static func names(_ kind: MediaKind) -> (thing: String, setting: String) {
        kind == .audio ? ("microphone", "Microphone") : ("camera", "Camera")
    }

    /// Switch the microphone (`.audio`) or the camera (`.video`) on. Asks
    /// for permission the first time; the answer may take as long as the
    /// user does.
    func start(_ kind: MediaKind) {
        let generation = recorder.begin(kind)
        queue.async { [self] in
            wanted[kind] = generation
            AVCaptureDevice.requestAccess(for: kind == .audio ? .audio : .video) { [self] granted in
                queue.async { [self] in
                    guard wanted[kind] == generation else { return }
                    guard granted else {
                        let (_, setting) = DeviceCapture.names(kind)
                        fail(kind, generation, "\(setting) access denied — enable it in Settings › Privacy & Security › \(setting)")
                        return
                    }
                    attach(kind, generation)
                }
            }
        }
    }

    func stop(_ kind: MediaKind) {
        recorder.end(kind)
        queue.async { [self] in
            wanted[kind] = nil
            detach(kind)
        }
    }

    private func fail(_ kind: MediaKind, _ generation: UInt64, _ reason: String) {
        wanted[kind] = nil
        detach(kind)
        recorder.fail(kind, generation: generation, reason: reason)
    }

    private func device(_ kind: MediaKind) -> AVCaptureDevice? {
        if kind == .audio { return AVCaptureDevice.default(for: .audio) }
        return AVCaptureDevice.default(.builtInWideAngleCamera, for: .video, position: .front)
            ?? AVCaptureDevice.default(for: .video)
    }

    private func attach(_ kind: MediaKind, _ generation: UInt64) {
        let (thing, _) = DeviceCapture.names(kind)
        guard let device = device(kind) else {
            fail(kind, generation, "This device has no \(thing)")
            return
        }
        do {
            let input = try AVCaptureDeviceInput(device: device)
            let output: AVCaptureOutput
            if kind == .audio {
                let audio = AVCaptureAudioDataOutput()
                audio.setSampleBufferDelegate(self, queue: queue)
                output = audio
            } else {
                let video = AVCaptureVideoDataOutput()
                video.videoSettings = [kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA]
                video.alwaysDiscardsLateVideoFrames = true
                video.setSampleBufferDelegate(self, queue: queue)
                output = video
            }
            session.beginConfiguration()
            defer { session.commitConfiguration() }
            guard session.canAddInput(input), session.canAddOutput(output) else {
                throw CaptureError("the \(thing) cannot be used right now")
            }
            session.addInput(input)
            session.addOutput(output)
            if kind == .video {
                if session.canSetSessionPreset(.vga640x480) { session.sessionPreset = .vga640x480 }
                // Frames arrive as the sensor has them, which is sideways;
                // each is turned upright as it is kept (see `upright`).
                cameraFacesUser = device.position != .back
                lastFrameNs = 0
            }
            attached[kind] = Attached(generation: generation, input: input, output: output)
        } catch {
            fail(kind, generation, "The \(thing) could not be started: \(error.localizedDescription)")
            return
        }
        if observer == nil {
            observer = NotificationCenter.default.addObserver(forName: AVCaptureSession.runtimeErrorNotification, object: session, queue: nil) { [weak self] notification in
                let error = notification.userInfo?[AVCaptureSessionErrorKey] as? NSError
                self?.queue.async { self?.stopped(error?.localizedDescription ?? "unknown error") }
            }
        }
        if !session.isRunning { session.startRunning() }
    }

    private func detach(_ kind: MediaKind) {
        guard let part = attached.removeValue(forKey: kind) else { return }
        session.beginConfiguration()
        session.removeInput(part.input)
        session.removeOutput(part.output)
        session.commitConfiguration()
        if attached.isEmpty, session.isRunning { session.stopRunning() }
    }

    /// The session gave up: nothing it was feeding is being recorded any more.
    private func stopped(_ why: String) {
        for (kind, part) in attached {
            fail(kind, part.generation, "The \(DeviceCapture.names(kind).thing) stopped: \(why)")
        }
    }

    /// The buffer's time on the uptime clock.
    private func uptimeNs(_ sampleBuffer: CMSampleBuffer, fallback: UInt64, now: UInt64) -> UInt64 {
        var time = CMSampleBufferGetPresentationTimeStamp(sampleBuffer)
        if let clock = session.synchronizationClock {
            time = CMSyncConvertTime(time, from: clock, to: CMClockGetHostTimeClock())
        }
        return Clock.plausible(Clock.ns(fromSeconds: CMTimeGetSeconds(time)), now: now, maxAgeNs: 2_000_000_000, fallback: fallback)
    }

    func captureOutput(_ output: AVCaptureOutput, didOutput sampleBuffer: CMSampleBuffer, from connection: AVCaptureConnection) {
        let now = Clock.uptimeNs()
        if let audio = attached[.audio], audio.output === output {
            guard let samples = DeviceCapture.mono16(sampleBuffer) else { return }
            let duration = UInt64(samples.pcm.count) * 1_000_000_000 / UInt64(samples.rate)
            let start = uptimeNs(sampleBuffer, fallback: now >= duration ? now - duration : 0, now: now)
            recorder.push(AudioChunk(startNs: start, sampleRate: samples.rate, samples: samples.pcm), generation: audio.generation)
        } else if let video = attached[.video], video.output === output {
            guard let pixels = CMSampleBufferGetImageBuffer(sampleBuffer) else { return }
            let pts = uptimeNs(sampleBuffer, fallback: now, now: now)
            guard pts >= lastFrameNs + DeviceCapture.frameIntervalNs * 9 / 10 else { return }
            lastFrameNs = pts
            let image = DeviceCapture.upright(CIImage(cvPixelBuffer: pixels), facingUser: cameraFacesUser)
            guard let colorSpace = CGColorSpace(name: CGColorSpace.sRGB),
                  let jpeg = context.jpegRepresentation(
                      of: image, colorSpace: colorSpace,
                      options: [kCGImageDestinationLossyCompressionQuality as CIImageRepresentationOption: 0.55]
                  )
            else { return }
            recorder.push(
                VideoFrame(
                    ptsNs: pts, durationNs: DeviceCapture.frameIntervalNs,
                    width: UInt32(image.extent.width.rounded()), height: UInt32(image.extent.height.rounded()), jpeg: jpeg
                ),
                generation: video.generation
            )
        }
    }

    /// A camera frame as it should be kept: upright when the phone is.
    ///
    /// A phone's camera sensors are mounted sideways, so a frame arrives
    /// wider than it is tall and lying on its side: the front camera's needs
    /// a quarter turn anticlockwise, the back camera's a quarter turn
    /// clockwise. (The front camera's was found the hard way: the first
    /// recordings from a phone came out sideways, and face detection on them
    /// found the faces upright only after that turn. Asking the capture
    /// connection to do the turning had not turned them.) A frame that is
    /// already taller than wide is left as it is.
    static func upright(_ image: CIImage, facingUser: Bool) -> CIImage {
        guard image.extent.width > image.extent.height else { return image }
        let turned = image.oriented(facingUser ? .left : .right)
        // Back to the origin, so that the frame is all of the picture.
        return turned.transformed(by: CGAffineTransform(translationX: -turned.extent.minX, y: -turned.extent.minY))
    }

    /// The buffer's audio, downmixed to 16-bit mono. Linear PCM only, which
    /// is all a microphone delivers: 16- or 32-bit integers or 32-bit
    /// floats, interleaved or one buffer per channel.
    static func mono16(_ sampleBuffer: CMSampleBuffer) -> (rate: UInt32, pcm: [Int16])? {
        guard let description = CMSampleBufferGetFormatDescription(sampleBuffer),
              let format = CMAudioFormatDescriptionGetStreamBasicDescription(description)?.pointee,
              format.mFormatID == kAudioFormatLinearPCM, format.mSampleRate > 0, format.mChannelsPerFrame > 0
        else { return nil }
        let frames = CMSampleBufferGetNumSamples(sampleBuffer)
        let channels = Int(format.mChannelsPerFrame)
        let isFloat = format.mFormatFlags & kAudioFormatFlagIsFloat != 0
        let interleaved = format.mFormatFlags & kAudioFormatFlagIsNonInterleaved == 0
        let bits = Int(format.mBitsPerChannel)
        guard frames > 0, (isFloat && bits == 32) || (!isFloat && (bits == 16 || bits == 32)) else { return nil }

        var sums = [Float](repeating: 0, count: frames)
        let read: ()? = try? sampleBuffer.withAudioBufferList { list, _ in
            // Interleaved: one buffer, a frame's channels side by side.
            // Otherwise: a buffer for each channel.
            let perFrame = interleaved ? channels : 1
            for buffer in list.prefix(interleaved ? 1 : channels) {
                guard let data = UnsafeRawPointer(buffer.mData) else { continue }
                let count = min(Int(buffer.mDataByteSize) / (bits / 8) / perFrame, frames)
                for frame in 0..<count {
                    for channel in 0..<perFrame {
                        let i = frame * perFrame + channel
                        if isFloat {
                            sums[frame] += data.loadUnaligned(fromByteOffset: i * 4, as: Float.self)
                        } else if bits == 16 {
                            sums[frame] += Float(data.loadUnaligned(fromByteOffset: i * 2, as: Int16.self)) / 32768
                        } else {
                            sums[frame] += Float(data.loadUnaligned(fromByteOffset: i * 4, as: Int32.self)) / 2_147_483_648
                        }
                    }
                }
            }
        }
        guard read != nil else { return nil }
        let pcm = sums.map { sum -> Int16 in
            // A sample that is not a number is silence, not full volume
            // (which is what clamping it would make of it).
            let mean = sum / Float(channels)
            guard mean.isFinite else { return 0 }
            return Int16(max(-1, min(1, mean)) * 32767)
        }
        return (UInt32(format.mSampleRate), pcm)
    }
}

struct CaptureError: LocalizedError {
    var errorDescription: String?

    init(_ description: String) {
        errorDescription = description
    }
}
