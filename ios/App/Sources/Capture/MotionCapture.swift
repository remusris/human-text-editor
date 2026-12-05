import CoreMotion
import HTECore

/// The accelerometer and the gyroscope, a hundred times a second.
///
/// A phone is not typed on the way a keyboard is: the on-screen keyboard
/// tells an app what text arrived and nothing about the touch. But a finger
/// landing on the glass jolts the phone, and the motion sensors feel it. So
/// here motion does the job the keyboard device layer does on the desktop:
/// it is the physical trace of the key press.
final class MotionCapture: @unchecked Sendable {
    static let sampleRate = 100.0

    private let recorder: SegmentRecorder
    private let manager = CMMotionManager()
    private let queue: OperationQueue = {
        let queue = OperationQueue()
        queue.name = "hte.motion-capture"
        queue.maxConcurrentOperationCount = 1
        return queue
    }()
    #if targetEnvironment(simulator)
    private var simulated: DispatchSourceTimer?
    private let simulatedQueue = DispatchQueue(label: "hte.motion-simulated")
    /// Until when the made-up phone is being jolted by a tap.
    private var joltUntilNs: UInt64 = 0
    #endif

    init(recorder: SegmentRecorder) {
        self.recorder = recorder
    }

    var isAvailable: Bool {
        #if targetEnvironment(simulator)
        if MotionCapture.simulate { return true }
        #endif
        return manager.isDeviceMotionAvailable
    }

    func start() {
        let generation = recorder.begin(.motion)
        #if targetEnvironment(simulator)
        if MotionCapture.simulate {
            startSimulated(generation)
            return
        }
        #endif
        guard manager.isDeviceMotionAvailable else {
            recorder.fail(.motion, generation: generation, reason: "This device has no motion sensors")
            return
        }
        let periodNs = UInt64(1_000_000_000 / MotionCapture.sampleRate)
        let recorder = recorder
        manager.deviceMotionUpdateInterval = 1 / MotionCapture.sampleRate
        manager.startDeviceMotionUpdates(to: queue) { motion, error in
            guard let motion else {
                if let error {
                    recorder.fail(.motion, generation: generation, reason: "The motion sensors stopped: \(error.localizedDescription)")
                }
                return
            }
            let now = Clock.uptimeNs()
            // What the accelerometer measures is gravity plus what the hand
            // does; Core Motion reports the two apart.
            let gravity = motion.gravity, user = motion.userAcceleration, rotation = motion.rotationRate
            recorder.push(
                MotionSample(
                    tNs: Clock.plausible(Clock.ns(fromSeconds: motion.timestamp), now: now, maxAgeNs: 2_000_000_000, fallback: now),
                    periodNs: periodNs,
                    accel: (Float(gravity.x + user.x), Float(gravity.y + user.y), Float(gravity.z + user.z)),
                    gyro: (Float(rotation.x), Float(rotation.y), Float(rotation.z))
                ),
                generation: generation
            )
        }
    }

    func stop() {
        recorder.end(.motion)
        manager.stopDeviceMotionUpdates()
        #if targetEnvironment(simulator)
        simulated?.cancel()
        simulated = nil
        #endif
    }

    // MARK: Simulator

    #if targetEnvironment(simulator)
    /// A simulator has no motion sensors. Launched with `-SimulatedMotion
    /// YES` it makes motion up, so that the rest of the path (segments,
    /// export, the inspector's plot) can be exercised without a phone. None
    /// of this is compiled for a device, and an export made in a simulator
    /// names the simulator as its source.
    static var simulate: Bool { UserDefaults.standard.bool(forKey: "SimulatedMotion") }

    /// Text arrived from the on-screen keyboard: make the made-up phone
    /// feel the tap.
    func simulateTap() {
        simulatedQueue.async { [self] in joltUntilNs = Clock.uptimeNs() + 30_000_000 }
    }

    private func startSimulated(_ generation: UInt64) {
        let periodNs = UInt64(1_000_000_000 / MotionCapture.sampleRate)
        let timer = DispatchSource.makeTimerSource(queue: simulatedQueue)
        timer.schedule(deadline: .now(), repeating: .nanoseconds(Int(periodNs)), leeway: .milliseconds(1))
        timer.setEventHandler { [self] in
            let now = Clock.uptimeNs()
            let jolt: Float = now < joltUntilNs ? Float.random(in: 0.08...0.2) : 0
            func noise(_ size: Float) -> Float { Float.random(in: -size...size) }
            // Held at an angle, a little unsteadily.
            recorder.push(
                MotionSample(
                    tNs: now, periodNs: periodNs,
                    accel: (0.05 + noise(0.004), -0.62 + noise(0.004) - jolt * 0.3, -0.78 + noise(0.004) - jolt),
                    gyro: (noise(0.01) + jolt * 2.5, noise(0.01) + jolt, noise(0.01))
                ),
                generation: generation
            )
        }
        simulated = timer
        timer.resume()
    }
    #endif
}
