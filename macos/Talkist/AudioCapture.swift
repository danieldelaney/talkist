import AVFAudio
import AVFoundation
import Foundation

/// Bounded FIFO queue for utterances awaiting offline ASR decoding.
/// Keeps rapid back-to-back dictations in order instead of silently dropping
/// while a previous utterance finishes decoding.
final class UtteranceQueue<T> {
    private let capacity: Int
    private let cond = NSCondition()
    private var items: [T] = []

    init(capacity: Int = 4) {
        self.capacity = max(1, capacity)
    }

    func enqueue(_ value: T) -> Bool {
        cond.lock()
        defer { cond.unlock() }
        guard items.count < capacity else { return false }
        items.append(value)
        cond.signal()
        return true
    }

    func dequeue() -> T {
        cond.lock()
        defer { cond.unlock() }
        while items.isEmpty {
            cond.wait()
        }
        return items.removeFirst()
    }

    var count: Int {
        cond.lock()
        defer { cond.unlock() }
        return items.count
    }
}

/// Multi-producer channel for tray status, supporting timed waits for the tray
/// anti-flicker hysteresis loop.
final class StatusChannel {
    private let cond = NSCondition()
    private var queue: [Status] = []

    func send(_ status: Status) {
        cond.lock()
        queue.append(status)
        cond.signal()
        cond.unlock()
    }

    func recv(timeout: TimeInterval?) -> Status? {
        cond.lock()
        defer { cond.unlock() }
        if queue.isEmpty {
            if let timeout {
                if !cond.wait(until: Date().addingTimeInterval(timeout)) { return nil }
            } else {
                cond.wait()
            }
        }
        return queue.isEmpty ? nil : queue.removeFirst()
    }
}

enum Cmd {
    case start
    case stopSend
    case cancel
}

enum Status: Equatable {
    case idle
    case recording
    case transcribing
    case downloading
}

/// Mic capture actor: a serial queue owns the AVAudioEngine lifecycle, while
/// audio tap callbacks append 16 kHz mono frames directly under `sampleLock`
/// so stopping never drops trailing audio frames.
final class AudioCapture {
    private static let maxRecordingDuration: TimeInterval = 5 * 60
    private static let maxSamples = 16000 * 5 * 60
    private static let minUtteranceSamples = 3200 // 0.2 s at 16 kHz

    private let queue = DispatchQueue(label: "com.talkist.audio")
    private let asrQueue: UtteranceQueue<[Float]>
    private let statusChannel: StatusChannel
    private let sampleLock = NSLock()
    private var samples: [Float] = []
    private var engine: AVAudioEngine?
    private var converter: AVAudioConverter?
    private var maxDurationTimer: DispatchWorkItem?
    private var recording = false
    private var startRequested = false

    init(asrQueue: UtteranceQueue<[Float]>, statusChannel: StatusChannel) {
        self.asrQueue = asrQueue
        self.statusChannel = statusChannel
    }

    func send(_ cmd: Cmd) {
        queue.async { [weak self] in self?.handle(cmd) }
    }

    private func handle(_ cmd: Cmd) {
        switch cmd {
        case .start:
            startRequested = true
            guard !recording else { return }
            if #available(macOS 14.0, *) {
                switch AVAudioApplication.shared.recordPermission {
                case .granted:
                    beginRecording()
                case .undetermined:
                    AVAudioApplication.requestRecordPermission { [weak self] granted in
                        self?.queue.async {
                            guard let self, self.startRequested, granted else { return }
                            self.beginRecording()
                        }
                    }
                case .denied:
                    logStderr("microphone permission not granted")
                @unknown default:
                    logStderr("unknown microphone authorization state")
                }
                return
            }
            switch AVCaptureDevice.authorizationStatus(for: .audio) {
            case .authorized:
                beginRecording()
            case .notDetermined:
                AVCaptureDevice.requestAccess(for: .audio) { [weak self] granted in
                    self?.queue.async {
                        guard let self, self.startRequested, granted else { return }
                        self.beginRecording()
                    }
                }
            case .denied, .restricted:
                logStderr("microphone permission not granted")
            @unknown default:
                logStderr("unknown microphone authorization state")
            }
        case .stopSend:
            startRequested = false
            stopAndSend()
        case .cancel:
            startRequested = false
            cancelRecording()
        }
    }

    private func beginRecording() {
        do {
            try startRecording()
            recording = true
            scheduleMaxDurationGuard()
            statusChannel.send(.recording)
        } catch {
            logStderr("mic start failed: \(error.localizedDescription)")
            teardownEngine()
        }
    }

    private func scheduleMaxDurationGuard() {
        maxDurationTimer?.cancel()
        let timer = DispatchWorkItem { [weak self] in
            guard let self, self.recording else { return }
            logStderr("max recording duration reached; stopping")
            self.startRequested = false
            self.stopAndSend()
        }
        maxDurationTimer = timer
        queue.asyncAfter(deadline: .now() + Self.maxRecordingDuration, execute: timer)
    }

    private func startRecording() throws {
        let engine = AVAudioEngine()
        let input = engine.inputNode
        let native = input.outputFormat(forBus: 0)
        sampleLock.lock()
        samples = []
        sampleLock.unlock()
        converter = nil

        if native.sampleRate != 16000 || native.channelCount != 1 {
            let target = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: 16000, channels: 1, interleaved: false)!
            converter = AVAudioConverter(from: native, to: target)
        }
        input.installTap(onBus: 0, bufferSize: 2048, format: native) { [weak self] buffer, _ in
            guard let self else { return }
            if self.converter != nil {
                self.convert(buffer)
            } else if buffer.format.channelCount == 1 {
                self.appendDirect(buffer)
            } else {
                self.appendMixdown(buffer)
            }
        }
        engine.prepare()
        try engine.start()
        self.engine = engine
    }

    private func appendDirect(_ buffer: AVAudioPCMBuffer) {
        guard let channel = buffer.floatChannelData?[0], buffer.frameLength > 0 else { return }
        appendFrames(UnsafeBufferPointer(start: channel, count: Int(buffer.frameLength)))
    }

    private func appendMixdown(_ buffer: AVAudioPCMBuffer) {
        guard let channel = buffer.floatChannelData, buffer.frameLength > 0 else { return }
        let frames = Int(buffer.frameLength)
        let ch = Int(buffer.format.channelCount)
        var mixed = [Float](repeating: 0, count: frames)
        for c in 0..<ch {
            let p = UnsafeBufferPointer(start: channel[c], count: frames)
            for i in 0..<frames { mixed[i] += p[i] }
        }
        for i in 0..<frames { mixed[i] /= Float(ch) }
        mixed.withUnsafeBufferPointer { appendFrames($0) }
    }

    private func convert(_ buffer: AVAudioPCMBuffer) {
        guard let converter, buffer.frameLength > 0 else { return }
        let ratio = 16000.0 / buffer.format.sampleRate
        let capacity = AVAudioFrameCount(ceil(Double(buffer.frameLength) * ratio) + 64)
        guard let out = AVAudioPCMBuffer(pcmFormat: converter.outputFormat, frameCapacity: capacity) else { return }
        var fed = false
        var err: NSError?
        let status = converter.convert(to: out, error: &err) { _, outStatus in
            if fed {
                outStatus.pointee = .noDataNow
                return nil
            }
            fed = true
            outStatus.pointee = .haveData
            return buffer
        }
        if status == .error {
            logStderr("resample failed: \(err?.localizedDescription ?? "?")")
            return
        }
        if status == .haveData, let channel = out.floatChannelData?[0], out.frameLength > 0 {
            appendFrames(UnsafeBufferPointer(start: channel, count: Int(out.frameLength)))
        }
    }

    private func appendFrames(_ frames: UnsafeBufferPointer<Float>) {
        sampleLock.lock()
        defer { sampleLock.unlock() }
        let remaining = Self.maxSamples - samples.count
        guard remaining > 0 else { return }
        if frames.count <= remaining {
            samples.append(contentsOf: frames)
        } else {
            samples.append(contentsOf: frames.prefix(remaining))
        }
    }

    private func teardownEngine() {
        maxDurationTimer?.cancel()
        maxDurationTimer = nil
        guard let engine else { return }
        engine.inputNode.removeTap(onBus: 0)
        engine.stop()
        self.engine = nil
        converter = nil
    }

    private func cancelRecording() {
        guard recording else { return }
        teardownEngine()
        recording = false
        sampleLock.lock()
        samples = []
        sampleLock.unlock()
        statusChannel.send(.idle)
    }

    private func stopAndSend() {
        guard recording else { return }
        teardownEngine()
        recording = false
        sampleLock.lock()
        let captured = samples
        samples = []
        sampleLock.unlock()

        if captured.count < Self.minUtteranceSamples {
            statusChannel.send(.idle)
            return
        }
        statusChannel.send(.transcribing)
        if !asrQueue.enqueue(captured) {
            logStderr("asr queue full, utterance dropped")
            statusChannel.send(.idle)
        }
    }
}

func logStderr(_ line: String) {
    FileHandle.standardError.write(Data((line + "\n").utf8))
}
