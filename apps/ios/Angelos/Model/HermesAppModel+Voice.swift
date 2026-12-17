import Foundation
import HermesCore

enum AudioCaptureError: LocalizedError {
    case unavailable
    case permissionDenied
    case noInputDevice
    case unsupportedFormat
    case playbackFailed

    var errorDescription: String? {
        switch self {
        case .unavailable:
            "Audio capture is unavailable on this platform."
        case .permissionDenied:
            "Angelos may not use the microphone. Turn it on in Settings → Angelos → Microphone."
        case .noInputDevice:
            "No active microphone input device is available."
        case .unsupportedFormat:
            "The active microphone format cannot be converted to 16 kHz mono PCM."
        case .playbackFailed:
            "Audio playback could not start."
        }
    }
}

/// Platform audio capture/playback seam (`Platform/AudioCapture.swift`).
/// All audio buffers remain strictly in memory (`Data`), never written to disk or logs.
@MainActor
protocol AudioControllerProtocol: AnyObject {
    var onCaptureInterrupted: (@MainActor (String?) -> Void)? { get set }
    /// Dictation hit its length cap: capture stopped, and what was recorded waits for
    /// `stopDictationCapture` (it is transcribed, not dropped).
    var onDictationLimitReached: (@MainActor () -> Void)? { get set }
    func requestMicrophoneAccess() async -> Bool
    func startDictationCapture() throws
    func stopDictationCapture() -> Data
    func startWakeCapture(sampleRate: UInt32, onPcmFrame: @escaping @Sendable (Data) -> Void) throws
    func stopCapture()
    func playAudio(_ data: Data, onFinish: @escaping @Sendable () -> Void) throws
    func stopPlayback()
}

/// Identifies the chat + gateway that owns a preserved dictation clip. Uses `SessionRef` once the
/// chat has a gateway session (so clip identity stays tied to that chat + gateway even across tab
/// reopen) and falls back to `(gatewayId, tabId)` for unsent new-chat draft tabs.
enum DictationClipKey: Hashable, Sendable {
    case session(SessionRef)
    case draftTab(gatewayId: String, tabId: HermesAppModel.ChatTab.ID)

    var gatewayId: String {
        switch self {
        case .session(let ref): ref.gatewayId
        case .draftTab(let gatewayId, _): gatewayId
        }
    }
}

/// Recorded dictation audio preserved in memory across an audio interruption or failed upload
/// so the user's words can be transcribed automatically or retried once reconnected.
struct PendingDictationClip: Equatable, Sendable {
    let tabId: HermesAppModel.ChatTab.ID
    let gatewayId: String
    let sessionId: String?
    let profile: String?
    let audioWav: Data
    let sequence: Int

    var key: DictationClipKey {
        if let sessionId {
            return .session(SessionRef(gatewayId: gatewayId, sessionId: sessionId))
        }
        return .draftTab(gatewayId: gatewayId, tabId: tabId)
    }
}

/// Voice STT/TTS & wake-word UI state (`apps/desktop/src/store/{wake-word,voice-prefs}.ts`).
/// Wake word is strictly OFF by default (`Owner Decision 3`).
struct VoiceWakeState: Sendable {
    var optedIn = false
    var micPermissionDenied = false
    var recordingTabId: HermesAppModel.ChatTab.ID?
    var recordingGatewayId: String?
    var recordingProfile: String?
    /// Preserved dictation clips keyed per chat and gateway so interrupting or failing dictation
    /// in one chat never overwrites another chat's clip and leaving a chat keeps it recoverable.
    var pendingDictationClips: [DictationClipKey: PendingDictationClip] = [:]
    var transcribing = false
    /// Tab whose audio upload is currently in flight so navigation keeps it alive and suppresses
    /// the recovery banner while normal transcription is running.
    var transcribingTabId: HermesAppModel.ChatTab.ID?
    /// Key of the dictation clip currently being uploaded so every tab viewing that session
    /// (e.g. a second iPad window or split pane) suppresses the redundant recovery banner.
    var transcribingClipKey: DictationClipKey?
    var speaking = false
    var readAloudEnabled = false
    var voiceError: String?
    var lastProvider: String?

    var wakeListening = false
    var wakePaused = false
    var wakeGatewayId: String?
    var wakeProfile: String?
    var wakePhrase = "Hey Hermes"
    var wakeProvider = ""
    var wakeCaptureMode = "client"
    var wakeError: String?
    var wakeStatus: LoadState<WakeStatusOutcome>?
    var lastWakeDetection: WakeDetectedEvent?
    var elevenLabsVoices: LoadState<ElevenLabsVoicesOutcome>?

    var hasActiveMicCapture: Bool {
        recordingTabId != nil || (wakeListening && !wakePaused)
    }

    /// Most recently preserved dictation clip across chats (convenience accessor).
    var pendingDictationClip: PendingDictationClip? {
        pendingDictationClips.values.max(by: { $0.sequence < $1.sequence })
    }
}

final class VoiceTasks {
    var wakeStatusTask: Task<Void, Never>?
    var elevenLabsTask: Task<Void, Never>?
    var feedTask: Task<Void, Never>?
    var resumeTask: Task<Void, Never>?
    var wakeTriggerTask: Task<Void, Never>?
    var wakeDictationAutoStopTask: Task<Void, Never>?
    var activeTranscriptionToken: UUID?
    var nextClipSequence = 0
    var wakeDictationMaxDurationMs: UInt64 = 60_000
    var consecutiveFeedFailures = 0
    var generation = 0

    func cancelAll() {
        generation += 1
        consecutiveFeedFailures = 0
        wakeStatusTask?.cancel()
        elevenLabsTask?.cancel()
        feedTask?.cancel()
        resumeTask?.cancel()
        wakeTriggerTask?.cancel()
        wakeDictationAutoStopTask?.cancel()
        wakeStatusTask = nil
        elevenLabsTask = nil
        feedTask = nil
        resumeTask = nil
        wakeTriggerTask = nil
        wakeDictationAutoStopTask = nil
    }
}

extension HermesAppModel {
    private static let sttLeaseId = "ios:voice-input"
    private static let ttsLeaseId = "ios:read-aloud"
    private static let maxConsecutiveWakeFeedFailures = 5
    private static let maxPreservedDictationClips = 4

    @discardableResult
    func ensureAudioController() -> (any AudioControllerProtocol)? {
        #if canImport(AVFoundation)
        if audioController == nil {
            audioController = LiveAudioController()
        }
        #endif
        audioController?.onCaptureInterrupted = { [weak self] reason in
            self?.handleAudioCaptureInterrupted(reason)
        }
        audioController?.onDictationLimitReached = { [weak self] in
            guard let self, self.voice.recordingTabId != nil else { return }
            self.voice.voiceError = "Dictation stops after 5 minutes; what you said so far is being transcribed."
            Task { await self.stopDictationAndTranscribe() }
        }
        return audioController
    }

    /// Invoked when iOS interrupts audio capture (call, Siri, route change).
    /// Preserves captured dictation audio in memory per chat + gateway so what was said so far is
    /// transcribed immediately while connected or kept for retry when offline.
    func handleAudioCaptureInterrupted(_ reason: String?) {
        let lifecycle = lifecycleGeneration
        var interruptedDictation: (tabId: ChatTab.ID, gatewayId: String?, profile: String?, clip: Data)?
        if let tabId = voice.recordingTabId {
            voiceTasks.wakeDictationAutoStopTask?.cancel()
            voiceTasks.wakeDictationAutoStopTask = nil
            let gatewayId = voice.recordingGatewayId
            let profile = voice.recordingProfile
            let clip = audioController?.stopDictationCapture() ?? Data()
            voice.recordingTabId = nil
            voice.recordingGatewayId = nil
            voice.recordingProfile = nil
            interruptedDictation = (tabId, gatewayId, profile, clip)
        }
        // Tear down wake capture and cancel wake tasks BEFORE scheduling the STT lease release
        // so `voiceTasks.cancelAll()` never cancels the newly scheduled lease-release task.
        if voice.wakeListening {
            audioController?.stopCapture()
            voiceTasks.cancelAll()
            voice.wakeListening = false
            voice.wakePaused = false
            if let reason { voice.wakeError = reason }
        }
        if let interrupted = interruptedDictation {
            scheduleVoiceLeaseReleaseAndWakeResume(
                gatewayId: interrupted.gatewayId,
                profile: interrupted.profile,
                lifecycle: lifecycle
            )
            if let reason { voice.voiceError = reason }
            if !isShutDown,
               !interrupted.clip.isEmpty,
               let gatewayId = interrupted.gatewayId,
               gateway(gatewayId) != nil,
               tab(interrupted.tabId) != nil {
                let willAutoTranscribe = isConnected(gatewayId) && !voice.transcribing
                _ = storePendingDictationClip(
                    tabId: interrupted.tabId,
                    gatewayId: gatewayId,
                    profile: interrupted.profile,
                    audioWav: interrupted.clip,
                    evictIfNeeded: !willAutoTranscribe
                )
                if willAutoTranscribe {
                    Task { @MainActor [weak self] in
                        guard let self, self.isLifecycleActive(lifecycle) else { return }
                        await self.transcribePendingDictationClip(for: interrupted.tabId, clearErrorOnSuccess: false)
                    }
                }
            }
        }
    }

    /// Look up the preserved dictation clip belonging to `tabId`'s chat and gateway.
    func pendingDictationClip(for tabId: ChatTab.ID) -> PendingDictationClip? {
        guard let tab = tab(tabId) else { return nil }
        if let ref = tab.ref, let bySession = voice.pendingDictationClips[.session(ref)] {
            return bySession
        }
        return voice.pendingDictationClips[.draftTab(gatewayId: tab.gatewayId, tabId: tabId)]
    }

    /// Whether `tabId`'s chat has a preserved untranscribed dictation clip waiting for recovery.
    func hasPendingDictationClip(for tabId: ChatTab.ID) -> Bool {
        pendingDictationClip(for: tabId) != nil
    }

    /// Composer voice banner copy for `tabId`: stays reachable whenever either a voice error is
    /// present or this chat still has a preserved dictation clip (even after `voiceError` clears).
    /// Keyed by the clip's session/draft identity so another iPad tab showing the same session
    /// does not display a dead recovery banner while the clip is actively uploading.
    func voiceBannerMessage(for tabId: ChatTab.ID) -> String? {
        if let error = voice.voiceError {
            return error
        }
        guard let clip = pendingDictationClip(for: tabId) else {
            return nil
        }
        if voice.transcribing && (voice.transcribingTabId == tabId || voice.transcribingClipKey == clip.key) {
            return nil
        }
        return "Recorded dictation is ready to transcribe."
    }

    /// Retry transcribing an in-memory dictation clip preserved for `tabId` (or the focused chat).
    func retryPendingDictationTranscription(for tabId: ChatTab.ID? = nil) async {
        let targetTabId = tabId ?? focusedTab?.id ?? voice.pendingDictationClip?.tabId
        guard let targetTabId else { return }
        await transcribePendingDictationClip(for: targetTabId, clearErrorOnSuccess: true)
    }

    /// Dismiss the composer's voice banner and discard any recoverable clip belonging to `tabId`.
    func dismissVoiceError(for tabId: ChatTab.ID) {
        voice.voiceError = nil
        removePendingDictationClip(for: tabId)
    }

    @discardableResult
    private func storePendingDictationClip(
        tabId: ChatTab.ID,
        gatewayId: String,
        profile: String?,
        audioWav: Data,
        evictIfNeeded: Bool = true
    ) -> PendingDictationClip {
        let sessionId = tab(tabId).flatMap { $0.gatewayId == gatewayId ? $0.sessionId : nil }
        voiceTasks.nextClipSequence &+= 1
        let clip = PendingDictationClip(
            tabId: tabId,
            gatewayId: gatewayId,
            sessionId: sessionId,
            profile: profile,
            audioWav: audioWav,
            sequence: voiceTasks.nextClipSequence
        )
        if sessionId != nil {
            voice.pendingDictationClips.removeValue(forKey: .draftTab(gatewayId: gatewayId, tabId: tabId))
        }
        voice.pendingDictationClips[clip.key] = clip
        if evictIfNeeded {
            evictExcessPendingDictationClips(preservingKey: clip.key)
        }
        return clip
    }

    private func evictExcessPendingDictationClips(preservingKey protectedKey: DictationClipKey? = nil) {
        while voice.pendingDictationClips.count > Self.maxPreservedDictationClips {
            let candidates = voice.pendingDictationClips.filter { key, _ in
                key != protectedKey && key != voice.transcribingClipKey
            }
            guard let oldestKey = (candidates.isEmpty ? voice.pendingDictationClips : candidates)
                .min(by: { $0.value.sequence < $1.value.sequence })?.key else {
                break
            }
            voice.pendingDictationClips.removeValue(forKey: oldestKey)
        }
    }

    func removePendingDictationClip(for tabId: ChatTab.ID) {
        if let tab = tab(tabId) {
            if let ref = tab.ref {
                voice.pendingDictationClips.removeValue(forKey: .session(ref))
            }
            voice.pendingDictationClips.removeValue(forKey: .draftTab(gatewayId: tab.gatewayId, tabId: tabId))
        } else {
            for (key, clip) in voice.pendingDictationClips where clip.tabId == tabId {
                voice.pendingDictationClips.removeValue(forKey: key)
            }
        }
    }

    func dropPendingDictationClips(gatewayId: String) {
        voice.pendingDictationClips = voice.pendingDictationClips.filter { $0.key.gatewayId != gatewayId }
    }

    func dropPendingDictationClip(for ref: SessionRef) {
        voice.pendingDictationClips.removeValue(forKey: .session(ref))
    }

    /// Migrate a draft tab's preserved dictation clip once its gateway session is created so
    /// reopening, closing, or deleting the session finds and cleans up the clip consistently.
    func promotePendingDictationClip(tabId: ChatTab.ID, to ref: SessionRef) {
        let draftKey = DictationClipKey.draftTab(gatewayId: ref.gatewayId, tabId: tabId)
        guard let existing = voice.pendingDictationClips.removeValue(forKey: draftKey) else { return }
        let sessionKey = DictationClipKey.session(ref)
        if voice.transcribingClipKey == draftKey {
            voice.transcribingClipKey = sessionKey
        }
        if let current = voice.pendingDictationClips[sessionKey], current.sequence >= existing.sequence {
            return
        }
        voice.pendingDictationClips[sessionKey] = PendingDictationClip(
            tabId: existing.tabId,
            gatewayId: ref.gatewayId,
            sessionId: ref.sessionId,
            profile: existing.profile,
            audioWav: existing.audioWav,
            sequence: existing.sequence
        )
    }

    /// Move a preserved dictation clip when a Bot Chat lineage retargets from `old` to `new`.
    func retargetPendingDictationClip(from old: SessionRef, to new: SessionRef) {
        guard old != new, let existing = voice.pendingDictationClips.removeValue(forKey: .session(old)) else { return }
        let targetKey = DictationClipKey.session(new)
        if voice.transcribingClipKey == .session(old) {
            voice.transcribingClipKey = targetKey
        }
        if let current = voice.pendingDictationClips[targetKey], current.sequence >= existing.sequence {
            return
        }
        voice.pendingDictationClips[targetKey] = PendingDictationClip(
            tabId: existing.tabId,
            gatewayId: new.gatewayId,
            sessionId: new.sessionId,
            profile: existing.profile,
            audioWav: existing.audioWav,
            sequence: existing.sequence
        )
    }

    private func removePendingDictationClip(matching sequence: Int, for tabId: ChatTab.ID) {
        if let current = pendingDictationClip(for: tabId), current.sequence == sequence {
            voice.pendingDictationClips.removeValue(forKey: current.key)
            return
        }
        for (key, clip) in voice.pendingDictationClips where clip.sequence == sequence {
            voice.pendingDictationClips.removeValue(forKey: key)
        }
    }

    private func transcribePendingDictationClip(for tabId: ChatTab.ID, clearErrorOnSuccess: Bool) async {
        guard !isShutDown, !voice.transcribing, let clip = pendingDictationClip(for: tabId) else { return }
        guard tab(tabId) != nil, gateway(clip.gatewayId) != nil else {
            voice.pendingDictationClips.removeValue(forKey: clip.key)
            return
        }
        guard isConnected(clip.gatewayId) else {
            evictExcessPendingDictationClips(preservingKey: clip.key)
            voice.voiceError = "Gateway disconnected before transcription finished."
            return
        }
        let lifecycle = lifecycleGeneration
        let token = UUID()
        voiceTasks.activeTranscriptionToken = token
        voice.transcribing = true
        voice.transcribingTabId = tabId
        voice.transcribingClipKey = clip.key
        defer {
            if voiceTasks.activeTranscriptionToken == token {
                voiceTasks.activeTranscriptionToken = nil
                voice.transcribing = false
                voice.transcribingTabId = nil
                voice.transcribingClipKey = nil
            }
        }
        do {
            let outcome = try await client.voiceTranscribeAudio(
                gatewayId: clip.gatewayId,
                profile: clip.profile,
                audioBytes: clip.audioWav,
                mimeType: "audio/wav"
            )
            guard isLifecycleActive(lifecycle), tab(tabId) != nil, gateway(clip.gatewayId) != nil else { return }
            voice.lastProvider = outcome.provider
            appendDictationTranscript(outcome.transcript, to: tabId)
            removePendingDictationClip(matching: clip.sequence, for: tabId)
            if clearErrorOnSuccess {
                voice.voiceError = nil
            }
        } catch {
            guard isLifecycleActive(lifecycle), tab(tabId) != nil, gateway(clip.gatewayId) != nil else { return }
            evictExcessPendingDictationClips(preservingKey: clip.key)
            voice.voiceError = error.hermesMessage
        }
    }

    private func appendDictationTranscript(_ rawTranscript: String, to tabId: ChatTab.ID) {
        let transcript = rawTranscript.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !transcript.isEmpty else { return }
        let existing = draft(for: tabId)
        let joined: String
        if existing.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            joined = transcript
        } else if existing.hasSuffix(" ") || existing.hasSuffix("\n") {
            joined = existing + transcript
        } else {
            joined = existing + " " + transcript
        }
        setDraft(joined, for: tabId)
    }

    private func scheduleVoiceLeaseReleaseAndWakeResume(
        gatewayId: String?,
        profile: String?,
        lifecycle: UInt64? = nil
    ) {
        let expectedLifecycle = lifecycle ?? lifecycleGeneration
        guard isLifecycleActive(expectedLifecycle) else { return }
        voiceTasks.resumeTask?.cancel()
        voiceTasks.resumeTask = Task { @MainActor [weak self] in
            guard let self, !Task.isCancelled, self.isLifecycleActive(expectedLifecycle) else { return }
            if let gatewayId, self.gateway(gatewayId) != nil, self.isConnected(gatewayId) {
                _ = try? await self.client.voiceSetSttLease(
                    gatewayId: gatewayId,
                    profile: profile,
                    lease: Self.sttLeaseId,
                    active: false
                )
            }
            guard !Task.isCancelled, self.isLifecycleActive(expectedLifecycle) else { return }
            if let wakeGatewayId = self.voice.wakeGatewayId, self.gateway(wakeGatewayId) != nil {
                await self.resumeWakeAfterVoice()
            }
        }
    }

    /// Stop active microphone dictation when the app moves to the background so the audio session
    /// deactivates cleanly without holding the mic open.
    func stopDictationForBackground() {
        if let tabId = voice.recordingTabId {
            stopDictationIfRecording(tabId: tabId)
        }
    }

    // MARK: - Dictation (STT)

    func isRecordingDictation(in tabId: ChatTab.ID) -> Bool {
        voice.recordingTabId == tabId
    }

    func toggleDictation(for tabId: ChatTab.ID) async {
        if voice.recordingTabId == tabId {
            await stopDictationAndTranscribe()
            return
        }
        if voice.recordingTabId != nil {
            await stopDictationAndTranscribe()
        }
        guard let tab = tabs.first(where: { $0.id == tabId }) else { return }
        guard isConnected(tab.gatewayId) else {
            voice.voiceError = "Connect to the gateway before using voice dictation."
            return
        }
        guard hasRestAccess(tab.gatewayId) else {
            voice.voiceError = "Audio transcription requires REST access on this gateway."
            return
        }
        guard let audio = ensureAudioController() else {
            voice.voiceError = AudioCaptureError.unavailable.localizedDescription
            return
        }

        let lifecycle = lifecycleGeneration
        voice.voiceError = nil
        removePendingDictationClip(for: tabId)
        let granted = await audio.requestMicrophoneAccess()
        guard isLifecycleActive(lifecycle), self.tab(tabId) != nil, gateway(tab.gatewayId) != nil else { return }
        voice.micPermissionDenied = !granted
        guard granted else {
            voice.voiceError = AudioCaptureError.permissionDenied.localizedDescription
            return
        }

        // Cancel any pending post-wake re-arm and release wake detector mic while dictating
        // (`methods_voice.py:627 wake.pause`).
        voiceTasks.resumeTask?.cancel()
        voiceTasks.resumeTask = nil
        _ = await pauseWakeForDictationIfNeeded()
        guard isLifecycleActive(lifecycle), self.tab(tabId) != nil, gateway(tab.gatewayId) != nil, isConnected(tab.gatewayId) else {
            return
        }

        _ = try? await client.voiceSetSttLease(
            gatewayId: tab.gatewayId,
            profile: tab.profile,
            lease: Self.sttLeaseId,
            active: true
        )
        guard isLifecycleActive(lifecycle), self.tab(tabId) != nil, gateway(tab.gatewayId) != nil, isConnected(tab.gatewayId) else {
            return
        }

        do {
            try audio.startDictationCapture()
            voice.recordingTabId = tabId
            voice.recordingGatewayId = tab.gatewayId
            voice.recordingProfile = tab.profile
        } catch {
            voice.voiceError = error.hermesMessage
            _ = try? await client.voiceSetSttLease(
                gatewayId: tab.gatewayId,
                profile: tab.profile,
                lease: Self.sttLeaseId,
                active: false
            )
            guard isLifecycleActive(lifecycle) else { return }
            await resumeWakeAfterVoice()
        }
    }

    func stopDictationAndTranscribe() async {
        voiceTasks.wakeDictationAutoStopTask?.cancel()
        voiceTasks.wakeDictationAutoStopTask = nil
        guard let tabId = voice.recordingTabId,
              let gatewayId = voice.recordingGatewayId else { return }
        let lifecycle = lifecycleGeneration
        let profile = voice.recordingProfile
        let clip = audioController?.stopDictationCapture() ?? Data()
        voice.recordingTabId = nil
        voice.recordingGatewayId = nil
        voice.recordingProfile = nil

        defer {
            if isLifecycleActive(lifecycle) {
                scheduleVoiceLeaseReleaseAndWakeResume(gatewayId: gatewayId, profile: profile, lifecycle: lifecycle)
            }
        }

        guard !clip.isEmpty, isLifecycleActive(lifecycle), tab(tabId) != nil, gateway(gatewayId) != nil else {
            return
        }
        // Preserve the clip BEFORE starting upload so navigating back keeps the tab alive and
        // retains recoverable audio until successful delivery or explicit discard. Do not evict
        // another chat's saved clip unless this upload actually fails or the gateway is offline.
        let preserved = storePendingDictationClip(
            tabId: tabId,
            gatewayId: gatewayId,
            profile: profile,
            audioWav: clip,
            evictIfNeeded: false
        )
        guard isConnected(gatewayId) else {
            evictExcessPendingDictationClips(preservingKey: preserved.key)
            voice.voiceError = "Gateway disconnected before transcription finished."
            return
        }
        let token = UUID()
        voiceTasks.activeTranscriptionToken = token
        voice.transcribing = true
        voice.transcribingTabId = tabId
        voice.transcribingClipKey = preserved.key
        defer {
            if voiceTasks.activeTranscriptionToken == token {
                voiceTasks.activeTranscriptionToken = nil
                voice.transcribing = false
                voice.transcribingTabId = nil
                voice.transcribingClipKey = nil
            }
        }

        do {
            let outcome = try await client.voiceTranscribeAudio(
                gatewayId: gatewayId,
                profile: profile,
                audioBytes: clip,
                mimeType: "audio/wav"
            )
            guard isLifecycleActive(lifecycle), tab(tabId) != nil, gateway(gatewayId) != nil else { return }
            voice.lastProvider = outcome.provider
            appendDictationTranscript(outcome.transcript, to: tabId)
            removePendingDictationClip(matching: preserved.sequence, for: tabId)
        } catch {
            guard isLifecycleActive(lifecycle), tab(tabId) != nil, gateway(gatewayId) != nil else { return }
            evictExcessPendingDictationClips(preservingKey: preserved.key)
            voice.voiceError = error.hermesMessage
        }
    }

    // MARK: - Text-to-Speech (TTS)

    func toggleReadAloud(gatewayId: String?, profile: String?) async {
        let next = !voice.readAloudEnabled
        voice.readAloudEnabled = next
        voice.voiceError = nil
        if !next {
            stopSpeaking()
        }
        guard let gatewayId, isConnected(gatewayId), hasRestAccess(gatewayId) else { return }
        _ = try? await client.voiceSetTtsLease(
            gatewayId: gatewayId,
            profile: profile,
            lease: Self.ttsLeaseId,
            active: next
        )
    }

    func speakReply(_ text: String, gatewayId: String, profile: String?) async {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, isConnected(gatewayId) else { return }
        guard hasRestAccess(gatewayId) else {
            voice.voiceError = "Text-to-speech requires REST access on this gateway."
            return
        }
        guard let audio = ensureAudioController() else {
            voice.voiceError = AudioCaptureError.unavailable.localizedDescription
            return
        }

        voice.voiceError = nil
        voice.speaking = true
        do {
            let outcome = try await client.voiceSpeakText(gatewayId: gatewayId, profile: profile, text: trimmed)
            voice.lastProvider = outcome.provider
            try audio.playAudio(outcome.audioBytes) { [weak self] in
                Task { @MainActor [weak self] in
                    self?.voice.speaking = false
                }
            }
        } catch {
            voice.speaking = false
            voice.voiceError = error.hermesMessage
        }
    }

    func stopSpeaking() {
        audioController?.stopPlayback()
        voice.speaking = false
    }

    // MARK: - Wake Word (`wake.*`, off by default — Owner Decision 3)

    func loadWakeStatus(scope: ProfileScope, force: Bool = false) async {
        if !force, let cached = voice.wakeStatus, cached.value != nil, voice.wakeGatewayId == scope.gatewayId {
            return
        }
        guard isConnected(scope.gatewayId) else { return }
        if voice.wakeStatus?.value == nil {
            voice.wakeStatus = .loading
        }
        do {
            let status = try await client.wakeStatus(
                gatewayId: scope.gatewayId,
                profile: scope.profile,
                surface: "gui",
                clientCapture: true
            )
            voice.wakeStatus = .loaded(status)
            voice.wakePhrase = status.phrase.isEmpty ? voice.wakePhrase : status.phrase
            voice.wakeProvider = status.provider
            voice.wakeCaptureMode = status.capture
            voice.wakeError = status.hint.isEmpty ? nil : status.hint
        } catch {
            let msg = error.hermesMessage
            if voice.wakeStatus?.value == nil {
                voice.wakeStatus = .failed(msg)
            }
            voice.wakeError = msg
        }
    }

    func loadElevenLabsVoices(scope: ProfileScope, force: Bool = false) async {
        if !force, let cached = voice.elevenLabsVoices, cached.value != nil {
            return
        }
        guard isConnected(scope.gatewayId), hasRestAccess(scope.gatewayId) else { return }
        if voice.elevenLabsVoices?.value == nil {
            voice.elevenLabsVoices = .loading
        }
        do {
            let res = try await client.voiceElevenlabsVoices(gatewayId: scope.gatewayId, profile: scope.profile)
            voice.elevenLabsVoices = .loaded(res)
        } catch {
            if voice.elevenLabsVoices?.value == nil {
                voice.elevenLabsVoices = .failed(error.hermesMessage)
            }
        }
    }

    func setWakeWordEnabled(_ enabled: Bool, scope: ProfileScope) async {
        voice.wakeError = nil
        if !enabled {
            await disableWakeWord(persist: true)
            return
        }
        guard isConnected(scope.gatewayId) else {
            voice.wakeError = "Connect to the gateway before enabling wake word."
            voice.optedIn = false
            return
        }
        guard let audio = ensureAudioController() else {
            voice.wakeError = AudioCaptureError.unavailable.localizedDescription
            voice.optedIn = false
            return
        }
        let granted = await audio.requestMicrophoneAccess()
        voice.micPermissionDenied = !granted
        guard granted else {
            voice.wakeError = AudioCaptureError.permissionDenied.localizedDescription
            voice.optedIn = false
            return
        }

        var gatewayArmed = false
        do {
            // Do not pass `session_id`: upstream routes events with a non-empty `session_id` to
            // that session stream instead of the unscoped gateway channel (`methods_voice.py:592,505`).
            let result = try await client.wakeStart(
                gatewayId: scope.gatewayId,
                profile: scope.profile,
                surface: "gui",
                persist: true,
                clientCapture: true,
                sessionId: nil
            )
            guard result.started else {
                voice.optedIn = false
                voice.wakeListening = false
                voice.wakeError = result.hint ?? result.reason ?? "Wake word could not be started."
                return
            }
            gatewayArmed = true
            voice.optedIn = true
            voice.wakeListening = true
            voice.wakePaused = false
            voice.wakeGatewayId = scope.gatewayId
            voice.wakeProfile = scope.profile
            voice.wakePhrase = result.phrase ?? voice.wakePhrase
            voice.wakeProvider = result.provider ?? voice.wakeProvider
            voice.wakeCaptureMode = result.capture ?? "client"

            if voice.wakeCaptureMode == "client" {
                try startClientWakeAudioStream(
                    gatewayId: scope.gatewayId,
                    profile: scope.profile,
                    sampleRate: result.sampleRate ?? 16_000
                )
            }
        } catch {
            if gatewayArmed {
                await disableWakeWord(persist: true)
            } else {
                voice.optedIn = false
                voice.wakeListening = false
                voice.wakePaused = false
            }
            voice.wakeError = error.hermesMessage
        }
    }

    private func startClientWakeAudioStream(gatewayId: String, profile: String?, sampleRate: UInt32) throws {
        guard let audio = ensureAudioController() else {
            throw AudioCaptureError.unavailable
        }
        let rate = sampleRate == 0 ? UInt32(16_000) : sampleRate
        voiceTasks.feedTask?.cancel()
        voiceTasks.consecutiveFeedFailures = 0
        let generation = voiceTasks.generation
        try audio.startWakeCapture(sampleRate: rate) { [weak self] pcmChunk in
            Task { @MainActor [weak self] in
                await self?.forwardClientWakeChunk(
                    pcmChunk,
                    gatewayId: gatewayId,
                    profile: profile,
                    sampleRate: rate,
                    generation: generation
                )
            }
        }
    }

    private func forwardClientWakeChunk(
        _ pcmChunk: Data,
        gatewayId: String,
        profile: String?,
        sampleRate: UInt32,
        generation: Int
    ) async {
        // Chunk PCM into <= 64,000-byte frames aligned to 16-bit samples (`methods_voice.py:701`).
        let cap = 64_000
        var offset = 0
        while offset < pcmChunk.count {
            let end = min(offset + cap, pcmChunk.count)
            let slice = pcmChunk.subdata(in: offset..<end)
            offset = end
            guard slice.count % 2 == 0, !slice.isEmpty else { continue }
            guard !Task.isCancelled,
                  voiceTasks.generation == generation,
                  voice.wakeListening,
                  !voice.wakePaused,
                  voice.wakeGatewayId == gatewayId,
                  isConnected(gatewayId) else { return }
            do {
                let outcome = try await client.wakeFeed(
                    gatewayId: gatewayId,
                    profile: profile,
                    pcmInt16Le: slice,
                    sampleRate: sampleRate
                )
                guard !Task.isCancelled,
                      voiceTasks.generation == generation,
                      voice.wakeListening,
                      !voice.wakePaused,
                      voice.wakeGatewayId == gatewayId else { return }
                if outcome.fed {
                    voiceTasks.consecutiveFeedFailures = 0
                } else {
                    let reason = outcome.reason ?? "rejected"
                    let message = reason == "not_owner"
                        ? "Wake word stream stopped: gateway lease lost (\(reason))."
                        : "Wake word stream rejected (\(reason))."
                    if await noteWakeFeedFailure(gatewayId: gatewayId, profile: profile, message: message) {
                        return
                    }
                }
            } catch {
                if error is CancellationError { return }
                guard !Task.isCancelled,
                      voiceTasks.generation == generation,
                      voice.wakeListening,
                      !voice.wakePaused,
                      voice.wakeGatewayId == gatewayId else { return }
                if await noteWakeFeedFailure(gatewayId: gatewayId, profile: profile, message: error.hermesMessage) {
                    return
                }
            }
        }
    }

    private func noteWakeFeedFailure(gatewayId: String, profile: String?, message: String) async -> Bool {
        voiceTasks.consecutiveFeedFailures += 1
        guard voiceTasks.consecutiveFeedFailures >= Self.maxConsecutiveWakeFeedFailures else {
            return false
        }
        // Desktop `lib/wake-client-capture.ts:25,245,280` + `store/wake-word.ts:67-79`:
        // stop capture and release the gateway lease without clearing persistent opt-in.
        audioController?.stopCapture()
        voiceTasks.cancelAll()
        voice.wakeListening = false
        voice.wakePaused = false
        voice.wakeError = message
        if isConnected(gatewayId) {
            _ = try? await client.wakeStop(gatewayId: gatewayId, profile: profile, persist: nil)
        }
        return true
    }

    private func pauseWakeForDictationIfNeeded() async -> Bool {
        guard voice.wakeListening, !voice.wakePaused, let gwId = voice.wakeGatewayId else { return false }
        voice.wakePaused = true
        audioController?.stopCapture()
        _ = try? await client.wakePause(gatewayId: gwId, profile: voice.wakeProfile)
        return true
    }

    /// Reconcile and re-arm the wake-word listener after detection or dictation (`wake-word.ts:359-419`).
    func resumeWakeAfterVoice(retryIntervalMs: UInt64 = 1_500) async {
        guard voice.recordingTabId == nil,
              voice.optedIn,
              voice.wakeListening,
              voice.wakePaused,
              let gwId = voice.wakeGatewayId,
              isConnected(gwId) else { return }
        let profile = voice.wakeProfile
        let gen = voiceTasks.generation
        do {
            _ = try await client.wakeResume(gatewayId: gwId, profile: profile)
        } catch {
            if error.isGatewayTooOld { return }
        }

        for attempt in 0..<3 {
            guard !Task.isCancelled,
                  voiceTasks.generation == gen,
                  voice.recordingTabId == nil,
                  voice.optedIn,
                  voice.wakeListening,
                  voice.wakeGatewayId == gwId,
                  isConnected(gwId) else { return }
            do {
                if try await reconcileWakeStatusAndArmIfNeeded(
                    gatewayId: gwId,
                    profile: profile,
                    generation: gen,
                    requireWakeListening: true,
                    failOnNonOwnedRefusal: attempt == 2
                ) {
                    return
                }
            } catch {
                if attempt == 2 {
                    voice.wakeError = error.hermesMessage
                }
            }
            if attempt < 2 {
                try? await Task.sleep(for: .milliseconds(retryIntervalMs))
            }
        }
    }

    /// Re-arm wake-word capture on connect/reconnect when the user previously opted in (`wake-word.ts:268-303`).
    func armWakeWordIfOptedIn(gatewayId: String) async {
        guard voice.optedIn,
              voice.wakeGatewayId == gatewayId,
              voice.recordingTabId == nil,
              isConnected(gatewayId) else { return }
        let gen = voiceTasks.generation
        let profile = voice.wakeProfile
        do {
            _ = try await reconcileWakeStatusAndArmIfNeeded(
                gatewayId: gatewayId,
                profile: profile,
                generation: gen,
                requireWakeListening: false,
                failOnNonOwnedRefusal: true
            )
        } catch {
            guard !Task.isCancelled,
                  voiceTasks.generation == gen,
                  voice.wakeGatewayId == gatewayId else { return }
            audioController?.stopCapture()
            voice.wakeListening = false
            voice.wakePaused = false
            voice.wakeError = error.hermesMessage
        }
    }

    /// Query `wake.status` and either attach client capture to an owned listener or passively
    /// call `wake.start` without `persist`. Returns `true` when resolved (no retry needed).
    private func reconcileWakeStatusAndArmIfNeeded(
        gatewayId: String,
        profile: String?,
        generation: Int,
        requireWakeListening: Bool,
        failOnNonOwnedRefusal: Bool
    ) async throws -> Bool {
        func stillValid() -> Bool {
            !Task.isCancelled
                && voiceTasks.generation == generation
                && voice.recordingTabId == nil
                && voice.optedIn
                && (!requireWakeListening || voice.wakeListening)
                && voice.wakeGatewayId == gatewayId
                && isConnected(gatewayId)
        }

        let status = try await client.wakeStatus(
            gatewayId: gatewayId,
            profile: profile,
            surface: "gui",
            clientCapture: true
        )
        guard stillValid() else { return true }
        voice.wakeStatus = .loaded(status)
        voice.wakePhrase = status.phrase.isEmpty ? voice.wakePhrase : status.phrase
        voice.wakeProvider = status.provider
        voice.wakeCaptureMode = status.capture

        if !status.enabled || !status.available {
            audioController?.stopCapture()
            voice.wakePaused = false
            voice.wakeListening = false
            if !status.enabled { voice.optedIn = false }
            voice.wakeError = status.hint.isEmpty ? nil : status.hint
            return true
        }
        if status.listening, status.ownedByCaller {
            voice.wakePaused = false
            voice.wakeListening = true
            voice.wakeError = nil
            if status.capture == "client" || status.capture == "remote" || status.capture == "external" {
                try startClientWakeAudioStream(
                    gatewayId: gatewayId,
                    profile: profile,
                    sampleRate: status.sampleRate
                )
            }
            return true
        }
        // Passive re-arm without `persist` (`wake-word.ts:268-303,356,398`, `methods_voice.py:551-590`).
        let started = try await client.wakeStart(
            gatewayId: gatewayId,
            profile: profile,
            surface: "gui",
            persist: nil,
            clientCapture: true,
            sessionId: nil
        )
        guard stillValid() else {
            let shouldReleaseLease = voiceTasks.generation != generation
                || !voice.optedIn
                || voice.recordingTabId != nil
                || voice.wakeGatewayId != gatewayId
            if started.started, shouldReleaseLease, isConnected(gatewayId) {
                _ = try? await client.wakeStop(gatewayId: gatewayId, profile: profile, persist: nil)
            }
            return true
        }
        if started.started {
            voice.wakePaused = false
            voice.wakeListening = true
            voice.wakeError = nil
            voice.wakePhrase = started.phrase ?? voice.wakePhrase
            voice.wakeProvider = started.provider ?? voice.wakeProvider
            voice.wakeCaptureMode = started.capture ?? "client"
            if voice.wakeCaptureMode == "client" {
                do {
                    try startClientWakeAudioStream(
                        gatewayId: gatewayId,
                        profile: profile,
                        sampleRate: started.sampleRate ?? status.sampleRate
                    )
                } catch {
                    if isConnected(gatewayId) {
                        _ = try? await client.wakeStop(gatewayId: gatewayId, profile: profile, persist: nil)
                    }
                    throw error
                }
            }
            return true
        }
        if started.reason == "owned" || failOnNonOwnedRefusal {
            audioController?.stopCapture()
            voice.wakePaused = false
            voice.wakeListening = false
            voice.wakeError = started.hint ?? started.reason ?? "Wake word is active on another surface."
            return true
        }
        return false
    }

    func stopDictationIfRecording(tabId: ChatTab.ID) {
        guard voice.recordingTabId == tabId else { return }
        voiceTasks.wakeDictationAutoStopTask?.cancel()
        voiceTasks.wakeDictationAutoStopTask = nil
        let gatewayId = voice.recordingGatewayId
        let profile = voice.recordingProfile
        _ = audioController?.stopDictationCapture()
        voice.recordingTabId = nil
        voice.recordingGatewayId = nil
        voice.recordingProfile = nil
        scheduleVoiceLeaseReleaseAndWakeResume(gatewayId: gatewayId, profile: profile)
    }

    private func disableWakeWord(persist: Bool) async {
        audioController?.stopCapture()
        voiceTasks.cancelAll()
        let gwId = voice.wakeGatewayId
        let profile = voice.wakeProfile
        voice.optedIn = false
        voice.wakeListening = false
        voice.wakePaused = false
        voice.wakeGatewayId = nil
        voice.wakeProfile = nil
        if let gwId, isConnected(gwId) {
            _ = try? await client.wakeStop(gatewayId: gwId, profile: profile, persist: persist)
        }
    }

    func handleWakeDetected(gatewayId: String, payloadJson: String) {
        guard let event = parseWakeDetectedEvent(payloadJson: payloadJson) else { return }
        voice.lastWakeDetection = event
        // Upstream pauses the detector on emit (`methods_voice.py:494`): stop client PCM feed and
        // mark `wakePaused` immediately so audio does not stream into a paused detector.
        if voice.wakeListening && voice.wakeGatewayId == gatewayId {
            voiceTasks.generation &+= 1
            voiceTasks.consecutiveFeedFailures = 0
            voiceTasks.feedTask?.cancel()
            voiceTasks.feedTask = nil
            voiceTasks.resumeTask?.cancel()
            voiceTasks.resumeTask = nil
            voiceTasks.wakeTriggerTask?.cancel()
            voiceTasks.wakeTriggerTask = nil
            voice.wakePaused = true
            if voice.recordingTabId == nil {
                audioController?.stopCapture()
            }
        }
        guard isConnected(gatewayId),
              voice.optedIn,
              voice.wakeGatewayId == gatewayId else { return }
        if event.startNewSession || focusedTab?.gatewayId != gatewayId {
            newSession(gatewayId: gatewayId)
            if let profile = event.profile, !profile.isEmpty, let tab = focusedTab, tab.sessionId == nil {
                setDraftProfile(profile, tabId: tab.id)
            }
        }
        guard let tab = focusedTab, tab.gatewayId == gatewayId else { return }
        composerFocusRequest = tab.id
        // Desktop `wiring.tsx:833-865` -> `use-composer-voice.ts:356`: wake starts dictation in the
        // target tab, and wake re-arms only when that voice turn completes (or hits the 60 s cap).
        guard voice.recordingTabId != tab.id else { return }
        let triggerGen = voiceTasks.generation
        let tabId = tab.id
        voiceTasks.wakeTriggerTask = Task { @MainActor [weak self] in
            guard let self,
                  !Task.isCancelled,
                  self.voiceTasks.generation == triggerGen,
                  self.isConnected(gatewayId),
                  self.voice.optedIn,
                  self.voice.wakeGatewayId == gatewayId else { return }
            await self.toggleDictation(for: tabId)
            guard !Task.isCancelled,
                  self.voiceTasks.generation == triggerGen else { return }
            if self.voice.recordingTabId == tabId,
               self.voice.optedIn,
               self.voice.wakeGatewayId == gatewayId {
                self.scheduleWakeDictationAutoStop(
                    for: tabId,
                    generation: triggerGen,
                    maxDurationMs: self.voiceTasks.wakeDictationMaxDurationMs
                )
            } else if self.voice.recordingTabId == nil,
                      self.voice.wakePaused,
                      !self.voice.micPermissionDenied {
                await self.resumeWakeAfterVoice()
            }
        }
    }

    private func scheduleWakeDictationAutoStop(
        for tabId: ChatTab.ID,
        generation: Int,
        maxDurationMs: UInt64
    ) {
        voiceTasks.wakeDictationAutoStopTask?.cancel()
        voiceTasks.wakeDictationAutoStopTask = Task { @MainActor [weak self] in
            if maxDurationMs > 0 {
                try? await Task.sleep(for: .milliseconds(maxDurationMs))
            }
            guard let self,
                  !Task.isCancelled,
                  self.voiceTasks.generation == generation,
                  self.voice.recordingTabId == tabId else { return }
            self.voiceTasks.wakeDictationAutoStopTask = nil
            await self.stopDictationAndTranscribe()
        }
    }

    /// Stop active capture during a transient `.reconnecting`/`.disconnected` transition while keeping
    /// `optedIn`, `wakeGatewayId`, and `wakeProfile` intact so `didConnect` can re-arm wake capture.
    func suspendVoiceForConnectionLoss(gatewayId: String) {
        if voice.recordingGatewayId == gatewayId {
            voiceTasks.wakeDictationAutoStopTask?.cancel()
            voiceTasks.wakeDictationAutoStopTask = nil
            audioController?.stopCapture()
            voice.recordingTabId = nil
            voice.recordingGatewayId = nil
            voice.recordingProfile = nil
            voice.transcribing = false
        }
        if voice.wakeGatewayId == gatewayId {
            if voice.recordingTabId == nil {
                audioController?.stopCapture()
            }
            voiceTasks.cancelAll()
            voice.wakeListening = false
            voice.wakePaused = false
        }
    }

    func stopVoiceOnDisconnect(gatewayId: String) {
        let hadVoiceOnGateway = voice.recordingGatewayId == gatewayId || voice.wakeGatewayId == gatewayId
        suspendVoiceForConnectionLoss(gatewayId: gatewayId)
        if voice.wakeGatewayId == gatewayId {
            voice.optedIn = false
            voice.wakeGatewayId = nil
            voice.wakeProfile = nil
        }
        if hadVoiceOnGateway {
            stopSpeaking()
        }
    }

    func shutdownVoice() {
        audioController?.stopCapture()
        audioController?.stopPlayback()
        voiceTasks.cancelAll()
        voiceTasks.activeTranscriptionToken = nil
        voice.recordingTabId = nil
        voice.recordingGatewayId = nil
        voice.recordingProfile = nil
        voice.pendingDictationClips.removeAll()
        voice.voiceError = nil
        voice.transcribing = false
        voice.transcribingTabId = nil
        voice.transcribingClipKey = nil
        voice.speaking = false
        voice.wakeListening = false
        voice.wakePaused = false
        voice.optedIn = false
    }
}
