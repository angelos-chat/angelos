import Foundation
import HermesCore
import XCTest
@testable import Angelos

@MainActor
private final class FakeAudioController: AudioControllerProtocol {
    var onCaptureInterrupted: (@MainActor (String?) -> Void)?
    var onDictationLimitReached: (@MainActor () -> Void)?
    var permissionGranted = true
    var dictationClip = Data("RIFFclipdata".utf8)
    var dictationStarted = false
    var dictationStartCount = 0
    var wakeStarted = false
    var wakeCaptureError: Error?
    var stopCaptureCount = 0
    var stopPlaybackCount = 0
    var playedAudioData: [Data] = []
    private var wakeFrameCallback: (@Sendable (Data) -> Void)?

    func requestMicrophoneAccess() async -> Bool { permissionGranted }

    func startDictationCapture() throws {
        dictationStarted = true
        dictationStartCount += 1
    }

    func stopDictationCapture() -> Data {
        dictationStarted = false
        stopCaptureCount += 1
        return dictationClip
    }

    func startWakeCapture(sampleRate: UInt32, onPcmFrame: @escaping @Sendable (Data) -> Void) throws {
        if let wakeCaptureError {
            throw wakeCaptureError
        }
        wakeStarted = true
        wakeFrameCallback = onPcmFrame
    }

    func emitWakeFrame(_ data: Data) {
        wakeFrameCallback?(data)
    }

    func stopCapture() {
        dictationStarted = false
        wakeStarted = false
        wakeFrameCallback = nil
        stopCaptureCount += 1
    }

    func playAudio(_ data: Data, onFinish: @escaping @Sendable () -> Void) throws {
        playedAudioData.append(data)
        onFinish()
    }

    func stopPlayback() {
        stopPlaybackCount += 1
    }
}

/// Batch 9 Slice 5: Voice STT dictation, TTS read-aloud, and client-capture wake word
/// (`Owner Decision 3`: off by default, OS permission required, zero audio persisted).
@MainActor
final class Batch9VoiceWakeTests: XCTestCase {
    private var configDir: URL!
    private var defaults: UserDefaults!
    private var suite: String!
    private var fake: FakeGatewayClient!
    private var audio: FakeAudioController!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-batch9-slice5-\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suite)
        fake = FakeGatewayClient()
        audio = FakeAudioController()
        model = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.path), client: fake, defaults: defaults)
        model.audioController = audio
    }

    override func tearDown() async throws {
        model.shutdown()
        defaults.removePersistentDomain(forName: suite)
        try? FileManager.default.removeItem(at: configDir)
    }

    private func gateway(_ id: String = "g1") -> GatewayConfig {
        GatewayConfig(
            id: id, name: id.uppercased(), endpoint: "wss://gw.example/api/ws", authToken: nil, operatorName: "ops",
            isActive: false, mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil,
            sshRemotePort: nil, credentialKind: "session_token"
        )
    }

    private func eventually(_ what: String, _ condition: () -> Bool) async {
        for _ in 0..<400 {
            if condition() { return }
            try? await Task.sleep(for: .milliseconds(5))
        }
        XCTFail("timed out waiting for \(what)")
    }

    private func connectedGateway(_ id: String = "g1") async throws {
        try model.addGateway(gateway(id))
        await eventually("\(id) connected") { model.isConnected(id) && model.sidebar[id] != nil }
    }

    func testWakeWordStartsOffByDefaultRequiresPermissionAndStreamsPcmOnlyWhenOptedIn() async throws {
        XCTAssertFalse(model.voice.optedIn)
        XCTAssertFalse(model.voice.wakeListening)
        XCTAssertFalse(model.voice.hasActiveMicCapture)

        try await connectedGateway("g1")
        XCTAssertEqual(fake.calls("wakeStart"), [], "wake word never auto-arms on connect")
        XCTAssertFalse(audio.wakeStarted)

        let scope = ProfileScope(gatewayId: "g1", profile: "default")
        audio.permissionGranted = false
        await model.setWakeWordEnabled(true, scope: scope)
        XCTAssertTrue(model.voice.micPermissionDenied)
        XCTAssertFalse(model.voice.wakeListening)
        XCTAssertEqual(fake.calls("wakeStart"), [])

        audio.permissionGranted = true
        // Focus an active session first so we verify `wake.start` omits `session_id` (P2-1).
        model.openSession(gatewayId: "g1", sessionId: "s-focused", profile: "default", title: "Focused Chat")
        await model.setWakeWordEnabled(true, scope: scope)
        XCTAssertTrue(model.voice.optedIn)
        XCTAssertTrue(model.voice.wakeListening)
        XCTAssertTrue(audio.wakeStarted)
        XCTAssertNil(fake.voiceStorage.wakeSessionId)

        fake.voiceStorage.emitWakeOnNextFeed = true
        audio.emitWakeFrame(Data(repeating: 0x01, count: 2048))
        await eventually("wake pcm chunk forwarded and detection starts dictation over gateway channel") {
            fake.calls("wakeFeed").contains("wakeFeed g1 bytes=2048 rate=16000")
                && model.voice.lastWakeDetection?.phrase == "Hey Hermes"
                && model.focusedTab?.profile == "work"
                && audio.dictationStarted
                && model.voice.recordingTabId == model.focusedTab?.id
        }
        XCTAssertNotNil(model.composerFocusRequest)
        XCTAssertTrue(model.voice.wakePaused)
        XCTAssertFalse(audio.wakeStarted)
        XCTAssertEqual(fake.calls("wakeResume"), [], "wake must stay paused until the triggered voice turn ends")

        // Ending the voice turn releases STT and re-arms wake so a second trigger works.
        await model.stopDictationAndTranscribe()
        await eventually("wake re-armed for second trigger after dictation turn") {
            !model.voice.wakePaused && audio.wakeStarted
                && fake.calls("wakeResume").contains("wakeResume g1")
                && fake.calls("wakeStatus").contains("wakeStatus g1 surface=gui")
        }
        fake.voiceStorage.wakeDetectedProfile = "research"
        fake.voiceStorage.emitWakeOnNextFeed = true
        audio.emitWakeFrame(Data(repeating: 0x02, count: 2048))
        await eventually("second wake detection delivered and starts dictation") {
            fake.voiceStorage.fedFrames.count == 2
                && model.focusedTab?.profile == "research"
                && audio.dictationStarted
        }
        await model.stopDictationAndTranscribe()

        await model.setWakeWordEnabled(false, scope: scope)
        XCTAssertFalse(model.voice.optedIn)
        XCTAssertFalse(model.voice.wakeListening)
        XCTAssertFalse(audio.wakeStarted)
        XCTAssertTrue(fake.calls("wakeStop").contains("wakeStop g1 persist=true"))
    }

    func testWakeDetectionStartsDictationInFocusedTabAndDoesNotRearmEarly() async throws {
        try await connectedGateway("g1")
        let scope = ProfileScope(gatewayId: "g1", profile: "default")
        await model.setWakeWordEnabled(true, scope: scope)
        XCTAssertTrue(audio.wakeStarted)

        model.openSession(gatewayId: "g1", sessionId: "s-focus", profile: "default", title: "Focus")
        let focusedId = try XCTUnwrap(model.focusedTab?.id)

        // Simulate upstream `wake.detected` on the focused tab (no new session).
        fake.voiceStorage.wakePaused = true
        model.apply(.gateway(
            gatewayId: "g1",
            type: "wake.detected",
            payloadJson: #"{"phrase":"Hey Hermes","profile":"default","start_new_session":false}"#
        ))
        XCTAssertTrue(model.voice.wakePaused)
        XCTAssertFalse(audio.wakeStarted)

        await eventually("dictation started in focused tab") {
            audio.dictationStarted && model.voice.recordingTabId == focusedId
        }
        // Wait beyond the old 50 ms auto-resume window and verify wake stays paused while recording.
        try? await Task.sleep(for: .milliseconds(80))
        XCTAssertEqual(fake.calls("wakeResume"), [])
        XCTAssertFalse(audio.wakeStarted)

        await model.stopDictationAndTranscribe()
        XCTAssertEqual(model.draft(for: focusedId), "hello from fake mic")
        await eventually("wake reconciled and resumed only after dictation completes") {
            fake.calls("wakeResume").contains("wakeResume g1")
                && fake.calls("wakeStatus").contains("wakeStatus g1 surface=gui")
                && !model.voice.wakePaused
                && audio.wakeStarted
        }
    }

    func testWakeCaptureSuspendsOnConnectionLossAndRearmsOnReconnectViaStatusThenStart() async throws {
        try await connectedGateway("g1")
        let scope = ProfileScope(gatewayId: "g1", profile: "default")
        await model.setWakeWordEnabled(true, scope: scope)
        XCTAssertTrue(audio.wakeStarted)
        XCTAssertTrue(model.voice.optedIn)

        // Transient drop stops capture immediately while preserving user opt-in.
        model.apply(.connection(gatewayId: "g1", status: .reconnecting(attempt: 1, delayMs: 500, message: "blip")))
        XCTAssertFalse(audio.wakeStarted)
        XCTAssertFalse(model.voice.wakeListening)
        XCTAssertTrue(model.voice.optedIn)

        // Reconnect hits a new socket (`wakeStatus` returns not_owner / listening=false until `wakeStart`).
        fake.simulateNewSocket()
        let unownedStatus = try await fake.wakeStatus(gatewayId: "g1", profile: "default", surface: "gui", clientCapture: true)
        XCTAssertFalse(unownedStatus.ownedByCaller)
        XCTAssertFalse(unownedStatus.listening)

        model.apply(.connection(gatewayId: "g1", status: .connected))
        await eventually("wake re-armed on reconnect via wake.status then wake.start without persist") {
            model.voice.wakeListening
                && audio.wakeStarted
                && fake.calls("wakeStart").contains("wakeStart g1 surface=gui persist=- client=true session=-")
        }

        // Subsequent frame feeds cleanly against the newly claimed socket lease.
        audio.emitWakeFrame(Data(repeating: 0x05, count: 640))
        await eventually("re-armed frame fed") { fake.voiceStorage.fedFrames.count == 1 }
    }

    func testFiveConsecutiveRefusedWakeFeedFramesStopCaptureAndReleaseLease() async throws {
        try await connectedGateway("g1")
        let scope = ProfileScope(gatewayId: "g1", profile: "default")
        await model.setWakeWordEnabled(true, scope: scope)
        XCTAssertTrue(audio.wakeStarted)

        // Gateway drops/transfers socket ownership so `wake.feed` answers `fed: false, reason: "not_owner"`.
        fake.simulateNewSocket()

        for index in 1...4 {
            audio.emitWakeFrame(Data(repeating: UInt8(index), count: 640))
            await eventually("refused wakeFeed #\(index) sent") { fake.calls("wakeFeed").count == index }
            XCTAssertTrue(audio.wakeStarted, "should keep capturing until 5 consecutive failures")
            XCTAssertTrue(model.voice.wakeListening)
            XCTAssertEqual(fake.calls("wakeStop"), [])
        }

        audio.emitWakeFrame(Data(repeating: 0x05, count: 640))
        await eventually("5th consecutive not_owner failure stops capture and sends wake.stop") {
            !audio.wakeStarted
                && !model.voice.wakeListening
                && fake.calls("wakeStop").contains("wakeStop g1 persist=-")
        }
        XCTAssertTrue(model.voice.wakeError?.contains("not_owner") == true)
        XCTAssertTrue(model.voice.optedIn)
    }

    func testFailedClientWakeCaptureCleansUpGatewayLease() async throws {
        try await connectedGateway("g1")
        let scope = ProfileScope(gatewayId: "g1", profile: "default")
        audio.wakeCaptureError = AudioCaptureError.noInputDevice

        await model.setWakeWordEnabled(true, scope: scope)

        XCTAssertFalse(model.voice.wakeListening)
        XCTAssertFalse(model.voice.optedIn)
        XCTAssertFalse(fake.voiceStorage.wakeEnabled)
        XCTAssertTrue(fake.calls("wakeStop").contains("wakeStop g1 persist=true"))
        XCTAssertNotNil(model.voice.wakeError)
    }

    func testClosingRecordingTabStopsMicAndDiscardsClipWithoutTranscribing() async throws {
        try await connectedGateway("g1")
        let scope = ProfileScope(gatewayId: "g1", profile: "default")
        await model.setWakeWordEnabled(true, scope: scope)
        model.openSession(gatewayId: "g1", sessionId: "s-rec", profile: "default", title: "Rec Chat")
        let tabId = try XCTUnwrap(model.focusedTab?.id)

        await model.toggleDictation(for: tabId)
        XCTAssertEqual(model.voice.recordingTabId, tabId)
        XCTAssertTrue(audio.dictationStarted)
        XCTAssertTrue(model.voice.wakePaused)

        model.closeTab(tabId)
        XCTAssertNil(model.voice.recordingTabId)
        XCTAssertFalse(audio.dictationStarted)
        XCTAssertTrue(fake.calls("voiceTranscribeAudio").isEmpty)

        await eventually("STT lease released and wake resumed after closing recording tab") {
            fake.calls("voiceSetSttLease").contains("voiceSetSttLease g1 ios:voice-input active=false")
                && !model.voice.wakePaused
                && audio.wakeStarted
        }
    }

    func testDictationPauseResumesWakeAppendsTranscriptAndReadAloudSpeaksReplies() async throws {
        try await connectedGateway("g1")
        let scope = ProfileScope(gatewayId: "g1", profile: "default")
        await model.setWakeWordEnabled(true, scope: scope)

        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: "Voice Chat")
        let tabId = try XCTUnwrap(model.focusedTab?.id)
        model.setDraft("Prefix:", for: tabId)

        // Start dictation -> pauses wake capture + acquires STT lease.
        await model.toggleDictation(for: tabId)
        XCTAssertTrue(model.isRecordingDictation(in: tabId))
        XCTAssertTrue(model.voice.wakePaused)
        XCTAssertTrue(audio.dictationStarted)
        XCTAssertTrue(fake.calls("wakePause").contains("wakePause g1"))
        XCTAssertTrue(fake.calls("voiceSetSttLease").contains("voiceSetSttLease g1 ios:voice-input active=true"))
        let pausedFeed = try await fake.wakeFeed(
            gatewayId: "g1",
            profile: "default",
            pcmInt16Le: Data(repeating: 0, count: 1024),
            sampleRate: 16_000
        )
        XCTAssertTrue(pausedFeed.fed)
        XCTAssertNil(pausedFeed.reason)
        let repeatedPause = try await fake.wakePause(gatewayId: "g1", profile: "default")
        XCTAssertTrue(repeatedPause.paused)
        XCTAssertNil(repeatedPause.reason)

        // Stop dictation -> transcribes clip into draft, releases STT lease, resumes wake.
        await model.toggleDictation(for: tabId)
        XCTAssertFalse(model.isRecordingDictation(in: tabId))
        XCTAssertEqual(model.draft(for: tabId), "Prefix: hello from fake mic")
        await eventually("wake resumed after dictation") {
            fake.calls("wakeResume").contains("wakeResume g1") && audio.wakeStarted
        }
        let repeatedResume = try await fake.wakeResume(gatewayId: "g1", profile: "default")
        XCTAssertTrue(repeatedResume.resumed)
        XCTAssertNil(repeatedResume.reason)

        // Read-aloud toggle acquires TTS lease and plays completed assistant responses in memory.
        await model.toggleReadAloud(gatewayId: "g1", profile: "default")
        XCTAssertTrue(model.voice.readAloudEnabled)
        XCTAssertTrue(fake.calls("voiceSetTtsLease").contains("voiceSetTtsLease g1 ios:read-aloud active=true"))

        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        model.apply(.session(ref, .messageComplete(text: "Done building slice five.", status: "complete", reasoning: nil, error: nil)))
        await eventually("TTS spoken audio played in memory") {
            audio.playedAudioData == [Data("RIFFfakewav".utf8)]
        }

        // Disconnecting clears voice/wake state immediately without leaving audio capture open.
        model.disconnect(gatewayId: "g1")
        XCTAssertFalse(model.voice.wakeListening)
        XCTAssertFalse(model.voice.optedIn)
    }

    func testWakeDetectedAfterOptOutOpensNoTabAndDoesNotStartDictation() async throws {
        try await connectedGateway("g1")
        let scope = ProfileScope(gatewayId: "g1", profile: "default")
        await model.setWakeWordEnabled(true, scope: scope)
        await model.setWakeWordEnabled(false, scope: scope)
        XCTAssertFalse(model.voice.optedIn)
        XCTAssertNil(model.voice.wakeGatewayId)
        let tabCountBefore = model.tabs.count

        model.apply(.gateway(
            gatewayId: "g1",
            type: "wake.detected",
            payloadJson: #"{"phrase":"Hey Hermes","profile":"work","start_new_session":true}"#
        ))
        try? await Task.sleep(for: .milliseconds(40))

        XCTAssertEqual(model.tabs.count, tabCountBefore)
        XCTAssertFalse(audio.dictationStarted)
        XCTAssertNil(model.voice.recordingTabId)
    }

    func testWakeTriggeredDictationAutoStopsAfterCapTranscribesAndRearmsWake() async throws {
        try await connectedGateway("g1")
        model.voiceTasks.wakeDictationMaxDurationMs = 150
        let scope = ProfileScope(gatewayId: "g1", profile: "default")
        await model.setWakeWordEnabled(true, scope: scope)
        XCTAssertTrue(audio.wakeStarted)

        fake.voiceStorage.emitWakeOnNextFeed = true
        audio.emitWakeFrame(Data(repeating: 0x01, count: 1024))
        // Track dictation start via `dictationStartCount` and `focusedTab` so CPU saturation
        // delaying the poll past the 150 ms auto-stop cap cannot miss the transient recording state.
        await eventually("wake triggered dictation starts") {
            audio.dictationStartCount == 1 && model.focusedTab != nil
        }
        let tabId = try XCTUnwrap(model.focusedTab?.id)

        await eventually("wake-triggered dictation auto-stops after cap, transcribes, and re-arms wake") {
            !audio.dictationStarted
                && model.voice.recordingTabId == nil
                && model.draft(for: tabId) == "hello from fake mic"
                && fake.calls("voiceSetSttLease").contains("voiceSetSttLease g1 ios:voice-input active=false")
                && fake.calls("wakeResume").contains("wakeResume g1")
                && audio.wakeStarted
                && !model.voice.wakePaused
        }
    }

    func testWakeGatewayReconnectDoesNotKillActiveDictationOnAnotherGateway() async throws {
        try await connectedGateway("g1")
        try await connectedGateway("g2")
        let scope = ProfileScope(gatewayId: "g1", profile: "default")
        await model.setWakeWordEnabled(true, scope: scope)
        XCTAssertTrue(audio.wakeStarted)

        model.openSession(gatewayId: "g2", sessionId: "s-g2", profile: "default", title: "G2 Dictation")
        let tab2Id = try XCTUnwrap(model.focusedTab?.id)
        await model.toggleDictation(for: tab2Id)
        XCTAssertTrue(audio.dictationStarted)
        XCTAssertEqual(model.voice.recordingTabId, tab2Id)
        XCTAssertEqual(model.voice.recordingGatewayId, "g2")

        // Transient reconnect on the wake gateway (`g1`) must not stop active dictation on `g2`.
        model.apply(.connection(gatewayId: "g1", status: .reconnecting(attempt: 1, delayMs: 500, message: "blip")))
        XCTAssertTrue(audio.dictationStarted)
        XCTAssertEqual(model.voice.recordingTabId, tab2Id)
        XCTAssertEqual(model.voice.recordingGatewayId, "g2")

        // Reconnect while `g2` is still dictating must also leave `g2` dictation intact.
        fake.simulateNewSocket()
        model.apply(.connection(gatewayId: "g1", status: .connected))
        try? await Task.sleep(for: .milliseconds(40))
        XCTAssertTrue(audio.dictationStarted)
        XCTAssertEqual(model.voice.recordingTabId, tab2Id)

        await model.toggleDictation(for: tab2Id)
        XCTAssertFalse(audio.dictationStarted)
        XCTAssertEqual(model.draft(for: tab2Id), "hello from fake mic")
    }

    func testBackgroundAndAudioInterruptionStopDictationAndReleaseLease() async throws {
        try await connectedGateway("g1")
        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: "Voice")
        let tabId = try XCTUnwrap(model.focusedTab?.id)

        // Backgrounding stops active dictation cleanly and releases the iOS STT lease.
        await model.toggleDictation(for: tabId)
        XCTAssertTrue(audio.dictationStarted)
        model.stopDictationForBackground()
        XCTAssertFalse(audio.dictationStarted)
        XCTAssertNil(model.voice.recordingTabId)
        await eventually("STT lease released on background") {
            fake.calls("voiceSetSttLease").contains("voiceSetSttLease g1 ios:voice-input active=false")
        }

        // OS audio interruption stops capture, surfaces the reason, and preserves + transcribes
        // what was already captured instead of discarding it.
        await model.toggleDictation(for: tabId)
        XCTAssertTrue(audio.dictationStarted)
        audio.onCaptureInterrupted?("Audio was interrupted.")
        XCTAssertFalse(audio.dictationStarted)
        XCTAssertNil(model.voice.recordingTabId)
        XCTAssertEqual(model.voice.voiceError, "Audio was interrupted.")
        await eventually("interrupted dictation is transcribed into draft") {
            model.draft(for: tabId) == "hello from fake mic"
        }
        XCTAssertNil(model.voice.pendingDictationClip)
    }

    func testAudioInterruptionWhileOfflineOrFailingPreservesClipForRecovery() async throws {
        try await connectedGateway("g1")
        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: "Voice")
        let tabId = try XCTUnwrap(model.focusedTab?.id)

        // Start dictation, then simulate a transient failure when interruption auto-transcription runs.
        await model.toggleDictation(for: tabId)
        XCTAssertTrue(audio.dictationStarted)
        fake.fail["voiceTranscribeAudio"] = .Connection(message: "network dropped during call")
        audio.onCaptureInterrupted?("Audio was interrupted.")
        await eventually("failed interruption transcription preserves recoverable clip") {
            model.voice.voiceError?.contains("network dropped during call") == true && !model.voice.transcribing
        }
        XCTAssertNotNil(model.voice.pendingDictationClip, "captured audio must stay recoverable after failed upload")
        XCTAssertEqual(model.voice.pendingDictationClip?.tabId, tabId)
        XCTAssertEqual(model.draft(for: tabId), "")

        // Once the connection is back, retrying recovers the preserved clip into the draft.
        fake.fail["voiceTranscribeAudio"] = nil
        await model.retryPendingDictationTranscription()
        XCTAssertEqual(model.draft(for: tabId), "hello from fake mic")
        XCTAssertNil(model.voice.pendingDictationClip)
        XCTAssertNil(model.voice.voiceError)

        // Dismissing an error with a preserved clip discards the clip cleanly.
        await model.toggleDictation(for: tabId)
        fake.fail["voiceTranscribeAudio"] = .NotConnected
        audio.onCaptureInterrupted?("Audio input route changed.")
        await eventually("failed clip retained") {
            model.voice.pendingDictationClip != nil && !model.voice.transcribing
        }
        model.dismissVoiceError(for: tabId)
        XCTAssertNil(model.voice.pendingDictationClip)
        XCTAssertNil(model.voice.voiceError)
    }

    func testReachingTheDictationLimitTranscribesWhatWasSaid() async throws {
        try await connectedGateway("g1")
        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: "Voice")
        let tabId = try XCTUnwrap(model.focusedTab?.id)
        await model.toggleDictation(for: tabId)
        XCTAssertTrue(audio.dictationStarted)
        audio.onDictationLimitReached?()
        await eventually("clip transcribed into the draft") { model.draft(for: tabId) == "hello from fake mic" }
        XCTAssertNil(model.voice.recordingTabId)
    }

    func testPreservedDictationClipsStayPerChatAndGatewaySurviveNavigationAndVoiceErrorClearingAndDropOnGatewayRemoval() async throws {
        try await connectedGateway("g1")
        try await connectedGateway("g2")
        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: "One")
        let tab1 = try XCTUnwrap(model.focusedTab?.id)
        model.openSession(gatewayId: "g2", sessionId: "s2", profile: "default", title: "Two")
        let tab2 = try XCTUnwrap(model.focusedTab?.id)

        // Fail dictation in tab1 (g1) with clip1, then fail dictation in tab2 (g2) with clip2:
        // both clips stay preserved independently keyed per chat and gateway.
        fake.fail["voiceTranscribeAudio"] = .Connection(message: "offline-1")
        audio.dictationClip = Data("RIFF-clip-one".utf8)
        await model.toggleDictation(for: tab1)
        await model.stopDictationAndTranscribe()
        XCTAssertEqual(model.pendingDictationClip(for: tab1)?.audioWav, Data("RIFF-clip-one".utf8))
        XCTAssertEqual(model.pendingDictationClip(for: tab1)?.gatewayId, "g1")

        fake.fail["voiceTranscribeAudio"] = .Connection(message: "offline-2")
        audio.dictationClip = Data("RIFF-clip-two".utf8)
        await model.toggleDictation(for: tab2)
        await model.stopDictationAndTranscribe()
        XCTAssertEqual(model.pendingDictationClip(for: tab1)?.audioWav, Data("RIFF-clip-one".utf8), "second chat must not overwrite first chat's clip")
        XCTAssertEqual(model.pendingDictationClip(for: tab2)?.audioWav, Data("RIFF-clip-two".utf8))
        XCTAssertEqual(model.voice.pendingDictationClips.count, 2)

        // Navigating away from both chats (`showingChats([])` -> `closeIdleTabs`) must keep tabs
        // with preserved clips alive and keep their clips intact.
        XCTAssertFalse(model.isIdle(tab1))
        XCTAssertFalse(model.isIdle(tab2))
        model.showingChats([], onScreen: nil, window: "main")
        XCTAssertNotNil(model.tab(tab1), "tab with preserved clip must not be closed as idle")
        XCTAssertNotNil(model.tab(tab2))
        XCTAssertTrue(model.hasPendingDictationClip(for: tab1))
        XCTAssertTrue(model.hasPendingDictationClip(for: tab2))

        // Clearing `voice.voiceError` (via Read Aloud toggle or unrelated tab dismiss) must keep
        // recovery reachable through `voiceBannerMessage(for:)` and `hasPendingDictationClip(for:)`.
        await model.toggleReadAloud(gatewayId: "g1", profile: "default")
        XCTAssertNil(model.voice.voiceError)
        XCTAssertTrue(model.hasPendingDictationClip(for: tab1))
        XCTAssertNotNil(model.voiceBannerMessage(for: tab1), "recovery banner must stay reachable after voiceError clears")
        XCTAssertTrue(model.hasPendingDictationClip(for: tab2))
        XCTAssertNotNil(model.voiceBannerMessage(for: tab2))

        // Removing g1 drops g1's clip while preserving g2's clip intact.
        try model.removeGateway(id: "g1")
        XCTAssertEqual(model.voice.pendingDictationClips.count, 1)
        XCTAssertNil(model.pendingDictationClip(for: tab1))
        XCTAssertEqual(model.pendingDictationClip(for: tab2)?.audioWav, Data("RIFF-clip-two".utf8))

        // Even after explicitly closing and reopening s2 on g2, its session-scoped clip recovers.
        model.closeTab(tab2)
        model.openSession(gatewayId: "g2", sessionId: "s2", profile: "default", title: "Two")
        let reopenedTab2 = try XCTUnwrap(model.focusedTab?.id)
        XCTAssertTrue(model.hasPendingDictationClip(for: reopenedTab2))
        fake.fail["voiceTranscribeAudio"] = nil
        await model.retryPendingDictationTranscription(for: reopenedTab2)
        XCTAssertEqual(model.draft(for: reopenedTab2), "hello from fake mic")
        XCTAssertFalse(model.hasPendingDictationClip(for: reopenedTab2))
        XCTAssertNil(model.voiceBannerMessage(for: reopenedTab2))
    }

    func testStopDictationAndTranscribeStopsAtLifecycleFenceAfterGatewayRemovalAndShutdown() async throws {
        final class UploadGate: @unchecked Sendable {
            private let lock = NSLock()
            private var continuation: CheckedContinuation<Void, Never>?

            nonisolated func wait() async {
                await withCheckedContinuation { c in
                    install(c)
                }
            }

            private nonisolated func install(_ c: CheckedContinuation<Void, Never>) {
                lock.withLock { continuation = c }
            }

            nonisolated var isWaiting: Bool { lock.withLock { continuation != nil } }

            nonisolated func release() {
                let c: CheckedContinuation<Void, Never>? = lock.withLock {
                    let current = continuation
                    continuation = nil
                    return current
                }
                c?.resume()
            }
        }

        // 1. Gateway removed while `stopDictationAndTranscribe` upload is in flight, then fails:
        // must neither restore `pendingDictationClips`, write `voiceError`, nor send stale lease/wake RPCs.
        try await connectedGateway("g1")
        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: "Voice")
        let tab1 = try XCTUnwrap(model.focusedTab?.id)
        await model.toggleDictation(for: tab1)

        let gate1 = UploadGate()
        fake.voiceTranscribeGate = { @Sendable in await gate1.wait() }
        let uploadTask1 = Task { await model.stopDictationAndTranscribe() }
        await eventually("upload 1 entered gate") { gate1.isWaiting }

        fake.fail["voiceTranscribeAudio"] = .Connection(message: "stale socket error")
        try model.removeGateway(id: "g1")
        let leaseCallsAfterRemove = fake.calls("voiceSetSttLease").count
        let wakeResumeCallsAfterRemove = fake.calls("wakeResume").count

        gate1.release()
        await uploadTask1.value
        XCTAssertTrue(model.voice.pendingDictationClips.isEmpty, "removed gateway's late failure must not restore clip")
        XCTAssertNil(model.voice.voiceError, "removed gateway's late failure must not publish stale voiceError")
        XCTAssertFalse(model.voice.transcribing)
        XCTAssertEqual(fake.calls("voiceSetSttLease").count, leaseCallsAfterRemove)
        XCTAssertEqual(fake.calls("wakeResume").count, wakeResumeCallsAfterRemove)

        // 2. Model `shutdown()` while `stopDictationAndTranscribe` upload is in flight, then succeeds:
        // must write no draft, no provider, no clip, and no error.
        fake.fail["voiceTranscribeAudio"] = nil
        try await connectedGateway("g2")
        model.openSession(gatewayId: "g2", sessionId: "s2", profile: "default", title: "Voice 2")
        let tab2 = try XCTUnwrap(model.focusedTab?.id)
        await model.toggleDictation(for: tab2)

        let gate2 = UploadGate()
        fake.voiceTranscribeGate = { @Sendable in await gate2.wait() }
        let uploadTask2 = Task { await model.stopDictationAndTranscribe() }
        await eventually("upload 2 entered gate") { gate2.isWaiting }

        model.shutdown()
        gate2.release()
        await uploadTask2.value
        XCTAssertEqual(model.draft(for: tab2), "", "post-shutdown transcription must not mutate draft")
        XCTAssertTrue(model.voice.pendingDictationClips.isEmpty)
        XCTAssertNil(model.voice.voiceError)
        XCTAssertFalse(model.voice.transcribing)
    }

    func testNavigatingBackDuringNormalTranscriptionPreservesTabAndDeliversTranscript() async throws {
        final class UploadGate: @unchecked Sendable {
            private let lock = NSLock()
            private var continuation: CheckedContinuation<Void, Never>?

            nonisolated func wait() async {
                await withCheckedContinuation { c in lock.withLock { continuation = c } }
            }

            nonisolated var isWaiting: Bool { lock.withLock { continuation != nil } }

            nonisolated func release() {
                let c: CheckedContinuation<Void, Never>? = lock.withLock {
                    let current = continuation
                    continuation = nil
                    return current
                }
                c?.resume()
            }
        }

        try await connectedGateway("g1")
        let tab1 = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s1")))
        model.showingChats([tab1], onScreen: tab1, window: "main")
        await model.toggleDictation(for: tab1)

        // 1. Hold normal upload, navigate back to Chats (`showingChats([])`), then succeed:
        // tab must stay open, normal banner stays quiet while uploading, and transcript lands in draft.
        let gate1 = UploadGate()
        fake.voiceTranscribeGate = { @Sendable in await gate1.wait() }
        let upload1 = Task { await model.stopDictationAndTranscribe() }
        await eventually("normal upload 1 entered gate") { gate1.isWaiting }

        XCTAssertTrue(model.voice.transcribing)
        XCTAssertEqual(model.voice.transcribingTabId, tab1)
        XCTAssertTrue(model.hasPendingDictationClip(for: tab1), "clip must be preserved before upload starts")
        XCTAssertNil(model.voiceBannerMessage(for: tab1), "recovery banner must stay hidden while actively transcribing")
        XCTAssertFalse(model.isIdle(tab1), "tab with in-flight transcription must not count as idle")

        model.showingChats([], onScreen: nil, window: "main")
        XCTAssertNotNil(model.tab(tab1), "navigating back during transcription must keep tab alive")

        gate1.release()
        await upload1.value
        XCTAssertFalse(model.voice.transcribing)
        XCTAssertNil(model.voice.transcribingTabId)
        XCTAssertEqual(model.draft(for: tab1), "hello from fake mic", "transcript must land in draft after navigating back")
        XCTAssertTrue(model.voice.pendingDictationClips.isEmpty, "preserved clip clears after successful delivery")

        // Reopening the session finds the delivered transcript intact.
        let reopened = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s1")))
        XCTAssertEqual(reopened, tab1)
        XCTAssertEqual(model.draft(for: reopened), "hello from fake mic")

        // 2. Navigating back during an upload that subsequently fails keeps the clip recoverable.
        model.setDraft("", for: tab1)
        model.showingChats([tab1], onScreen: tab1, window: "main")
        await model.toggleDictation(for: tab1)
        let gate2 = UploadGate()
        fake.voiceTranscribeGate = { @Sendable in await gate2.wait() }
        let upload2 = Task { await model.stopDictationAndTranscribe() }
        await eventually("normal upload 2 entered gate") { gate2.isWaiting }

        model.showingChats([], onScreen: nil, window: "main")
        XCTAssertNotNil(model.tab(tab1))
        fake.fail["voiceTranscribeAudio"] = .Connection(message: "upload dropped")
        gate2.release()
        await upload2.value

        XCTAssertTrue(model.hasPendingDictationClip(for: tab1), "failed upload after navigating back must keep clip")
        XCTAssertTrue(model.voiceBannerMessage(for: tab1)?.contains("upload dropped") == true)
        XCTAssertFalse(model.isIdle(tab1))
    }

    func testDraftTabDictationClipPromotesAcrossEnsureSessionAndRetargetAndCleansUpOnDelete() async throws {
        try await connectedGateway("g1")
        let draftTabId = try XCTUnwrap(model.startChat(gatewayId: "g1"))
        XCTAssertNil(model.tab(draftTabId)?.ref)

        // Capture a recoverable clip in an unsent draft tab.
        fake.fail["voiceTranscribeAudio"] = .Connection(message: "offline")
        audio.dictationClip = Data("RIFF-draft-clip".utf8)
        await model.toggleDictation(for: draftTabId)
        await model.stopDictationAndTranscribe()
        XCTAssertEqual(model.voice.pendingDictationClips.count, 1)
        XCTAssertNotNil(model.voice.pendingDictationClips[.draftTab(gatewayId: "g1", tabId: draftTabId)])

        // Promoting the draft tab via `ensureSession` migrates `.draftTab` -> `.session(ref)`.
        let ref = try await model.ensureSession(draftTabId)
        XCTAssertEqual(model.voice.pendingDictationClips.count, 1)
        XCTAssertNil(model.voice.pendingDictationClips[.draftTab(gatewayId: "g1", tabId: draftTabId)], "draft key must be removed on promotion")
        XCTAssertEqual(model.voice.pendingDictationClips[.session(ref)]?.audioWav, Data("RIFF-draft-clip".utf8))

        // Closing and reopening the promoted session keeps the clip accessible (not orphaned).
        model.closeTab(draftTabId)
        let reopenedTab = try XCTUnwrap(model.openChat(ref, profile: "default", title: "Promoted"))
        XCTAssertTrue(model.hasPendingDictationClip(for: reopenedTab))
        XCTAssertEqual(model.pendingDictationClip(for: reopenedTab)?.audioWav, Data("RIFF-draft-clip".utf8))

        // Retargeting a Bot Chat tip moves the clip to the new session key without leaking the old one.
        let newTip = SessionRef(gatewayId: "g1", sessionId: "s-retargeted-tip")
        model.retargetTabs(ref, to: newTip.sessionId, title: "Retargeted")
        XCTAssertEqual(model.voice.pendingDictationClips.count, 1)
        XCTAssertNil(model.voice.pendingDictationClips[.session(ref)])
        XCTAssertEqual(model.voice.pendingDictationClips[.session(newTip)]?.audioWav, Data("RIFF-draft-clip".utf8))

        // Deleting the session cleans up the clip completely (zero orphans left in memory).
        let target = model.target(newTip, profile: "default", title: "Retargeted")
        await model.delete(target)
        XCTAssertTrue(model.voice.pendingDictationClips.isEmpty, "deleting a promoted/retargeted session must leave zero orphaned clips")
    }

    func testAudioInterruptionWhileWakeListeningReleasesSttLeaseAndPreservesClip() async throws {
        try await connectedGateway("g1")
        let scope = ProfileScope(gatewayId: "g1", profile: "default")
        await model.setWakeWordEnabled(true, scope: scope)
        XCTAssertTrue(model.voice.wakeListening)
        XCTAssertTrue(audio.wakeStarted)

        model.openSession(gatewayId: "g1", sessionId: "s-wake-int", profile: "default", title: "Wake Interrupt")
        let tabId = try XCTUnwrap(model.focusedTab?.id)
        await model.toggleDictation(for: tabId)
        XCTAssertTrue(model.voice.wakeListening)
        XCTAssertTrue(model.voice.wakePaused)
        XCTAssertEqual(model.voice.recordingTabId, tabId)

        let leaseFalseBefore = fake.calls("voiceSetSttLease").filter { $0.contains("active=false") }.count
        audio.onCaptureInterrupted?("Phone call arrived.")

        XCTAssertFalse(model.voice.wakeListening)
        XCTAssertFalse(model.voice.wakePaused)
        XCTAssertNil(model.voice.recordingTabId)
        XCTAssertEqual(model.voice.voiceError, "Phone call arrived.")
        XCTAssertEqual(model.voice.wakeError, "Phone call arrived.")

        await eventually("STT lease released and interrupted clip transcribed even when wake was active") {
            fake.calls("voiceSetSttLease").filter { $0.contains("active=false") }.count == leaseFalseBefore + 1
                && model.draft(for: tabId) == "hello from fake mic"
                && !model.voice.transcribing
        }
        XCTAssertTrue(model.voice.pendingDictationClips.isEmpty)
    }

    func testNormalDictationUploadDoesNotEvictOtherChatsSavedClipsUntilUploadFails() async throws {
        try await connectedGateway("g1")

        // Fill all 4 preserved clip slots across chats s1..s4 via failed uploads.
        fake.fail["voiceTranscribeAudio"] = .Connection(message: "offline")
        var savedTabs: [HermesAppModel.ChatTab.ID] = []
        for idx in 1...4 {
            let tabId = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s\(idx)")))
            savedTabs.append(tabId)
            audio.dictationClip = Data("RIFF-clip-\(idx)".utf8)
            await model.toggleDictation(for: tabId)
            await model.stopDictationAndTranscribe()
        }
        XCTAssertEqual(model.voice.pendingDictationClips.count, 4)
        for tabId in savedTabs {
            XCTAssertTrue(model.hasPendingDictationClip(for: tabId))
        }

        // Normal dictation in a 5th chat (s5) succeeds: MUST NOT evict s1's saved clip.
        fake.fail["voiceTranscribeAudio"] = nil
        let tab5 = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s5")))
        audio.dictationClip = Data("RIFF-clip-5-ok".utf8)
        await model.toggleDictation(for: tab5)
        await model.stopDictationAndTranscribe()

        XCTAssertEqual(model.draft(for: tab5), "hello from fake mic")
        XCTAssertEqual(model.voice.pendingDictationClips.count, 4)
        for (idx, tabId) in savedTabs.enumerated() {
            XCTAssertTrue(model.hasPendingDictationClip(for: tabId), "successful dictation in s5 must not evict saved clip s\(idx + 1)")
        }

        // Interrupted dictation in s5 while connected that auto-transcribes and succeeds ALSO preserves s1..s4.
        audio.dictationClip = Data("RIFF-clip-5-int-ok".utf8)
        await model.toggleDictation(for: tab5)
        audio.onCaptureInterrupted?("Phone call")
        await eventually("interrupted clip transcribed") {
            self.model.draft(for: tab5).contains("hello from fake mic hello from fake mic") && !self.model.voice.transcribing
        }
        XCTAssertEqual(model.voice.pendingDictationClips.count, 4)
        for (idx, tabId) in savedTabs.enumerated() {
            XCTAssertTrue(model.hasPendingDictationClip(for: tabId), "successful interrupted auto-transcribe must not evict s\(idx + 1)")
        }

        // When s5's upload actually FAILS, the cap enforces eviction of the oldest saved clip (s1) and keeps s2..s5.
        fake.fail["voiceTranscribeAudio"] = .Connection(message: "upload failed")
        audio.dictationClip = Data("RIFF-clip-5-fail".utf8)
        await model.toggleDictation(for: tab5)
        await model.stopDictationAndTranscribe()

        XCTAssertEqual(model.voice.pendingDictationClips.count, 4)
        XCTAssertFalse(model.hasPendingDictationClip(for: savedTabs[0]), "oldest clip s1 should evict only when s5 fails and stays saved")
        XCTAssertTrue(model.hasPendingDictationClip(for: savedTabs[1]))
        XCTAssertTrue(model.hasPendingDictationClip(for: savedTabs[2]))
        XCTAssertTrue(model.hasPendingDictationClip(for: savedTabs[3]))
        XCTAssertTrue(model.hasPendingDictationClip(for: tab5))
    }

    func testIpadSecondTabForSameSessionSuppressesDictationBannerWhileUploading() async throws {
        final class UploadGate: @unchecked Sendable {
            private let lock = NSLock()
            private var continuation: CheckedContinuation<Void, Never>?
            nonisolated func wait() async { await withCheckedContinuation { c in lock.withLock { continuation = c } } }
            nonisolated var isWaiting: Bool { lock.withLock { continuation != nil } }
            nonisolated func release() {
                let c: CheckedContinuation<Void, Never>? = lock.withLock {
                    let current = continuation
                    continuation = nil
                    return current
                }
                c?.resume()
            }
        }

        try await connectedGateway("g1")
        let tab1 = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s1")))
        let tab2 = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s1-alias")))
        let tab3 = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s2")))
        // Make tab2 view the same session `s1` (as in an iPad second window / retargeted tab).
        model.retargetTabs(SessionRef(gatewayId: "g1", sessionId: "s1-alias"), to: "s1", title: "S1")
        XCTAssertNotEqual(tab1, tab2)
        XCTAssertEqual(model.tab(tab1)?.ref, model.tab(tab2)?.ref)

        // Give s2 (tab3) a saved recoverable clip from an earlier failed upload, then clear voiceError.
        fake.fail["voiceTranscribeAudio"] = .Connection(message: "temp")
        await model.toggleDictation(for: tab3)
        await model.stopDictationAndTranscribe()
        model.voice.voiceError = nil
        fake.fail["voiceTranscribeAudio"] = nil
        XCTAssertEqual(model.voiceBannerMessage(for: tab3), "Recorded dictation is ready to transcribe.")

        // Start a held upload on tab1 (session s1).
        let gate = UploadGate()
        fake.voiceTranscribeGate = { @Sendable in await gate.wait() }
        await model.toggleDictation(for: tab1)
        let uploadTask = Task { await model.stopDictationAndTranscribe() }
        await eventually("upload entered gate") { gate.isWaiting }

        XCTAssertTrue(model.voice.transcribing)
        XCTAssertEqual(model.voice.transcribingClipKey, .session(SessionRef(gatewayId: "g1", sessionId: "s1")))
        XCTAssertNil(model.voiceBannerMessage(for: tab1), "active tab suppresses recovery banner while uploading")
        XCTAssertNil(model.voiceBannerMessage(for: tab2), "second tab of the same session must also suppress dead recovery banner")
        XCTAssertEqual(model.voiceBannerMessage(for: tab3), "Recorded dictation is ready to transcribe.", "other session keeps its recovery banner")

        gate.release()
        await uploadTask.value
        XCTAssertFalse(model.voice.transcribing)
        XCTAssertNil(model.voice.transcribingClipKey)
    }

    func testRemoveGatewayClearsVoiceTranscribingImmediatelyWhileUploadRpcPending() async throws {
        final class UploadGate: @unchecked Sendable {
            private let lock = NSLock()
            private var continuation: CheckedContinuation<Void, Never>?
            nonisolated func wait() async { await withCheckedContinuation { c in lock.withLock { continuation = c } } }
            nonisolated var isWaiting: Bool { lock.withLock { continuation != nil } }
            nonisolated func release() {
                let c: CheckedContinuation<Void, Never>? = lock.withLock {
                    let current = continuation
                    continuation = nil
                    return current
                }
                c?.resume()
            }
        }

        try await connectedGateway("g1")
        try await connectedGateway("g2")
        let tab1 = try XCTUnwrap(model.openChat(gatewayId: "g1", session: FakeGatewayClient.summary("s1")))
        let tab2 = try XCTUnwrap(model.openChat(gatewayId: "g2", session: FakeGatewayClient.summary("s2")))

        let gate1 = UploadGate()
        fake.voiceTranscribeGate = { @Sendable in await gate1.wait() }
        await model.toggleDictation(for: tab1)
        let pendingUpload = Task { await model.stopDictationAndTranscribe() }
        await eventually("g1 upload entered gate") { gate1.isWaiting }
        XCTAssertTrue(model.voice.transcribing)

        // Removing g1 while its upload RPC is still pending MUST clear `voice.transcribing` immediately
        // so dictation on surviving gateway g2 is not blocked until g1 times out.
        try model.removeGateway(id: "g1")
        XCTAssertFalse(model.voice.transcribing, "removeGateway must clear voice.transcribing immediately")
        XCTAssertNil(model.voice.transcribingTabId)
        XCTAssertNil(model.voice.transcribingClipKey)

        // Dictation on surviving gateway g2 works immediately while g1's old RPC is still blocked.
        fake.voiceTranscribeGate = nil
        await model.toggleDictation(for: tab2)
        await model.stopDictationAndTranscribe()
        XCTAssertEqual(model.draft(for: tab2), "hello from fake mic")
        XCTAssertFalse(model.voice.transcribing)

        // When g1's stale RPC finally returns, it must not clobber g2 or re-wedge transcribing.
        gate1.release()
        await pendingUpload.value
        XCTAssertFalse(model.voice.transcribing)
        XCTAssertEqual(model.draft(for: tab2), "hello from fake mic")
        XCTAssertTrue(model.voice.pendingDictationClips.isEmpty)
    }
}
