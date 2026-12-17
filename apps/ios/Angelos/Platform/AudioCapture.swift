#if canImport(AVFoundation)
@preconcurrency import AVFoundation
import Foundation

/// In-memory audio capture & playback (`Owner Decision 3`), from the Mac app; on iOS each start
/// sets up the shared `AVAudioSession` first:
/// - Microphone capture starts only after explicit user action & OS permission grant.
/// - Encodes WAV / 16 kHz mono int16 LE PCM purely in memory (`Data`); zero temp files or logs.
@MainActor
final class LiveAudioController: NSObject, AudioControllerProtocol, AVAudioPlayerDelegate {
    /// 5 minutes of 16 kHz mono int16 PCM (~9.6 MB) caps in-memory dictation buffer growth.
    static let maxDictationPcmBytes = 16_000 * 2 * 300

    var onCaptureInterrupted: (@MainActor (String?) -> Void)?
    var onDictationLimitReached: (@MainActor () -> Void)?

    private var audioEngine: AVAudioEngine?
    private var capturedSamples = Data()
    private var captureSampleRate: Double = 16_000
    private var recordingMode: RecordingMode = .idle
    private var player: AVAudioPlayer?
    private var playbackFinishHandler: (@Sendable () -> Void)?
    nonisolated(unsafe) private var notificationObservers: [NSObjectProtocol] = []

    private enum RecordingMode {
        case idle
        case dictation
        case wake
    }

    override init() {
        super.init()
        let center = NotificationCenter.default
        let interruption = center.addObserver(
            forName: AVAudioSession.interruptionNotification,
            object: AVAudioSession.sharedInstance(),
            queue: .main
        ) { [weak self] note in
            let rawType = (note.userInfo?[AVAudioSessionInterruptionTypeKey] as? NSNumber)?.uintValue
            guard let rawType, AVAudioSession.InterruptionType(rawValue: rawType) == .began else { return }
            Task { @MainActor [weak self] in
                self?.handleInterruption(reason: "Audio was interrupted.")
            }
        }
        let configChange = center.addObserver(
            forName: .AVAudioEngineConfigurationChange,
            object: nil,
            queue: .main
        ) { [weak self] note in
            let changedId = (note.object as AnyObject?).map(ObjectIdentifier.init)
            Task { @MainActor [weak self] in
                guard let self, let engine = self.audioEngine, changedId == ObjectIdentifier(engine) else { return }
                self.handleInterruption(reason: "Audio input route changed.")
            }
        }
        notificationObservers = [interruption, configChange]
    }

    deinit {
        for observer in notificationObservers {
            NotificationCenter.default.removeObserver(observer)
        }
    }

    private func handleInterruption(reason: String) {
        switch recordingMode {
        case .dictation:
            // Stop the microphone and release the audio session, keeping `capturedSamples` so
            // the model can transcribe or recover what was recorded before the interruption.
            stopEngine()
            recordingMode = .idle
            onCaptureInterrupted?(reason)
        case .wake:
            stopCapture()
            onCaptureInterrupted?(reason)
        case .idle:
            break
        }
        if player != nil {
            let done = playbackFinishHandler
            stopPlayback()
            done?()
        }
    }

    func requestMicrophoneAccess() async -> Bool {
        switch AVCaptureDevice.authorizationStatus(for: .audio) {
        case .authorized:
            return true
        case .notDetermined:
            return await withCheckedContinuation { continuation in
                AVCaptureDevice.requestAccess(for: .audio) { granted in
                    continuation.resume(returning: granted)
                }
            }
        case .denied, .restricted:
            return false
        @unknown default:
            return false
        }
    }

    /// iOS routes no microphone or speaker to the app until its audio session asks for them.
    private func activateSession(recording: Bool) throws {
        let session = AVAudioSession.sharedInstance()
        if recording {
            try session.setCategory(.playAndRecord, mode: .default, options: [.defaultToSpeaker])
        } else {
            try session.setCategory(.playback, mode: .spokenAudio)
        }
        try session.setActive(true)
    }

    /// Release the audio session once neither capture nor playback is active so other apps' audio resumes.
    private func deactivateSessionIfIdle() {
        guard audioEngine == nil, player == nil else { return }
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    }

    func startDictationCapture() throws {
        stopCapture()
        try activateSession(recording: true)
        do {
            let engine = AVAudioEngine()
            let input = engine.inputNode
            let inputFormat = input.outputFormat(forBus: 0)
            guard inputFormat.sampleRate > 0, inputFormat.channelCount > 0 else {
                throw AudioCaptureError.noInputDevice
            }
            guard let targetFormat = AVAudioFormat(
                commonFormat: .pcmFormatInt16,
                sampleRate: 16_000,
                channels: 1,
                interleaved: true
            ), let converter = AVAudioConverter(from: inputFormat, to: targetFormat) else {
                throw AudioCaptureError.unsupportedFormat
            }

            capturedSamples = Data()
            captureSampleRate = 16_000
            recordingMode = .dictation
            audioEngine = engine

            input.installTap(onBus: 0, bufferSize: 4096, format: inputFormat) { [weak self] buffer, _ in
                guard let pcm = Self.convertToInt16Mono(buffer: buffer, converter: converter, targetFormat: targetFormat) else { return }
                Task { @MainActor [weak self] in
                    guard let self, self.recordingMode == .dictation else { return }
                    let remaining = Self.maxDictationPcmBytes - self.capturedSamples.count
                    if pcm.count >= remaining {
                        // The cap: stop listening but keep the samples, so the model's
                        // `stopDictationCapture` still gets the five minutes to transcribe.
                        if remaining > 0 { self.capturedSamples.append(pcm.prefix(remaining)) }
                        self.stopEngine()
                        self.recordingMode = .idle
                        self.onDictationLimitReached?()
                    } else {
                        self.capturedSamples.append(pcm)
                    }
                }
            }
            engine.prepare()
            try engine.start()
        } catch {
            stopCapture()
            throw error
        }
    }

    func stopDictationCapture() -> Data {
        let pcm = capturedSamples
        let rate = UInt32(captureSampleRate)
        stopCapture()
        guard !pcm.isEmpty else { return Data() }
        return Self.encodeWavInMemory(pcmInt16LE: pcm, sampleRate: rate, channels: 1)
    }

    func startWakeCapture(sampleRate: UInt32, onPcmFrame: @escaping @Sendable (Data) -> Void) throws {
        stopCapture()
        try activateSession(recording: true)
        do {
            let targetRate = Double(sampleRate == 0 ? 16_000 : sampleRate)
            let engine = AVAudioEngine()
            let input = engine.inputNode
            let inputFormat = input.outputFormat(forBus: 0)
            guard inputFormat.sampleRate > 0, inputFormat.channelCount > 0 else {
                throw AudioCaptureError.noInputDevice
            }
            guard let targetFormat = AVAudioFormat(
                commonFormat: .pcmFormatInt16,
                sampleRate: targetRate,
                channels: 1,
                interleaved: true
            ), let converter = AVAudioConverter(from: inputFormat, to: targetFormat) else {
                throw AudioCaptureError.unsupportedFormat
            }

            recordingMode = .wake
            audioEngine = engine
            input.installTap(onBus: 0, bufferSize: 2048, format: inputFormat) { buffer, _ in
                guard let pcm = Self.convertToInt16Mono(buffer: buffer, converter: converter, targetFormat: targetFormat),
                      !pcm.isEmpty else { return }
                onPcmFrame(pcm)
            }
            engine.prepare()
            try engine.start()
        } catch {
            stopCapture()
            throw error
        }
    }

    func stopCapture() {
        stopEngine()
        recordingMode = .idle
        capturedSamples.removeAll(keepingCapacity: false)
    }

    /// Stop the microphone (and release the session when nothing plays), keeping what was captured.
    private func stopEngine() {
        if let engine = audioEngine {
            engine.inputNode.removeTap(onBus: 0)
            engine.stop()
            audioEngine = nil
        }
        deactivateSessionIfIdle()
    }

    func playAudio(_ data: Data, onFinish: @escaping @Sendable () -> Void) throws {
        stopPlayback()
        // Recording keeps its session; it already plays through the speaker.
        if recordingMode == .idle { try activateSession(recording: false) }
        do {
            let audioPlayer = try AVAudioPlayer(data: data)
            audioPlayer.delegate = self
            player = audioPlayer
            playbackFinishHandler = onFinish
            guard audioPlayer.play() else {
                throw AudioCaptureError.playbackFailed
            }
        } catch {
            player = nil
            playbackFinishHandler = nil
            deactivateSessionIfIdle()
            throw error
        }
    }

    func stopPlayback() {
        player?.stop()
        player = nil
        playbackFinishHandler = nil
        deactivateSessionIfIdle()
    }

    nonisolated func audioPlayerDidFinishPlaying(_ player: AVAudioPlayer, successfully flag: Bool) {
        Task { @MainActor [weak self, weak player] in
            guard let self, let player, self.player === player else { return }
            let done = self.playbackFinishHandler
            self.player = nil
            self.playbackFinishHandler = nil
            self.deactivateSessionIfIdle()
            done?()
        }
    }

    nonisolated func audioPlayerDecodeErrorDidOccur(_ player: AVAudioPlayer, error: Error?) {
        Task { @MainActor [weak self, weak player] in
            guard let self, let player, self.player === player else { return }
            let done = self.playbackFinishHandler
            self.player = nil
            self.playbackFinishHandler = nil
            self.deactivateSessionIfIdle()
            done?()
        }
    }

    private nonisolated static func convertToInt16Mono(
        buffer: AVAudioPCMBuffer,
        converter: AVAudioConverter,
        targetFormat: AVAudioFormat
    ) -> Data? {
        let ratio = targetFormat.sampleRate / buffer.format.sampleRate
        let capacity = AVAudioFrameCount(max(1, Int((Double(buffer.frameLength) * ratio).rounded(.up))))
        guard let out = AVAudioPCMBuffer(pcmFormat: targetFormat, frameCapacity: capacity) else { return nil }
        final class InputBox: @unchecked Sendable {
            var consumed = false
            let buf: AVAudioPCMBuffer
            init(_ b: AVAudioPCMBuffer) { self.buf = b }
        }
        let box = InputBox(buffer)
        var error: NSError?
        converter.convert(to: out, error: &error) { _, status in
            if box.consumed {
                status.pointee = .noDataNow
                return nil
            }
            box.consumed = true
            status.pointee = .haveData
            return box.buf
        }
        if error != nil || out.frameLength == 0 { return nil }
        guard let ptr = out.int16ChannelData?[0] else { return nil }
        return Data(bytes: ptr, count: Int(out.frameLength) * MemoryLayout<Int16>.size)
    }

    private nonisolated static func encodeWavInMemory(pcmInt16LE: Data, sampleRate: UInt32, channels: UInt16) -> Data {
        let bitsPerSample: UInt16 = 16
        let byteRate = sampleRate * UInt32(channels) * UInt32(bitsPerSample / 8)
        let blockAlign = channels * (bitsPerSample / 8)
        let dataSize = UInt32(pcmInt16LE.count)
        let chunkSize = 36 &+ dataSize

        var wav = Data(capacity: 44 + pcmInt16LE.count)
        func appendLE(_ v: UInt32) {
            var le = v.littleEndian
            wav.append(Data(bytes: &le, count: 4))
        }
        func appendLE16(_ v: UInt16) {
            var le = v.littleEndian
            wav.append(Data(bytes: &le, count: 2))
        }
        wav.append(contentsOf: "RIFF".utf8)
        appendLE(chunkSize)
        wav.append(contentsOf: "WAVE".utf8)
        wav.append(contentsOf: "fmt ".utf8)
        appendLE(16)
        appendLE16(1) // PCM
        appendLE16(channels)
        appendLE(sampleRate)
        appendLE(byteRate)
        appendLE16(blockAlign)
        appendLE16(bitsPerSample)
        wav.append(contentsOf: "data".utf8)
        appendLE(dataSize)
        wav.append(pcmInt16LE)
        return wav
    }
}
#endif
