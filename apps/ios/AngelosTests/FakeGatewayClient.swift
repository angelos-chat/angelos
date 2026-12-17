import Foundation
import HermesCore
@testable import Angelos

/// Lock-protected storage for mutable test-double properties read from background async methods
/// while tests configure them on the main actor.
@propertyWrapper
final class TestLocked<Value>: @unchecked Sendable {
    private let lock = NSLock()
    private var value: Value

    init(wrappedValue: Value) {
        self.value = wrappedValue
    }

    var wrappedValue: Value {
        get { lock.withLock { value } }
        set { lock.withLock { value = newValue } }
    }

    var projectedValue: TestLocked<Value> { self }

    func withLock<T>(_ body: (inout Value) throws -> T) rethrows -> T {
        try lock.withLock { try body(&value) }
    }
}

/// A `GatewayClient` that records every call (in order) and answers from canned values, so the
/// model's flows can be checked without a gateway. `fail[method]` makes that method throw.
final class FakeGatewayClient: GatewayClient, @unchecked Sendable {
    private let lock = NSLock()
    private var log: [String] = []
    private var listener: GatewayListener?

    @TestLocked var fail: [String: HermesError] = [:]
    /// Answer `closeSession` only after this long (a slow detach).
    @TestLocked var closeDelay: Duration?
    @TestLocked var resumeDelay: Duration?
    @TestLocked var connectGate: (@Sendable () async -> Void)?
    @TestLocked var billingChargeGate: (@Sendable () async -> Void)?
    @TestLocked var billingStepUpGate: (@Sendable () async -> Void)?
    @TestLocked var subscriptionPreviewGate: (@Sendable () async -> Void)?
    @TestLocked var subscriptionUpgradeGate: (@Sendable () async -> Void)?
    @TestLocked var groupSendGate: (@Sendable () async -> Void)?
    @TestLocked var groupRenewGate: (@Sendable () async -> Void)?
    @TestLocked var groupDisbandGate: (@Sendable () async -> Void)?
    @TestLocked var groupDownloadGate: (@Sendable () async -> Void)?
    @TestLocked var memoryProviderConfigGate: (@Sendable (String) async -> Void)?
    @TestLocked var providerValidateGate: (@Sendable () async -> Void)?
    @TestLocked var sidebarGate: (@Sendable () async -> Void)?
    @TestLocked var createSessionGate: (@Sendable () async -> Void)?
    @TestLocked var openPrompts: [SessionEvent] = []
    @TestLocked var answeredPromptId: String?
    @TestLocked var resumeSessionGate: (@Sendable () async -> Void)?
    @TestLocked var lastPromptAttachmentCount: Int?
    @TestLocked var submitPromptGate: (@Sendable () async -> Void)?
    @TestLocked var attachFileGate: (@Sendable () async -> Void)?
    @TestLocked var createProfileGate: (@Sendable () async -> Void)?
    @TestLocked var telegramOnboardingStartGate: (@Sendable () async -> Void)?
    @TestLocked var branchSessionGate: (@Sendable () async -> Void)?
    @TestLocked var slashExecGate: (@Sendable () async -> Void)?
    @TestLocked var voiceTranscribeGate: (@Sendable () async -> Void)?
    @TestLocked var petInfoGate: (@Sendable () async -> Void)?
    /// The text of the one row a `resumeSession` snapshot carries (read when the call starts).
    @TestLocked var resumeText = "hello"
    /// Resume returns no transcript rows (a stored session with no turns yet).
    @TestLocked var resumeEmpty = false
    /// The prompts a resume says are queued or started (a started one runs).
    @TestLocked var resumePending: [PendingSubmission] = []
    /// What a `resumeSession` snapshot says the chat runs with (the history's model and effort).
    @TestLocked var resumeInfo: SessionInfoUpdate = .empty
    /// A `resumeSession` that fails only once its gate opens (a read that fails while it loads).
    @TestLocked var resumeFailure: HermesError?
    /// The session each `setModel`, `setReasoning`, `setFast` and `setApprovalMode` went to, in order.
    @TestLocked var settingSessions: [String] = []
    /// Models whose `setModel` asks first unless confirmed (a guarded, costly model).
    @TestLocked var guardedModels: Set<String> = []
    @TestLocked var setModelGate: (@Sendable () async -> Void)?
    /// What each `attachImage` was given, in order.
    @TestLocked var attachedImages: [(filename: String, contentBase64: String)] = []
    /// `deleteSession` answers that the session was already gone.
    @TestLocked var deleteAbsent = false
    /// profile → every stored project `listProjects` answers (archived included).
    @TestLocked var storedProjects: [String: [ProjectInfo]] = [:]
    @TestLocked var sidebarRows: [String: [ProfileSessions]] = [:]
    /// What `archivedSessions` lists, by gateway and profile.
    @TestLocked var archivedRows: [ProfileScope: [SessionSummary]] = [:]
    @TestLocked var searchHits: [String: [SessionSearchHit]] = [:]
    /// gateway id → the error its search answers.
    @TestLocked var searchFailures: [String: HermesError] = [:]
    @TestLocked var projectTrees: [String: ProjectTree] = [:]
    /// "gateway/profile/project" → the project's own chats, newest first (`projectSessions`);
    /// absent: a gateway that cannot page them.
    @TestLocked var projectChats: [String: [SessionSummary]] = [:]
    /// The page a `projectSessions` read without a limit gets (the core's default, smaller here).
    @TestLocked var projectPageSize: UInt32 = 2
    /// Cursors the owner refuses (`InvalidCursorError`).
    @TestLocked var refusedCursors: Set<String> = []
    /// Each `projectSessions` read answers only once its gate (taken in call order) opens; the page
    /// is read at the call.
    @TestLocked var projectSessionsGates: [ReadGate] = []

    /// Holds one answer until `open()`.
    final class ReadGate: @unchecked Sendable {
        private let lock = NSLock()
        private var continuation: CheckedContinuation<Void, Never>?
        private var opened = false

        var isWaiting: Bool { lock.withLock { continuation != nil } }

        func wait() async {
            await withCheckedContinuation { c in
                let resume = lock.withLock { () -> Bool in
                    if opened { return true }
                    continuation = c
                    return false
                }
                if resume { c.resume() }
            }
        }

        func open() {
            let c = lock.withLock { () -> CheckedContinuation<Void, Never>? in
                opened = true
                defer { continuation = nil }
                return continuation
            }
            c?.resume()
        }
    }
    @TestLocked var rewound = RewindOutcome(status: "rewound", rewoundCount: 1, targetText: "the undone message", targetMessageId: 7)
    /// What `slash.exec` answers.
    /// gateway id → the topic names its Hermes settings keep.
    @TestLocked var storedTopicNames: [String: [TopicName]] = [:]
    /// gateway id → its cron jobs; job id → its runs, newest first.
    @TestLocked var storedCronJobs: [String: [CronJob]] = [:]
    @TestLocked var storedCronRuns: [String: [CronRun]] = [:]
    @TestLocked var slashOutcome = SlashOutcome(kind: "exec", output: "done", message: nil, notice: nil, warning: nil, confirmRequired: false)
    @TestLocked var branched = "branch-1"
    @TestLocked var breakdown = ContextBreakdown(
        categories: [ContextCategory(id: "messages", label: "Messages", color: "#2563eb", tokens: 900)],
        contextUsed: 900, contextMax: 10_000, contextPercent: 9, estimatedTotal: 900, contextEstimated: false,
        contextSource: "provider", model: "m", files: []
    )

    var calls: [String] {
        lock.lock(); defer { lock.unlock() }
        return log
    }

    func calls(_ prefix: String) -> [String] {
        calls.filter { $0.hasPrefix(prefix) }
    }

    private func record(_ call: String) throws {
        lock.withLock { log.append(call) }
        if let failure = fail[String(call.prefix { $0 != " " })] {
            throw failure
        }
    }

    static func snapshot(_ sessionId: String, profile: String = "default", messages: [TranscriptMessage] = []) -> SessionSnapshot {
        SessionSnapshot(sessionId: sessionId, storedSessionId: sessionId, profile: profile, running: false, revision: 1,
                        executionGeneration: 1, messageCount: UInt32(messages.count), messages: messages, pending: [],
                        info: .empty)
    }

    static func hit(_ sessionId: String, profile: String = "default", title: String? = nil, lastActive: UInt64 = 0, archived: Bool = false) -> SessionSearchHit {
        SessionSearchHit(sessionId: sessionId, profile: profile, title: title, snippet: "…\(sessionId)…", role: "user",
                         lastActive: lastActive, startedAt: nil, model: nil, source: nil, messageCount: 2, archived: archived)
    }

    static func summary(_ sessionId: String, title: String? = nil) -> SessionSummary {
        SessionSummary(sessionId: sessionId, profile: "default", title: title, updatedAt: 2000, startedAt: 1000, messageCount: 1,
                       running: false, preview: nil, model: nil, source: nil)
    }

    static func profile(_ name: String) -> ProfileSummary {
        ProfileSummary(name: name, displayName: nil, isDefault: name == "default", model: nil, provider: nil)
    }

    // MARK: Lifecycle

    func setListener(listener: GatewayListener) {
        lock.withLock { self.listener = listener }
        try? record("setListener")
    }
    func clearListener() {
        lock.withLock { self.listener = nil }
        try? record("clearListener")
    }
    func connectionPolicy() -> ConnectionPolicy {
        ConnectionPolicy(requestTimeoutMs: 1, promptSubmitTimeoutMs: 1, heartbeatIntervalMs: 0, heartbeatDeadlineMs: 0,
                         reconnectBaseMs: 1, reconnectCapMs: 1, stableOpenMs: 1, readyTimeoutMs: 1, replayTimeoutMs: 1, autoReconnect: false)
    }
    func setConnectionPolicy(policy: ConnectionPolicy) {}
    /// Gateways whose credential reads no REST (a ticket).
    @TestLocked var noRestGateways: Set<String> = []
    func hasRestAccess(gatewayId: String) -> Bool { !noRestGateways.contains(gatewayId) }
    func setRequestTimeoutMs(timeoutMs: UInt64) {}
    /// Per-gateway core connection status tracked accurately across `connect` / `disconnect`.
    @TestLocked var gatewayStatuses: [String: ConnectionStatus] = [:]
    /// Optional per-gateway `connect` failure override (checked after `fail["connect"]`).
    @TestLocked var connectFailByGateway: [String: HermesError] = [:]
    /// Optional per-gateway `connect` gate so tests can stall one gateway while another opens.
    @TestLocked var connectGateByGateway: [String: @Sendable () async -> Void] = [:]
    /// Optional gate inside `appForegrounded()` to test superseded foregrounds and resume states.
    @TestLocked var appForegroundedGate: (@Sendable () async -> Void)?

    func emitConnectionState(gatewayId: String, status: ConnectionStatus) {
        gatewayStatuses[gatewayId] = status
        lock.withLock { listener }?.onConnectionState(gatewayId: gatewayId, status: status)
    }
    func connectionStatus(gatewayId: String) -> ConnectionStatus {
        gatewayStatuses[gatewayId] ?? .disconnected
    }
    func isConnected(gatewayId: String) -> Bool {
        gatewayStatuses[gatewayId] == .connected
    }
    func connectedGatewayIds() -> [String] {
        gatewayStatuses.compactMap { $0.value == .connected ? $0.key : nil }
    }
    /// The next `connect` throws this once its gate opens (a dial that fails after a while), then
    /// it is gone.
    @TestLocked var connectFailureAfterGate: HermesError?
    func connect(gatewayId: String) async throws {
        try record("connect \(gatewayId)")
        if let gate = connectGateByGateway[gatewayId] { await gate() }
        if let gate = connectGate { await gate() }
        if let gwFailure = connectFailByGateway[gatewayId] {
            throw gwFailure
        }
        if let failure = $connectFailureAfterGate.withLock({ pending in defer { pending = nil }; return pending }) {
            throw failure
        }
        gatewayStatuses[gatewayId] = .connected
        lock.withLock { voiceStorage.socketGeneration &+= 1 }
    }
    func connectTunneled(gatewayId: String, localPort: UInt16, controlPort: UInt16?) async throws {
        try record("connectTunneled \(gatewayId)")
        gatewayStatuses[gatewayId] = .connected
        lock.withLock { voiceStorage.socketGeneration &+= 1 }
    }
    /// What each `connectSsh` answers, in turn; `.connected` once they run out.
    @TestLocked var sshOutcomes: [SshConnectOutcome] = []
    /// The answers each `connectSsh` was given (in call order, recorded when each dial starts).
    private var _sshAnswers: [SshAnswers] = []
    var sshAnswers: [SshAnswers] { lock.withLock { _sshAnswers } }

    /// `connectSsh` waits on this after it is logged; then the next one throws
    /// `connectSshFailureAfterGate` once, if set.
    @TestLocked var connectSshGate: (@Sendable () async -> Void)?
    @TestLocked var connectSshFailureAfterGate: HermesError?

    func connectSsh(gatewayId: String, answers: SshAnswers) async throws -> SshConnectOutcome {
        try record("connectSsh \(gatewayId)")
        lock.withLock { _sshAnswers.append(answers) }
        if let gate = connectSshGate { await gate() }
        if let failure = $connectSshFailureAfterGate.withLock({ pending in defer { pending = nil }; return pending }) {
            throw failure
        }
        let outcome = $sshOutcomes.withLock { $0.isEmpty ? .connected : $0.removeFirst() }
        if case .connected = outcome {
            gatewayStatuses[gatewayId] = .connected
        }
        return outcome
    }

    func generateSshKey() throws -> SshKey {
        try record("generateSshKey")
        return SshKey(keyId: "key-1", publicKey: "ssh-ed25519 AAAA angelos")
    }

    func importSshKey(data: Data, passphrase: String?) async throws -> SshKey {
        try record("importSshKey \(data.count) \(passphrase ?? "-")")
        return SshKey(keyId: "key-2", publicKey: "ssh-ed25519 BBBB imported")
    }

    func deleteSshKey(keyId: String) throws { try record("deleteSshKey \(keyId)") }
    /// The SSH host keys this device pinned (`listSshHostKeys`); a forget takes its host's out.
    @TestLocked var sshHostKeys: [SshHostKey] = []
    func listSshHostKeys() throws -> [SshHostKey] {
        try record("listSshHostKeys")
        return sshHostKeys
    }
    func forgetSshHostKey(host: String, port: UInt16) throws {
        try record("forgetSshHostKey \(host):\(port)")
        $sshHostKeys.withLock { keys in keys.removeAll { $0.host == host && $0.port == port } }
    }

    @TestLocked var forwardPreviewGate: (@Sendable () async -> Void)?
    @TestLocked var nextForwardLocalPortOffset: UInt16 = 0

    func forwardPreview(gatewayId: String, remotePort: UInt16) async throws -> SshPreview {
        if let gate = forwardPreviewGate { await gate() }
        try record("forwardPreview \(gatewayId) \(remotePort)")
        let offset = $nextForwardLocalPortOffset.withLock { v -> UInt16 in let cur = v; v &+= 1; return cur }
        return SshPreview(
            localPort: 40_000 + (remotePort % 1000) + offset,
            remotePort: remotePort,
            generation: UInt64(offset) + 1,
            leaseId: "lease-\(remotePort)-\(offset)"
        )
    }

    func releasePreview(gatewayId: String, preview: SshPreview) async {
        try? record("releasePreview \(gatewayId) \(preview.remotePort)")
    }

    func forwardSshPreview(gatewayId: String, remotePort: UInt16) async throws -> SshPreview {
        try record("forwardSshPreview \(gatewayId) \(remotePort)")
        return SshPreview(localPort: 40_000 + remotePort % 1000, remotePort: remotePort, generation: 1, leaseId: "lease-\(remotePort)")
    }

    func releaseSshPreview(gatewayId: String, preview: SshPreview) async {
        try? record("releaseSshPreview \(gatewayId) \(preview.remotePort)")
    }

    @TestLocked var pauseManager: MultiGatewayManager?

    func setGatewayPaused(gatewayId: String, paused: Bool) throws -> GatewayConfig {
        try record("setGatewayPaused \(gatewayId) \(paused)")
        if paused {
            gatewayStatuses[gatewayId] = .disconnected
        }
        if let mgr = pauseManager {
            return try HermesClient(manager: mgr).setGatewayPaused(gatewayId: gatewayId, paused: paused)
        }
        return GatewayConfig(
            id: gatewayId, name: gatewayId, endpoint: "ws://127.0.0.1:8642/api/ws",
            authToken: nil, operatorName: "Operator", isActive: false, mode: "remote",
            sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil,
            credentialKind: "session_token", paused: paused
        )
    }

    func disconnect(gatewayId: String) {
        try? record("disconnect \(gatewayId)")
        gatewayStatuses[gatewayId] = .disconnected
        lock.withLock { voiceStorage.socketGeneration &+= 1 }
    }
    func simulateNewSocket() {
        lock.withLock { voiceStorage.socketGeneration &+= 1 }
    }
    func disconnectAll() {
        try? record("disconnectAll")
        gatewayStatuses.removeAll()
    }
    func callRaw(gatewayId: String, method: String, paramsJson: String) async throws -> String {
        try record("callRaw \(method)")
        guard method == "plugins.manage" else { return "{}" }
        let response = lock.withLock {
            pluginPinInspections.append(paramsJson)
            return pluginPinInspectionResult
        }
        if let inspectPluginDelay { try? await Task.sleep(for: inspectPluginDelay) }
        return response
    }
    func ping(gatewayId: String) async throws -> Bool { try record("ping \(gatewayId)"); return true }
    func appForegrounded() async {
        try? record("appForegrounded")
        if let gate = appForegroundedGate { await gate() }
    }
    /// `networkChanged` returns only once this opens (a slow check of the sockets).
    @TestLocked var networkChangedGate: (@Sendable () async -> Void)?
    func networkChanged() async {
        try? record("networkChanged")
        if let gate = networkChangedGate { await gate() }
    }

    // MARK: Sessions

    func listProfiles(gatewayId: String) async throws -> [ProfileSummary] { try record("listProfiles \(gatewayId)"); return [Self.profile("default")] }
    func listSessions(gatewayId: String, profile: String?, scope: String?, limit: UInt32?, title: String?, includeHidden: Bool) async throws -> [SessionSummary] {
        try record("listSessions \(gatewayId)"); return []
    }

    // MARK: Hermes Bots (Batch 5)

    /// gateway id → what `botRoster` answers (default: the `default` profile alone).
    @TestLocked var botRosters: [String: BotRoster] = [:]
    /// "gateway/profile" → the session id of the bot's existing Bot Chat.
    @TestLocked var botChats: [String: String] = [:]
    /// A new chat's early title failed (an older gateway): the kickoff must persist it.
    @TestLocked var botChatUntitled = false
    /// "gateway/profile" → why the profile cannot run a turn.
    @TestLocked var runtimeProblems: [String: String] = [:]
    /// Models whose `configureProfile` pick asks for confirmation first.
    @TestLocked var guardedProfileModels: Set<String> = []
    /// "gateway/profile" → its routines.
    @TestLocked var storedRoutines: [String: [RoutineJob]] = [:]
    @TestLocked var routinesScoped = true
    /// Every patch `saveBotMeta` was given, in order ("gateway/name", patch).
    var metaPatches: [(String, BotMetaPatch)] = []
    var configureRequests: [(String, ProfileConfigureRequest)] = []
    var createRequests: [ProfileCreateRequest] = []
    var metaOutcome: BotMetaSaveOutcome = .persisted(revision: 1)

    static func botProfile(_ name: String, title: String? = nil, hidden: Bool = false, pinned: Bool = false, displayName: String? = nil,
                           lastActive: Double? = nil, canonical: String? = nil, preview: String? = nil,
                           lastSessionActive: Double? = nil, lastSessionPreview: String? = nil, previous: [String] = []) -> ProfileSummary {
        let meta = (title != nil || hidden || pinned) ? BotMeta(title: title, hidden: hidden, pinned: pinned) : nil
        let session = canonical.map { BotSession(id: $0, resolvedId: $0, title: "Bot Chat", rootTitle: "Bot Chat", preview: preview,
                                                 lastActive: lastActive, messageCount: 1, liveMessageCount: 1) }
        let lastTs = lastSessionActive ?? (canonical == nil ? lastActive : nil)
        let last = lastTs.map { BotSession(id: "last-\(name)", resolvedId: nil, title: "t", rootTitle: nil,
                                           preview: lastSessionPreview ?? "p", lastActive: $0, messageCount: 1, liveMessageCount: 1) }
        return ProfileSummary(name: name, displayName: displayName, isDefault: name == "default", model: nil, provider: nil,
                              previousNames: previous, canonicalSession: session, lastSession: last, botMeta: meta, botMetaRevision: 0)
    }

    func botRoster(gatewayId: String) async throws -> BotRoster {
        try record("botRoster \(gatewayId)")
        return lock.withLock { botRosters[gatewayId] } ?? BotRoster(profiles: [Self.profile("default")], botModeProtocol: true)
    }
    func describeProfile(gatewayId: String, name: String) async throws -> ProfileDetails {
        try record("describeProfile \(gatewayId) \(name)")
        if let described = lock.withLock({ describedProfiles["\(gatewayId)/\(name)"] }) { return described }
        return ProfileDetails(name: name, description: "about \(name)", soul: "# \(name)", modelProvider: "acme", model: "base")
    }
    func configureProfile(gatewayId: String, name: String, request: ProfileConfigureRequest) async throws -> ProfileConfigureOutcome {
        try record("configureProfile \(gatewayId) \(name)")
        lock.withLock { configureRequests.append(("\(gatewayId)/\(name)", request)) }
        if let model = request.model, guardedProfileModels.contains(model), !request.confirmExpensiveModel {
            return ProfileConfigureOutcome(ok: true, applied: [:], confirmRequired: true, confirmMessage: "\(model) is expensive.")
        }
        var applied: [String: Bool] = [:]
        if request.soul != nil { applied["soul"] = true }
        if request.description != nil { applied["description"] = true }
        if request.model != nil { applied["model"] = true }
        return ProfileConfigureOutcome(ok: true, applied: applied, confirmRequired: false, confirmMessage: nil)
    }
    /// Answer `saveBotMeta` only after this long.
    var saveBotMetaDelay: Duration?
    func saveBotMeta(gatewayId: String, name: String, patch: BotMetaPatch) async throws -> BotMetaSaveOutcome {
        try record("saveBotMeta \(gatewayId) \(name)")
        lock.withLock { metaPatches.append(("\(gatewayId)/\(name)", patch)) }
        if let saveBotMetaDelay { try? await Task.sleep(for: saveBotMetaDelay) }
        return metaOutcome
    }
    func createProfile(gatewayId: String, request: ProfileCreateRequest) async throws -> ProfileCreateOutcome {
        try record("createProfile \(gatewayId) \(request.name) clone=\(request.cloneFrom ?? "-")")
        if let gate = createProfileGate { await gate() }
        lock.withLock {
            createRequests.append(request)
            var roster = botRosters[gatewayId] ?? BotRoster(profiles: [Self.profile("default")], botModeProtocol: true)
            roster.profiles.append(Self.botProfile(request.name))
            botRosters[gatewayId] = roster
        }
        return ProfileCreateOutcome(name: request.name, path: "/p/\(request.name)", soulWritten: request.soul != nil, modelSet: false,
                                    warnings: [], receipt: nil, receiptUnreadable: false)
    }
    func setProfileAvatar(gatewayId: String, name: String, dataUrl: String?) async throws -> UInt64 {
        try record("setProfileAvatar \(gatewayId) \(name) \(dataUrl == nil ? "clear" : "data")"); return 1
    }
    func getProfileAvatar(gatewayId: String, name: String) async throws -> ProfileAsset {
        try record("getProfileAvatar \(gatewayId) \(name)")
        return ProfileAsset(found: false, mime: nil, size: nil, data: nil)
    }
    func deleteProfile(gatewayId: String, name: String) async throws -> ProfileDeleteOutcome {
        try record("deleteProfile \(gatewayId) \(name)")
        if name == "default" {
            throw HermesError.Rpc(code: 400, message: "Cannot delete the default profile.")
        }
        lock.withLock {
            botRosters[gatewayId]?.profiles.removeAll { $0.name == name }
            slice3Storage.profilesByGateway[gatewayId]?.removeAll { $0.name == name }
            slice3Storage.soulByGateway[gatewayId]?.removeValue(forKey: name)
        }
        return ProfileDeleteOutcome(alreadyAbsent: false, settlementPending: false, retryCommand: nil)
    }
    func botRoutines(gatewayId: String, profile: String) async throws -> RoutineList {
        try record("botRoutines \(gatewayId) \(profile)")
        return RoutineList(jobs: lock.withLock { storedRoutines["\(gatewayId)/\(profile)"] ?? [] }, scoped: routinesScoped ? profile : nil, pausedLegacy: [])
    }
    func botRoutineAction(gatewayId: String, profile: String, jobId: String, action: RoutineAction) async throws -> RoutineJob? {
        try record("botRoutineAction \(gatewayId) \(profile) \(jobId) \(action)")
        return lock.withLock {
            let key = "\(gatewayId)/\(profile)"
            guard let at = storedRoutines[key]?.firstIndex(where: { $0.jobId == jobId }) else { return nil }
            switch action {
            case .remove: storedRoutines[key]?.remove(at: at); return nil
            case .pause: storedRoutines[key]?[at].enabled = false; storedRoutines[key]?[at].state = "paused"
            case .resume: storedRoutines[key]?[at].enabled = true; storedRoutines[key]?[at].state = "scheduled"
            }
            return storedRoutines[key]?[at]
        }
    }
    func botRuntimeProblem(gatewayId: String, profile: String) async -> String? {
        try? record("botRuntimeProblem \(gatewayId) \(profile)")
        return runtimeProblems["\(gatewayId)/\(profile)"]
    }
    /// Answer `openBotChat` only after this long (a slow find-or-create).
    var openBotChatDelay: Duration?
    @TestLocked var openBotChatGate: (@Sendable () async throws -> Void)?
    /// The same for a background open (`create: false`, the reclaim path) only.
    var backgroundOpenDelay: Duration?

    func openBotChat(gatewayId: String, profile: String, canonicalSessionId: String?, create: Bool) async throws -> BotChatOpen? {
        try record("openBotChat \(gatewayId) \(profile) pointer=\(canonicalSessionId ?? "-") create=\(create)")
        if let openBotChatGate { try await openBotChatGate() }
        if let openBotChatDelay { try? await Task.sleep(for: openBotChatDelay) }
        if !create, let backgroundOpenDelay { try? await Task.sleep(for: backgroundOpenDelay) }
        if let existing = lock.withLock({ botChats["\(gatewayId)/\(profile)"] }) {
            return BotChatOpen(sessionId: existing, registryId: existing, created: false, titled: true, adopted: false, snapshot: nil, messageCount: 3)
        }
        guard create else { return nil }
        let sid = "botchat-\(profile)"
        lock.withLock { botChats["\(gatewayId)/\(profile)"] = sid }
        var snapshot = Self.snapshot(sid, profile: profile)
        snapshot.openPrompts = openPrompts
        return BotChatOpen(sessionId: sid, registryId: sid, created: true, titled: !botChatUntitled, adopted: false,
                           snapshot: snapshot, messageCount: 0)
    }
    func sidebar(gatewayId: String, limitPerProfile: UInt32) async throws -> [ProfileSessions] {
        try record("sidebar \(gatewayId)")
        if let gate = sidebarGate { await gate() }
        return sidebarRows[gatewayId] ?? [ProfileSessions(profile: Self.profile("default"), sessions: [], error: nil)]
    }
    func createSession(gatewayId: String, profile: String?, options: CreateSessionOptions) async throws -> SessionSnapshot {
        try record("createSession \(gatewayId) \(profile ?? "-") cwd=\(options.cwd ?? "-")")
        if let gate = createSessionGate { await gate() }
        return Self.snapshot("created-1", profile: profile ?? "default")
    }
    func resumeSession(gatewayId: String, sessionId: String, profile: String?, includeMessages: Bool) async throws -> SessionSnapshot {
        try record("resumeSession \(gatewayId) \(sessionId)")
        if let gate = resumeSessionGate { await gate() }
        if let resumeFailure { throw resumeFailure }
        let text = resumeText
        if let resumeDelay { try? await Task.sleep(for: resumeDelay) }
        let rows = resumeEmpty ? [] : [TranscriptMessage(role: "user", text: text, reasoning: nil, toolName: nil, toolCallId: nil,
                                                         toolArgs: nil, timestamp: nil, rowId: 41, displayKind: nil)]
        var snapshot = Self.snapshot(sessionId, profile: profile ?? "default", messages: rows)
        snapshot.openPrompts = openPrompts
        snapshot.info = resumeInfo
        snapshot.pending = resumePending
        snapshot.running = resumePending.contains { $0.status == "started" }
        return snapshot
    }
    func closeSession(gatewayId: String, sessionId: String) async throws {
        if let closeDelay { try? await Task.sleep(for: closeDelay) }
        try record("closeSession \(gatewayId) \(sessionId)")
    }
    func sessionTranscript(gatewayId: String, sessionId: String, profile: String?, cursor: String?, limit: UInt32) async throws -> TranscriptPage {
        try record("sessionTranscript \(sessionId)"); return TranscriptPage(messages: [], nextCursor: nil)
    }
    func restSessionMessages(gatewayId: String, sessionId: String, profile: String?, limit: UInt32, offset: UInt32) async throws -> TranscriptPage {
        try record("restSessionMessages \(sessionId)"); return TranscriptPage(messages: [], nextCursor: nil)
    }
    func httpGetJson(gatewayId: String, path: String, profile: String?) async throws -> String { try record("httpGetJson \(path)"); return "{}" }

    // MARK: Prompts & controls

    func submitPrompt(gatewayId: String, sessionId: String, profile: String?, text: String, attachments: [PromptAttachment]) async throws -> SubmitReceipt {
        try record("submitPrompt \(sessionId) \(text)")
        lastPromptAttachmentCount = attachments.count
        if let gate = submitPromptGate { await gate() }
        return SubmitReceipt(admissionId: "a1", status: "started", submissionId: "sub", executionGeneration: 2)
    }
    func interrupt(gatewayId: String, sessionId: String, profile: String?) async throws { try record("interrupt \(gatewayId) \(sessionId)") }
    func steer(gatewayId: String, sessionId: String, profile: String?, text: String) async throws -> String { try record("steer \(sessionId)"); return "queued" }
    func cancelQueued(gatewayId: String, sessionId: String, profile: String?, admissionId: String) async throws { try record("cancelQueued") }
    func replaceQueued(gatewayId: String, sessionId: String, profile: String?, admissionId: String, text: String) async throws { try record("replaceQueued") }
    func steerQueued(gatewayId: String, sessionId: String, profile: String?, admissionId: String) async throws { try record("steerQueued") }
    @TestLocked var respondApprovalGate: (@Sendable () async -> Void)?
    @TestLocked var respondClarifyGate: (@Sendable () async -> Void)?
    @TestLocked var lockClarifyAnswerGate: (@Sendable () async -> Void)?
    @TestLocked var displayedApprovalGeneration: Int64?
    func respondApproval(gatewayId: String, sessionId: String, promptId: String, choice: String, executionGeneration: Int64?) async throws -> String {
        answeredPromptId = promptId
        displayedApprovalGeneration = executionGeneration
        try record("respondApproval")
        if let gate = respondApprovalGate { await gate() }
        return "resolved"
    }
    func respondClarify(gatewayId: String, sessionId: String, requestId: String, answers: [String: String]?) async throws {
        try record("respondClarify")
        if let gate = respondClarifyGate { await gate() }
    }
    func lockClarifyAnswer(gatewayId: String, requestId: String, questionId: String, answer: String) async throws {
        try record("lockClarifyAnswer")
        if let gate = lockClarifyAnswerGate { await gate() }
    }
    func respondSudo(gatewayId: String, requestId: String, password: String) async throws { try record("respondSudo \(requestId) \(password)") }
    func respondSecret(gatewayId: String, requestId: String, value: String) async throws { try record("respondSecret \(requestId) \(value)") }
    func promptBtw(gatewayId: String, sessionId: String, profile: String?, text: String) async throws -> String {
        try record("promptBtw \(sessionId) \(text)"); return "btw_1"
    }
    func promptBackground(gatewayId: String, sessionId: String, profile: String?, text: String) async throws -> String {
        try record("promptBackground \(sessionId) \(text)"); return "bg_1"
    }
    func setApprovalMode(gatewayId: String, sessionId: String?, profile: String?, mode: String) async throws {
        $settingSessions.withLock { $0.append(sessionId ?? "-") }
        try record("setApprovalMode \(mode)")
    }

    // MARK: Model & composer

    func modelOptions(gatewayId: String, sessionId: String?, profile: String?) async throws -> ModelOptions {
        try record("modelOptions"); return ModelOptions(model: nil, provider: nil, providers: [])
    }
    func setModel(gatewayId: String, sessionId: String, profile: String?, model: String, provider: String?, confirmed: Bool) async throws -> MutationOutcome {
        $settingSessions.withLock { $0.append(sessionId) }
        try record("setModel \(model)")
        if let setModelGate { await setModelGate() }
        if !confirmed, guardedModels.contains(model) {
            return MutationOutcome(status: "confirmation_required", confirmMessage: "Switch to \(model)? It costs more.", revision: 2)
        }
        return MutationOutcome(status: "applied", confirmMessage: nil, revision: 2)
    }
    func setReasoning(gatewayId: String, sessionId: String, profile: String?, effort: String) async throws -> MutationOutcome {
        $settingSessions.withLock { $0.append(sessionId) }
        try record("setReasoning \(effort)"); return MutationOutcome(status: "applied", confirmMessage: nil, revision: 2)
    }
    func setFast(gatewayId: String, sessionId: String, profile: String?, enabled: Bool) async throws {
        $settingSessions.withLock { $0.append(sessionId) }
        try record("setFast")
    }
    func sessionShowReasoning(gatewayId: String, sessionId: String, profile: String?) async throws -> Bool {
        try record("sessionShowReasoning"); return true
    }
    func setSessionShowReasoning(gatewayId: String, sessionId: String, profile: String?, shown: Bool) async throws -> Bool {
        try record("setSessionShowReasoning \(shown)"); return shown
    }
    func commandsCatalog(gatewayId: String, sessionId: String?, profile: String?) async throws -> [CommandEntry] { try record("commandsCatalog \(gatewayId)"); return [] }
    func completeSlash(gatewayId: String, sessionId: String?, profile: String?, text: String) async throws -> CompletionResult {
        try record("completeSlash"); return CompletionResult(items: [], replaceFrom: nil)
    }
    func completePath(gatewayId: String, sessionId: String?, profile: String?, word: String) async throws -> CompletionResult {
        try record("completePath"); return CompletionResult(items: [], replaceFrom: nil)
    }
    func slashExec(gatewayId: String, sessionId: String, profile: String?, command: String) async throws -> SlashOutcome {
        try record("slashExec \(command)")
        if let gate = slashExecGate { await gate() }
        return slashOutcome
    }
    func topicNames(gatewayId: String, profile: String?) async throws -> [TopicName] {
        try record("topicNames \(gatewayId) \(profile ?? "-")")
        return storedTopicNames[gatewayId] ?? []
    }
    func setTopicName(gatewayId: String, profile: String?, chatId: String, threadId: String, name: String) async throws -> [TopicName] {
        try record("setTopicName \(gatewayId) \(chatId) \(threadId) \(name)")
        var names = (storedTopicNames[gatewayId] ?? []).filter { !($0.chatId == chatId && $0.threadId == threadId) }
        if !name.trimmingCharacters(in: .whitespaces).isEmpty {
            names.append(TopicName(chatId: chatId, threadId: threadId, name: name))
        }
        storedTopicNames[gatewayId] = names
        return names
    }
    func attachImage(gatewayId: String, sessionId: String, profile: String?, contentBase64: String, filename: String) async throws -> AttachmentResult {
        try record("attachImage")
        $attachedImages.withLock { $0.append((filename, contentBase64)) }
        return AttachmentResult(attachments: [], refText: nil, name: filename, message: nil)
    }
    func attachFile(gatewayId: String, sessionId: String, profile: String?, name: String, dataUrl: String) async throws -> AttachmentResult {
        try record("attachFile")
        if let gate = attachFileGate { await gate() }
        return AttachmentResult(attachments: [], refText: nil, name: name, message: nil)
    }

    // MARK: Session management

    func renameSession(gatewayId: String, sessionId: String, profile: String?, title: String) async throws -> SessionEditOutcome {
        try record("renameSession \(sessionId) \(title)")
        return SessionEditOutcome(sessionId: sessionId, revision: 2, title: title, archived: nil, deletedIds: [], alreadyAbsent: false)
    }
    func setSessionArchived(gatewayId: String, sessionId: String, profile: String?, archived: Bool) async throws -> SessionEditOutcome {
        try record("setSessionArchived \(sessionId) \(archived)")
        return SessionEditOutcome(sessionId: sessionId, revision: 2, title: nil, archived: archived, deletedIds: [], alreadyAbsent: false)
    }
    func setSessionPinned(gatewayId: String, sessionId: String, profile: String?, pinned: Bool) async throws -> SessionEditOutcome {
        try record("setSessionPinned \(sessionId) \(pinned)")
        return SessionEditOutcome(sessionId: sessionId, revision: 2, title: nil, archived: nil, deletedIds: [], alreadyAbsent: false)
    }
    func setSessionUnread(gatewayId: String, sessionId: String, profile: String?, unread: Bool) async throws -> SessionEditOutcome {
        try record("setSessionUnread \(sessionId) \(unread)")
        return SessionEditOutcome(sessionId: sessionId, revision: 2, title: nil, archived: nil, deletedIds: [], alreadyAbsent: false)
    }
    func archivedSessions(gatewayId: String, profile: String) async throws -> [SessionSummary] {
        try record("archivedSessions \(gatewayId) \(profile)")
        return archivedRows[ProfileScope(gatewayId: gatewayId, profile: profile)] ?? []
    }
    func exportSession(gatewayId: String, sessionId: String, profile: String?, title: String?) async throws -> SessionExport {
        try record("exportSession \(sessionId) \(title ?? "-")")
        return SessionExport(filename: "\(title ?? "session")-\(sessionId).json", json: "{\"session_id\": \"\(sessionId)\"}")
    }
    func deleteSession(gatewayId: String, sessionId: String, profile: String?) async throws -> SessionEditOutcome {
        try record("deleteSession \(sessionId)")
        return SessionEditOutcome(sessionId: sessionId, revision: nil, title: nil, archived: nil, deletedIds: [sessionId], alreadyAbsent: deleteAbsent)
    }
    func branchSession(gatewayId: String, sessionId: String, profile: String?, throughMessageId: Int64?, title: String?) async throws -> BranchOutcome {
        try record("branchSession \(sessionId) through=\(throughMessageId.map(String.init) ?? "-")")
        if let gate = branchSessionGate { await gate() }
        return BranchOutcome(parentSessionId: sessionId, sessionId: branched, title: "Branch", copiedMessages: 2)
    }
    func compressSession(gatewayId: String, sessionId: String, profile: String?, focus: String?) async throws -> CompressOutcome {
        try record("compressSession \(sessionId) focus=\(focus ?? "-")")
        return CompressOutcome(sessionId: sessionId, targetSessionId: sessionId, status: "compressed", messageCount: 4, lines: [])
    }
    func rewindSession(gatewayId: String, sessionId: String, profile: String?, targetMessageId: Int64) async throws -> RewindOutcome {
        try record("rewindSession \(sessionId) \(targetMessageId)"); return rewound
    }
    func undoTurns(gatewayId: String, sessionId: String, profile: String?, turns: UInt32) async throws -> RewindOutcome {
        try record("undoTurns \(sessionId) \(turns)"); return rewound
    }
    func moveSessionToFolder(gatewayId: String, sessionId: String, profile: String?, cwd: String) async throws -> String {
        try record("moveSessionToFolder \(sessionId) \(cwd)"); return cwd
    }
    func searchSessions(gatewayId: String, profile: String?, query: String, limit: UInt32) async throws -> [SessionSearchHit] {
        try record("searchSessions \(gatewayId) \(profile ?? "-") \(query)")
        if let failure = lock.withLock({ searchFailures[gatewayId] }) { throw failure }
        return (searchHits["\(gatewayId)/\(profile ?? "default")"] ?? []).filter { _ in !query.isEmpty }
    }

    // MARK: Context, usage, projects

    func contextBreakdown(gatewayId: String, sessionId: String, profile: String?) async throws -> ContextBreakdown {
        try record("contextBreakdown \(sessionId)"); return breakdown
    }
    func usageBars(gatewayId: String, profile: String?) async throws -> UsageBars {
        try record("usageBars \(profile ?? "-")")
        return UsageBars(available: false, status: nil, planName: nil, renewsDisplay: nil, totalSpendableDisplay: nil, planBar: nil, topupBar: nil)
    }
    func projectTree(gatewayId: String, profile: String?) async throws -> ProjectTree {
        try record("projectTree \(gatewayId) \(profile ?? "-")")
        return projectTrees["\(gatewayId)/\(profile ?? "default")"] ?? ProjectTree(projects: [], activeId: nil)
    }
    func projectSessions(gatewayId: String, profile: String?, projectId: String, cursor: String?, limit: UInt32?) async throws -> ProjectSessionsRead {
        try record("projectSessions \(projectId) \(cursor ?? "-") \(limit.map { String($0) } ?? "-")")
        let gate = $projectSessionsGates.withLock { gates in gates.isEmpty ? nil : gates.removeFirst() }
        let answer: ProjectSessionsRead
        if let rows = projectChats["\(gatewayId)/\(profile ?? "default")/\(projectId)"] {
            if let cursor, refusedCursors.contains(cursor) {
                answer = .cursorRefused
            } else {
                let from = cursor.flatMap { Int($0) } ?? 0
                let page = Array(rows.dropFirst(from).prefix(Int(limit ?? projectPageSize)))
                let next = from + page.count
                answer = .page(page: ProjectSessionsPage(sessions: page, nextCursor: next < rows.count ? String(next) : nil, hasMore: next < rows.count))
            }
        } else {
            answer = .unsupported
        }
        if let gate { await gate.wait() }
        return answer
    }
    func createProject(gatewayId: String, profile: String?, name: String, folder: String?, makeActive: Bool) async throws -> ProjectInfo? {
        try record("createProject \(name) \(folder ?? "-") active=\(makeActive)")
        let made = ProjectInfo(id: "p-new", name: name, primaryPath: folder, archived: false, folders: folder.map { [$0] } ?? [])
        lock.withLock { storedProjects[profile ?? "default", default: []].append(made) }
        return made
    }
    func renameProject(gatewayId: String, profile: String?, projectId: String, name: String) async throws -> ProjectInfo? {
        try record("renameProject \(projectId) \(name)")
        return ProjectInfo(id: projectId, name: name, primaryPath: nil, archived: false, folders: [])
    }
    func addProjectFolder(gatewayId: String, profile: String?, projectId: String, path: String, primary: Bool) async throws -> ProjectInfo? {
        try record("addProjectFolder \(projectId) \(path)"); return nil
    }
    func deleteProject(gatewayId: String, profile: String?, projectId: String) async throws { try record("deleteProject \(projectId)") }
    var discovered: [DiscoveredRepo] = []
    var discoverReposGate: (@Sendable () async -> Void)?
    func discoverRepos(gatewayId: String, profile: String?, scan: Bool) async throws -> RepoDiscovery {
        try record("discoverRepos \(profile ?? "-") \(scan)")
        if let gate = lock.withLock({ discoverReposGate }) {
            await gate()
        }
        return RepoDiscovery(repos: lock.withLock { discovered }, scanEnabled: true)
    }
    func listProjects(gatewayId: String, profile: String?) async throws -> [ProjectInfo] {
        try record("listProjects \(gatewayId) \(profile ?? "-")")
        return lock.withLock { storedProjects[profile ?? "default"] ?? [] }
    }
    /// The project after an edit: `mutate` applied to the stored row.
    /// Puts chats in the stored project `id` on `gatewayId`, its folders `folders` (the primary
    /// first), taking them out of the tree's other nodes: the workspace's Files and Changes show only
    /// a stored project's folders.
    func putInProject(_ sessionIds: [String], folders: [String] = ["/srv/app"], id: String = "app", name: String? = nil,
                      gatewayId: String = "g1", profile: String = "default") {
        let node = ProjectNode(id: id, label: name ?? id, path: folders.first, color: nil, icon: nil, isAuto: false,
                               isNoProject: false, sessionCount: UInt32(sessionIds.count), lastActive: nil, sessionIds: sessionIds)
        placeInTree(node, gatewayId: gatewayId, profile: profile)
        lock.withLock {
            var stored = storedProjects[profile] ?? []
            stored.removeAll { $0.id == id }
            stored.append(ProjectInfo(id: id, name: name ?? id, primaryPath: folders.first, archived: false, folders: folders))
            storedProjects[profile] = stored
        }
    }

    /// Lists chats under the tree's "No project" on `gatewayId`.
    func putOutsideProjects(_ sessionIds: [String], gatewayId: String = "g1", profile: String = "default") {
        let node = ProjectNode(id: "none", label: "No project", path: nil, color: nil, icon: nil, isAuto: false,
                               isNoProject: true, sessionCount: UInt32(sessionIds.count), lastActive: nil, sessionIds: sessionIds)
        placeInTree(node, gatewayId: gatewayId, profile: profile)
    }

    private func placeInTree(_ node: ProjectNode, gatewayId: String, profile: String) {
        lock.withLock {
            let key = "\(gatewayId)/\(profile)"
            var tree = projectTrees[key] ?? ProjectTree(projects: [], activeId: nil)
            tree.projects = tree.projects.filter { $0.id != node.id }.map { other -> ProjectNode in
                var other = other
                other.sessionIds.removeAll { node.sessionIds.contains($0) }
                return other
            }
            tree.projects.append(node)
            projectTrees[key] = tree
        }
    }

    private func editStored(_ profile: String?, _ projectId: String, _ mutate: (inout ProjectInfo) -> Void) -> ProjectInfo? {
        lock.withLock {
            let key = profile ?? "default"
            guard let i = storedProjects[key]?.firstIndex(where: { $0.id == projectId }) else { return nil }
            mutate(&storedProjects[key]![i])
            return storedProjects[key]![i]
        }
    }
    func removeProjectFolder(gatewayId: String, profile: String?, projectId: String, path: String) async throws -> ProjectInfo? {
        try record("removeProjectFolder \(projectId) \(path)")
        return editStored(profile, projectId) { project in
            project.folders.removeAll { $0 == path }
            if project.primaryPath == path { project.primaryPath = project.folders.first }
        }
    }
    func setProjectPrimaryFolder(gatewayId: String, profile: String?, projectId: String, path: String) async throws -> ProjectInfo? {
        try record("setProjectPrimaryFolder \(projectId) \(path)")
        return editStored(profile, projectId) { $0.primaryPath = path }
    }
    func setProjectArchived(gatewayId: String, profile: String?, projectId: String, archived: Bool) async throws -> [ProjectInfo] {
        try record("setProjectArchived \(projectId) \(archived)")
        _ = editStored(profile, projectId) { $0.archived = archived }
        return lock.withLock { storedProjects[profile ?? "default"] ?? [] }
    }
    func setActiveProject(gatewayId: String, profile: String?, projectId: String?) async throws -> String? {
        try record("setActiveProject \(projectId ?? "-")"); return projectId
    }

    // MARK: Workspace (Phase 3)

    var defaultCwd = "/home/ana"
    /// gateway id → folder → entries (`fsList` answers `listingErrors` first).
    var folders: [String: [String: [FsEntry]]] = [:]
    var listingErrors: [String: String] = [:]
    var textFiles: [String: String] = [:]
    var binaryFiles: Set<String> = []
    var truncatedFiles: Set<String> = []
    var textByteSizes: [String: UInt64] = [:]
    var writtenFiles: [(path: String, content: String)] = []
    var images: [String: Data] = [:]
    var statStamps: [String: String] = [:]
    var previewFiles: [String: FsImage] = [:]
    var repoStatus: GitRepoStatus?
    var reviewFiles: [ReviewFile] = []
    var diffs: [String: String] = [:]
    var shipInfo = GitShipInfo(ghReady: true, pr: nil)
    var commitContext = GitCommitContext(diff: "diff --git a/a.txt b/a.txt", recent: "abc1234 init")
    var revParseSha = "deadbeef"
    var createdPrUrl = "https://github.com/nous/hermes/pull/42"
    var prListOutcome = GitPrListOutcome(ghReady: true, prs: [])
    var committedMessages: [(repo: String, message: String, push: Bool)] = []
    /// session id → its processes.
    @TestLocked var processes: [String: [GatewayProcess]] = [:]
    @TestLocked var rosters: [String: SubagentRoster] = [:]
    @TestLocked var globalAgentRoster: [String: [SubagentRosterSession]] = [:]
    var tails: [String: String] = [:]
    var steerStatus = "queued"
    var interruptFound = true
    var checkpoints: [String: RollbackListing] = [:]
    var restoreOutcome = RollbackRestoreOutcome(success: true, restoredTo: "abcdef12", reason: "before edit", error: nil, file: nil,
                                                restoredFiles: ["a.txt"], skippedUserEdits: [], skippedOversize: [], failedDeletes: [],
                                                historyRemoved: 1)
    var artifactScans: [String: ArtifactScan] = [:]

    // MARK: Batch 9 Slice 3 (Command Center & Session Import)

    struct Batch9OpsFakeStorage {
        var status: GatewayStatusSummary = GatewayStatusSummary(
            version: "1.9.0", releaseDate: "2026-11-12", activeSessions: 2, gatewayRunning: true,
            gatewayState: "running", gatewayPid: 4242, gatewayExitReason: nil,
            gatewayHealthUrl: "http://127.0.0.1:9119/health", gatewayHeartbeatStaleS: nil,
            gatewayUpdatedAt: "2026-11-14T00:00:00Z", sharedProfileWarning: false,
            gatewaySharedWith: ["default"],
            platforms: [GatewayPlatformStatus(name: "telegram", state: "connected", errorCode: nil, errorMessage: nil, updatedAt: "2026-11-14T00:00:00Z")],
            hermesHome: "/srv/hermes", configPath: "/srv/hermes/config.yaml", configVersion: 12, latestConfigVersion: 12
        )
        var systemStats: GatewaySystemStats = GatewaySystemStats(
            os: "Linux", osRelease: "6.8.0", osVersion: "#1", platform: "Linux-x86_64", arch: "x86_64",
            hostname: "hermes-box", pythonVersion: "3.12.7", pythonImpl: "CPython", hermesVersion: "1.9.0",
            cpuCount: 8, cpuPercent: 12.5, loadAvg: [0.3, 0.2, 0.1], uptimeSeconds: 7200, psutil: true,
            memory: SystemMemoryStats(total: 16_000_000_000, available: 8_000_000_000, used: 8_000_000_000, percent: 50.0),
            disk: SystemDiskStats(total: 100_000_000_000, used: 40_000_000_000, free: 60_000_000_000, percent: 40.0),
            process: SystemProcessStats(pid: 4242, rss: 200_000_000, createTime: 1_731_500_000, numThreads: 8)
        )
        var logsByFile: [String: [String]] = ["agent": ["INFO agent started", "ERROR upstream timeout"]]
        var analytics: GatewayAnalytics = GatewayAnalytics(
            periodDays: 30,
            totals: AnalyticsTotals(totalSessions: 4, totalApiCalls: 18, totalInput: 1000, totalOutput: 400, totalCacheRead: 200, totalReasoning: 50, estimatedCost: 1.25, actualCost: 1.18),
            byModel: [AnalyticsModelEntry(model: "claude-opus", sessions: 4, apiCalls: 18, inputTokens: 1000, outputTokens: 400, estimatedCost: 1.25)],
            daily: [],
            tools: [AnalyticsToolEntry(tool: "terminal", count: 9, percentage: 50.0)],
            skillsSummary: AnalyticsSkillsSummary(distinctSkillsUsed: 1, totalSkillActions: 2, totalSkillEdits: 0, totalSkillLoads: 2),
            topSkills: []
        )
        var foreignRows: [ForeignSessionRow] = [
            ForeignSessionRow(id: "claude:1", source: "claude", label: "Claude Code · repo-a", title: "Debug build", cwd: "/srv/repo-a", mtime: 1_731_500_100, turnCount: 4, excerpt: "Check cargo"),
            ForeignSessionRow(id: "codex:2", source: "codex", label: "Codex · repo-b", title: "Add tests", cwd: "/srv/repo-b", mtime: 1_731_500_050, turnCount: 2, excerpt: "Write XCTest"),
        ]
        var importedIds: [String: String] = [:]
    }
    var opsStorage = Batch9OpsFakeStorage()

    static func entry(_ path: String, dir: Bool = false) -> FsEntry {
        FsEntry(name: String(path.split(separator: "/").last ?? ""), path: path, isDirectory: dir)
    }

    static func process(_ id: String, running: Bool = true) -> GatewayProcess {
        GatewayProcess(processId: id, command: "npm run \(id)", status: running ? "running" : "exited", exitCode: running ? nil : 0,
                       startedEpoch: 1_700_000_000, exitedAt: nil, completionReason: nil, outputTail: "\(id) output")
    }

    static func subagent(_ id: String, status: String = "running", accepting: Bool = true) -> SubagentInfo {
        SubagentInfo(subagentId: id, parentId: nil, depth: 0, goal: "goal \(id)", delegationId: "d1", model: "m", startedAt: 1_700_000_000,
                     status: status, toolCount: 2, lastTool: "read_file", acceptingSteer: accepting, childSessionId: "child-\(id)")
    }

    func fsDefaultCwd(gatewayId: String, profile: String?) async throws -> DefaultCwd {
        try record("fsDefaultCwd \(gatewayId) \(profile ?? "-")"); return DefaultCwd(cwd: defaultCwd, branch: "main")
    }
    func fsList(gatewayId: String, profile: String?, root: String, path: String) async throws -> FsListing {
        try record("fsList \(gatewayId) \(profile ?? "-") \(root) \(path)")
        guard workspaceContains(root: root, path: path) else { throw HermesError.InvalidConfig(message: "outside") }
        if let code = lock.withLock({ listingErrors[path] }) { return FsListing(path: path, entries: [], error: code) }
        return FsListing(path: path, entries: lock.withLock { folders[gatewayId]?[path] ?? [] }, error: nil)
    }
    var readTextDelay: Duration?
    func fsReadText(gatewayId: String, profile: String?, sessionId: String?, root: String, path: String) async throws -> FsTextFile {
        try record("fsReadText \(gatewayId) \(root) \(path)")
        guard workspaceContains(root: root, path: path) else { throw HermesError.InvalidConfig(message: "outside") }
        if let delay = lock.withLock({ readTextDelay }) { try? await Task.sleep(for: delay) }
        let (text, isTruncated, isBinary, explicitByteSize) = lock.withLock {
            (textFiles[path], truncatedFiles.contains(path), binaryFiles.contains(path), textByteSizes[path])
        }
        guard let text else { throw HermesError.Rpc(code: 404, message: "File not found") }
        return FsTextFile(path: path, text: text, language: path.hasSuffix(".rs") ? "rust" : "text", mimeType: "text/plain",
                          byteSize: explicitByteSize ?? UInt64(text.utf8.count), truncated: isTruncated, binary: isBinary)
    }
    var writeOk = true
    func fsWriteText(gatewayId: String, profile: String?, sessionId: String?, root: String, path: String, content: String) async throws -> FsWriteOutcome {
        try record("fsWriteText \(gatewayId) \(root) \(path)")
        guard workspaceContains(root: root, path: path) else { throw HermesError.InvalidConfig(message: "outside") }
        let ok = lock.withLock { () -> Bool in
            guard writeOk else { return false }
            textFiles[path] = content
            writtenFiles.append((path: path, content: content))
            return true
        }
        return FsWriteOutcome(ok: ok, path: path, byteSize: UInt64(content.utf8.count))
    }
    func fsReadImage(gatewayId: String, profile: String?, sessionId: String?, root: String, path: String) async throws -> FsImage {
        try record("fsReadImage \(gatewayId) \(root) \(path)")
        guard let data = images[path] else { throw HermesError.Rpc(code: 404, message: "File not found") }
        return FsImage(path: path, mimeType: "image/png", data: data)
    }
    func fsStat(gatewayId: String, profile: String?, sessionId: String?, root: String, path: String) async throws -> FsStat {
        try record("fsStat \(gatewayId) \(root) \(path)")
        if noRestGateways.contains(gatewayId) {
            throw HermesError.Unavailable(message: "REST API access is required for this gateway.")
        }
        guard workspaceContains(root: root, path: path) else { throw HermesError.InvalidConfig(message: "outside") }
        if let customStamp = lock.withLock({ statStamps[path] }) {
            let size = lock.withLock { UInt64(previewFiles[path]?.data.count ?? images[path]?.count ?? textFiles[path]?.utf8.count ?? 0) }
            return FsStat(path: path, size: size, stamp: customStamp, mtimeMs: nil)
        }
        let size: UInt64
        if let preview = lock.withLock({ previewFiles[path] }) {
            size = UInt64(preview.data.count)
        } else if let text = lock.withLock({ textFiles[path] }) {
            size = UInt64(text.utf8.count)
        } else if let data = lock.withLock({ images[path] }) {
            size = UInt64(data.count)
        } else {
            throw HermesError.Rpc(code: 404, message: "File not found")
        }
        return FsStat(path: path, size: size, stamp: "fake:\(size)", mtimeMs: nil)
    }
    func fsReadFile(gatewayId: String, profile: String?, sessionId: String?, root: String, path: String) async throws -> FsImage {
        try record("fsReadFile \(gatewayId) \(root) \(path)")
        if noRestGateways.contains(gatewayId) {
            throw HermesError.Unavailable(message: "REST API access is required for this gateway.")
        }
        guard workspaceContains(root: root, path: path) else { throw HermesError.InvalidConfig(message: "outside") }
        if let preview = lock.withLock({ previewFiles[path] }) {
            return preview
        }
        if let data = lock.withLock({ images[path] }) {
            return FsImage(path: path, mimeType: "application/octet-stream", data: data)
        }
        if let text = lock.withLock({ textFiles[path] }) {
            return FsImage(path: path, mimeType: "text/plain", data: Data(text.utf8))
        }
        throw HermesError.Rpc(code: 404, message: "File not found")
    }
    func fsDownload(gatewayId: String, profile: String?, sessionId: String?, root: String, path: String, destination: String) async throws -> UInt64 {
        try record("fsDownload \(gatewayId) \(root) \(path)")
        guard let data = images[path] else { throw HermesError.Rpc(code: 404, message: "File not found") }
        try data.write(to: URL(fileURLWithPath: destination))
        return UInt64(data.count)
    }
    func cronJobs(gatewayId: String, profile: String) async throws -> [CronJob] {
        try record("cronJobs \(gatewayId) \(profile)")
        return storedCronJobs[gatewayId] ?? []
    }
    func cronJobAction(gatewayId: String, profile: String, jobId: String, action: CronJobAction) async throws -> CronJob? {
        try record("cronJobAction \(gatewayId) \(jobId) \(action)")
        // Run now answers when the run ends (`cron.py` `_trigger_cron_job_sync`).
        if action == .runNow, let delay = lock.withLock({ slice4Storage.runNowDelay }) {
            try? await Task.sleep(for: delay)
        }
        if let at = storedCronJobs[gatewayId]?.firstIndex(where: { $0.id == jobId }) {
            switch action {
            case .delete:
                storedCronJobs[gatewayId]?.remove(at: at)
                return nil
            case .pause: storedCronJobs[gatewayId]?[at].state = "paused"
            case .resume: storedCronJobs[gatewayId]?[at].state = "scheduled"
            case .runNow:
                storedCronJobs[gatewayId]?[at].lastRunAt = "2026-11-12T01:00:00+00:00"
                storedCronJobs[gatewayId]?[at].lastStatus = "ok"
            }
            return storedCronJobs[gatewayId]?[at]
        }
        return try lock.withLock {
            var list = ensureSlice4Jobs(gatewayId)
            guard let at = list.firstIndex(where: { $0.id == jobId }) else {
                throw HermesError.Rpc(code: 404, message: "Job not found")
            }
            switch action {
            case .delete:
                list.remove(at: at)
                slice4Storage.jobsByGateway[gatewayId] = list
                return nil
            case .pause:
                list[at].enabled = false
                list[at].state = "paused"
            case .resume:
                list[at].enabled = true
                list[at].state = "scheduled"
            case .runNow:
                list[at].lastRunAt = "2026-11-13T09:00:00+00:00"
                list[at].lastStatus = "ok"
            }
            slice4Storage.jobsByGateway[gatewayId] = list
            let j = list[at]
            return CronJob(
                id: j.id,
                title: j.title,
                titleBase: j.title,
                state: j.state,
                enabled: j.enabled,
                schedule: j.scheduleExpr,
                nextRunAt: j.nextRunAt,
                lastRunAt: j.lastRunAt,
                lastStatus: j.lastStatus,
                scriptOnly: j.noAgent,
                deliveries: []
            )
        }
    }
    func cronJobRuns(gatewayId: String, profile: String, jobId: String, limit: UInt32) async throws -> [CronRun] {
        try record("cronJobRuns \(gatewayId) \(profile) \(jobId) \(limit)")
        return Array((storedCronRuns[jobId] ?? []).prefix(Int(limit)))
    }
    /// The repository root `fsGitRoot` answers; unset, a folder with a `repoStatus` is its own root.
    var gitRoot: String?
    /// Answer `subagentTail` only after this long.
    var tailDelay: Duration?
    /// Answer `gitReviewDiff` only after this long (read when the call starts).
    var diffDelay: Duration?

    func fsGitRoot(gatewayId: String, profile: String?, path: String) async throws -> String? {
        try record("fsGitRoot \(path)"); return gitRoot ?? (repoStatus == nil ? nil : path)
    }
    // Kanban: defaults to a gateway without the plugin (`nil` / Unavailable)
    // so existing tests stay unaffected; KanbanTests configures boards, cards, tasks, and gates.
    @TestLocked var kanbanBoardsByGateway: [String: [KanbanBoardInfo]] = [:]
    @TestLocked var kanbanBoardByKey: [String: KanbanBoard] = [:]
    @TestLocked var kanbanTaskByKey: [String: KanbanTaskDetail] = [:]
    @TestLocked var kanbanBoardsFailure: [String: HermesError] = [:]
    @TestLocked var kanbanBoardFailure: [String: HermesError] = [:]
    @TestLocked var kanbanTaskFailure: [String: HermesError] = [:]
    @TestLocked var kanbanBoardsGates: [ReadGate] = []
    @TestLocked var kanbanBoardGates: [ReadGate] = []
    @TestLocked var kanbanTaskGates: [ReadGate] = []
    @TestLocked var kanbanWriteFailure: HermesError? = nil
    @TestLocked var kanbanWriteGates: [ReadGate] = []
    @TestLocked var kanbanCreateWarning: String? = nil
    @TestLocked var kanbanCreatedRequests: [(String?, KanbanCreateTask)] = []
    @TestLocked var kanbanSpecifyOutcome = KanbanAuxOutcome(ok: true, taskId: "", reason: nil, newTitle: "Specified", fanout: false, childIds: [])
    @TestLocked var kanbanDecomposeOutcome = KanbanAuxOutcome(ok: true, taskId: "", reason: nil, newTitle: "Refined", fanout: false, childIds: [])
    @TestLocked var kanbanDispatchOutcome = KanbanDispatchOutcome(spawned: 0, promoted: 0, reclaimed: 0, skippedLocked: false)
    @TestLocked var kanbanNeedsByGateway: [String: KanbanNeedsScan] = [:]
    @TestLocked var kanbanNeedsFailure: [String: HermesError] = [:]
    @TestLocked var kanbanNeedsGates: [ReadGate] = []
    @TestLocked var kanbanNeedsPriorBoards: [[String]] = []
    @TestLocked var kanbanReplyOutcome = KanbanReplyOutcome(commentPosted: true, resumed: true, message: nil)

    func kanbanBoards(gatewayId: String) async throws -> [KanbanBoardInfo]? {
        try record("kanbanBoards \(gatewayId)")
        if let gate = $kanbanBoardsGates.withLock({ $0.isEmpty ? nil : $0.removeFirst() }) {
            await gate.wait()
        }
        if let err = kanbanBoardsFailure[gatewayId] { throw err }
        return kanbanBoardsByGateway[gatewayId]
    }
    func kanbanBoard(gatewayId: String, board: String?, tenant: String?) async throws -> KanbanBoard? {
        try record("kanbanBoard \(gatewayId) \(board ?? "-")")
        if let gate = $kanbanBoardGates.withLock({ $0.isEmpty ? nil : $0.removeFirst() }) {
            await gate.wait()
        }
        if let err = kanbanBoardFailure[gatewayId] { throw err }
        guard kanbanBoardsByGateway[gatewayId] != nil else { return nil }
        let key = "\(gatewayId)/\(board ?? "-")"
        guard let result = kanbanBoardByKey[key] else {
            throw HermesError.Rpc(code: 404, message: "board '\(board ?? "")' does not exist")
        }
        return result
    }
    func kanbanTask(gatewayId: String, taskId: String, board: String?) async throws -> KanbanTaskDetail {
        try record("kanbanTask \(gatewayId) \(taskId) \(board ?? "-")")
        if let gate = $kanbanTaskGates.withLock({ $0.isEmpty ? nil : $0.removeFirst() }) {
            await gate.wait()
        }
        if let err = kanbanTaskFailure[gatewayId] { throw err }
        guard kanbanBoardsByGateway[gatewayId] != nil else {
            throw HermesError.Unavailable(message: "The gateway has no Kanban plugin.")
        }
        let scoped = "\(gatewayId)/\(board ?? "-")/\(taskId)"
        let unscoped = "\(gatewayId)/\(taskId)"
        guard let detail = kanbanTaskByKey[scoped] ?? kanbanTaskByKey[unscoped] else {
            throw HermesError.Rpc(code: 404, message: "task \(taskId) not found")
        }
        return detail
    }
    private func beforeKanbanWrite(gatewayId: String) async throws {
        if let gate = $kanbanWriteGates.withLock({ $0.isEmpty ? nil : $0.removeFirst() }) {
            await gate.wait()
        }
        if let err = kanbanWriteFailure { throw err }
        guard kanbanBoardsByGateway[gatewayId] != nil else {
            throw HermesError.Unavailable(message: "The gateway has no Kanban plugin.")
        }
    }
    private func mutateKanbanTask(gatewayId: String, board: String?, taskId: String, _ change: (inout KanbanTaskDetail) -> Void) {
        let scoped = "\(gatewayId)/\(board ?? "-")/\(taskId)"
        let unscoped = "\(gatewayId)/\(taskId)"
        $kanbanTaskByKey.withLock { map in
            if var d = map[scoped] { change(&d); map[scoped] = d }
            else if var d = map[unscoped] { change(&d); map[unscoped] = d }
        }
    }
    func kanbanCreateTask(gatewayId: String, board: String?, task: KanbanCreateTask) async throws -> KanbanCreatedTask {
        try record("kanbanCreateTask \(gatewayId) \(board ?? "-")")
        $kanbanCreatedRequests.withLock { $0.append((board, task)) }
        try await beforeKanbanWrite(gatewayId: gatewayId)
        return KanbanCreatedTask(taskId: "t_created", status: task.triage ? "triage" : "ready", warning: kanbanCreateWarning)
    }
    func kanbanAddComment(gatewayId: String, taskId: String, board: String?, body: String) async throws {
        try record("kanbanAddComment \(gatewayId) \(taskId) \(board ?? "-")")
        try await beforeKanbanWrite(gatewayId: gatewayId)
        mutateKanbanTask(gatewayId: gatewayId, board: board, taskId: taskId) { d in
            d.comments.append(KanbanComment(id: Int64(d.comments.count + 1), author: "dashboard", body: body, createdAt: 2_000))
        }
    }
    func kanbanUnblockTask(gatewayId: String, taskId: String, board: String?) async throws {
        try record("kanbanUnblockTask \(gatewayId) \(taskId) \(board ?? "-")")
        try await beforeKanbanWrite(gatewayId: gatewayId)
        mutateKanbanTask(gatewayId: gatewayId, board: board, taskId: taskId) { $0.task.status = "ready" }
    }
    func kanbanReassignTask(gatewayId: String, taskId: String, board: String?, assignee: String?, reclaimFirst: Bool) async throws {
        try record("kanbanReassignTask \(gatewayId) \(taskId) \(board ?? "-") \(assignee ?? "-") \(reclaimFirst)")
        try await beforeKanbanWrite(gatewayId: gatewayId)
        mutateKanbanTask(gatewayId: gatewayId, board: board, taskId: taskId) { d in
            d.task.assignee = assignee
            if reclaimFirst, d.task.status == "running" { d.task.status = "ready" }
        }
    }
    func kanbanReclaimTask(gatewayId: String, taskId: String, board: String?) async throws {
        try record("kanbanReclaimTask \(gatewayId) \(taskId) \(board ?? "-")")
        try await beforeKanbanWrite(gatewayId: gatewayId)
        mutateKanbanTask(gatewayId: gatewayId, board: board, taskId: taskId) { $0.task.status = "ready" }
    }
    func kanbanSpecifyTask(gatewayId: String, taskId: String, board: String?) async throws -> KanbanAuxOutcome {
        try record("kanbanSpecifyTask \(gatewayId) \(taskId) \(board ?? "-")")
        try await beforeKanbanWrite(gatewayId: gatewayId)
        var out = kanbanSpecifyOutcome
        out.taskId = taskId
        return out
    }
    func kanbanDecomposeTask(gatewayId: String, taskId: String, board: String?) async throws -> KanbanAuxOutcome {
        try record("kanbanDecomposeTask \(gatewayId) \(taskId) \(board ?? "-")")
        try await beforeKanbanWrite(gatewayId: gatewayId)
        var out = kanbanDecomposeOutcome
        out.taskId = taskId
        return out
    }
    func kanbanDispatch(gatewayId: String, board: String?) async throws -> KanbanDispatchOutcome {
        try record("kanbanDispatch \(gatewayId) \(board ?? "-")")
        try await beforeKanbanWrite(gatewayId: gatewayId)
        return kanbanDispatchOutcome
    }
    func kanbanDeleteTask(gatewayId: String, taskId: String, board: String?) async throws {
        try record("kanbanDeleteTask \(gatewayId) \(taskId) \(board ?? "-")")
        try await beforeKanbanWrite(gatewayId: gatewayId)
        let scoped = "\(gatewayId)/\(board ?? "-")/\(taskId)"
        let unscoped = "\(gatewayId)/\(taskId)"
        $kanbanTaskByKey.withLock {
            $0.removeValue(forKey: scoped)
            $0.removeValue(forKey: unscoped)
        }
    }
    func kanbanNeedsYou(gatewayId: String, priorBoards: [String]) async throws -> KanbanNeedsScan? {
        try record("kanbanNeedsYou \(gatewayId)")
        $kanbanNeedsPriorBoards.withLock { $0.append(priorBoards) }
        if let gate = $kanbanNeedsGates.withLock({ $0.isEmpty ? nil : $0.removeFirst() }) {
            await gate.wait()
        }
        if let err = kanbanNeedsFailure[gatewayId] { throw err }
        guard kanbanBoardsByGateway[gatewayId] != nil else { return nil }
        return kanbanNeedsByGateway[gatewayId] ?? KanbanNeedsScan(items: [], failedBoards: [])
    }
    func kanbanApproveTask(gatewayId: String, taskId: String, board: String?) async throws {
        try record("kanbanApproveTask \(gatewayId) \(taskId) \(board ?? "-")")
        try await beforeKanbanWrite(gatewayId: gatewayId)
        mutateKanbanTask(gatewayId: gatewayId, board: board, taskId: taskId) { $0.task.status = "done" }
    }
    func kanbanReplyAndResume(gatewayId: String, taskId: String, board: String?, body: String) async throws -> KanbanReplyOutcome {
        try record("kanbanReplyAndResume \(gatewayId) \(taskId) \(board ?? "-")")
        try await beforeKanbanWrite(gatewayId: gatewayId)
        let out = kanbanReplyOutcome
        mutateKanbanTask(gatewayId: gatewayId, board: board, taskId: taskId) { d in
            if out.commentPosted { d.comments.append(KanbanComment(id: Int64(d.comments.count + 1), author: "dashboard", body: body, createdAt: 2_000)) }
            if out.resumed { d.task.status = "ready" }
        }
        return out
    }
    func kanbanRequestChanges(gatewayId: String, taskId: String, board: String?, body: String) async throws -> KanbanReplyOutcome {
        try record("kanbanRequestChanges \(gatewayId) \(taskId) \(board ?? "-")")
        try await beforeKanbanWrite(gatewayId: gatewayId)
        let out = kanbanReplyOutcome
        mutateKanbanTask(gatewayId: gatewayId, board: board, taskId: taskId) { d in
            if out.commentPosted { d.comments.append(KanbanComment(id: Int64(d.comments.count + 1), author: "dashboard", body: body, createdAt: 2_000)) }
            if out.resumed { d.task.status = "ready" }
        }
        return out
    }
    func gitStatus(gatewayId: String, profile: String?, repo: String) async throws -> GitRepoStatus? {
        try record("gitStatus \(gatewayId) \(repo)"); return repoStatus
    }
    func gitReviewList(gatewayId: String, profile: String?, repo: String, scope: String) async throws -> ReviewList {
        try record("gitReviewList \(repo) \(scope)"); return ReviewList(files: reviewFiles, base: scope == "branch" ? "abc" : nil)
    }
    var stagedDiffs: [String: String] = [:]
    func gitReviewDiff(gatewayId: String, profile: String?, repo: String, file: String, scope: String, staged: Bool) async throws -> String {
        try record("gitReviewDiff \(file) staged=\(staged)")
        let text = lock.withLock { staged ? (stagedDiffs[file] ?? diffs[file] ?? "") : (diffs[file] ?? "") }
        if let diffDelay { try? await Task.sleep(for: diffDelay) }
        return text
    }
    func gitStage(gatewayId: String, profile: String?, repo: String, file: String?) async throws { try record("gitStage \(repo) \(file ?? "*")") }
    func gitUnstage(gatewayId: String, profile: String?, repo: String, file: String?) async throws { try record("gitUnstage \(repo) \(file ?? "*")") }
    func gitRevert(gatewayId: String, profile: String?, repo: String, file: String?) async throws { try record("gitRevert \(repo) \(file ?? "*")") }
    func gitShipInfo(gatewayId: String, profile: String?, repo: String) async throws -> GitShipInfo {
        try record("gitShipInfo \(repo)"); return lock.withLock { shipInfo }
    }
    func gitCommitContext(gatewayId: String, profile: String?, repo: String) async throws -> GitCommitContext {
        try record("gitCommitContext \(repo)"); return lock.withLock { commitContext }
    }
    func gitRevParse(gatewayId: String, profile: String?, repo: String, gitRef: String?) async throws -> String {
        try record("gitRevParse \(repo) \(gitRef ?? "HEAD")"); return lock.withLock { revParseSha }
    }
    func gitCommit(gatewayId: String, profile: String?, repo: String, message: String, push: Bool) async throws {
        try record("gitCommit \(repo) push=\(push)")
        lock.withLock { committedMessages.append((repo: repo, message: message, push: push)) }
    }
    func gitPush(gatewayId: String, profile: String?, repo: String) async throws {
        try record("gitPush \(repo)")
    }
    func gitCreatePr(gatewayId: String, profile: String?, repo: String) async throws -> String {
        try record("gitCreatePr \(repo)"); return lock.withLock { createdPrUrl }
    }
    func gitPrList(gatewayId: String, profile: String?, repo: String, branches: [String], numbers: [UInt32]) async throws -> GitPrListOutcome {
        try record("gitPrList \(repo)"); return lock.withLock { prListOutcome }
    }

    func processList(gatewayId: String, sessionId: String, profile: String?) async throws -> [GatewayProcess] {
        try record("processList \(gatewayId) \(sessionId)"); return lock.withLock { processes[sessionId] ?? [] }
    }
    func processKill(gatewayId: String, sessionId: String, profile: String?, processId: String) async throws -> ProcessKillOutcome {
        try record("processKill \(sessionId) \(processId)")
        lock.withLock { processes[sessionId]?.removeAll { $0.processId == processId } }
        return ProcessKillOutcome(status: "killed", exitCode: -15, error: nil)
    }
    func processStopAll(gatewayId: String, sessionId: String, profile: String?) async throws -> ProcessStopOutcome {
        try record("processStopAll \(sessionId)")
        let killed = lock.withLock { () -> Int in
            let n = processes[sessionId]?.filter { $0.status == "running" }.count ?? 0
            processes[sessionId] = []
            return n
        }
        return ProcessStopOutcome(killed: UInt32(killed), delegations: 1)
    }
    func subagentList(gatewayId: String, sessionId: String, profile: String?) async throws -> SubagentRoster {
        try record("subagentList \(sessionId)"); return lock.withLock { rosters[sessionId] ?? SubagentRoster(subagents: [], delegations: []) }
    }
    func subagentGlobalRoster(gatewayId: String, profile: String?) async throws -> [SubagentRosterSession] {
        try record("subagentGlobalRoster \(gatewayId) \(profile ?? "-")")
        return lock.withLock { globalAgentRoster[gatewayId] ?? [] }
    }
    func subagentTail(gatewayId: String, sessionId: String, profile: String?, subagentId: String) async throws -> SubagentTail {
        try record("subagentTail \(subagentId)")
        if let tailDelay { try? await Task.sleep(for: tailDelay) }
        let text = tails[subagentId]
        return SubagentTail(subagentId: subagentId, available: text != nil, text: text ?? "", truncated: false)
    }
    func subagentInterrupt(gatewayId: String, sessionId: String, profile: String?, subagentId: String) async throws -> Bool {
        try record("subagentInterrupt \(subagentId)"); return interruptFound
    }
    func subagentSteer(gatewayId: String, sessionId: String, profile: String?, subagentId: String, text: String) async throws -> String {
        try record("subagentSteer \(subagentId) \(text)"); return steerStatus
    }
    func rollbackList(gatewayId: String, sessionId: String, profile: String?) async throws -> RollbackListing {
        try record("rollbackList \(sessionId)"); return checkpoints[sessionId] ?? RollbackListing(enabled: false, checkpoints: [])
    }
    func rollbackDiff(gatewayId: String, sessionId: String, profile: String?, hash: String) async throws -> RollbackDiff {
        try record("rollbackDiff \(hash)")
        return RollbackDiff(stat: " a.txt | 2 +-", diff: "diff --git a/a.txt b/a.txt\n@@ -1 +1 @@\n-old\n+new\n")
    }
    func rollbackRestore(gatewayId: String, sessionId: String, profile: String?, hash: String, filePath: String?, all: Bool) async throws -> RollbackRestoreOutcome {
        try record("rollbackRestore \(sessionId) \(hash) file=\(filePath ?? "-") all=\(all)")
        var outcome = restoreOutcome
        if filePath != nil { outcome.historyRemoved = nil; outcome.file = filePath }
        return outcome
    }
    func rollbackSessionDiff(gatewayId: String, sessionId: String, profile: String?) async throws -> SessionDiff {
        try record("rollbackSessionDiff \(sessionId)")
        return SessionDiff(enabled: true, success: true, stat: "", diff: "", diffLines: 0, empty: true, error: nil)
    }
    // MARK: Capabilities (Batch 6)

    /// "gateway/profile" → its skills, toolsets, MCP servers, plugins, connectors.
    var capSkills: [String: [SkillRow]] = [:]
    var capToolsets: [String: [ToolsetRow]] = [:]
    var capMcp: [String: [McpServer]] = [:]
    var capPlugins: [String: [BackendPlugin]] = [:]
    var capConnectors: [String: ConnectorList] = [:]
    var capAccounts: [String: [ConnectorAccount]] = [:]
    var terminal = TerminalBackends(active: "local", backends: [
        TerminalBackend(name: "local", label: "Local", description: "", active: true, status: "ready", detail: nil),
        TerminalBackend(name: "docker", label: "Docker", description: "", active: false, status: "needs_setup", detail: "not set up"),
    ])
    var hubHits: [HubSkill] = []
    /// action name → statuses still to answer (the last one repeats).
    var actionStatuses: [String: [ActionStatus]] = [:]
    /// `nil`: the action ends with no exit code (the gateway lost the run).
    var hubActionExit: Int64? = 0
    var hubActionLines: [String] = ["done"]
    /// Every secret value the app sent (to check it went only to the gateway).
    var apiKeysSent: [String] = []
    var operationPolls: [ConnectorOperation] = []
    var mcpTestOutcome = McpTestOutcome(ok: true, error: nil, tools: [McpTool(name: "read", description: "")], prompts: 0, resources: 0, oauthNeeded: false)
    var botHubHits: [SkillHubHit] = [SkillHubHit(name: "arxiv", description: "papers")]
    var describedProfiles: [String: ProfileDetails] = [:]
    var skillContentDelay: Duration?
    var pluginCatalog: [String: PluginCatalogEntry] = [
        "obsidian": PluginCatalogEntry(name: "obsidian", repo: "acme/obsidian-plugin", sha: "1111111111111111111111111111111111111111", subdir: "", tier: "official")
    ]
    /// Queue of `PluginInspection` answers (`inspectPlugin`); falls back to default agent-only ok.
    var pluginInspections: [PluginInspection] = []
    /// Queue of `PluginInstallOutcome` answers (`installAgentPlugin`); falls back to Installed ok.
    var pluginInstallOutcomes: [PluginInstallOutcome] = []
    var inspectPluginError: HermesError?
    var installPluginError: HermesError?
    var inspectPluginDelay: Duration?
    var capabilityWriteDelay: Duration?
    var toolsetReadDelays: [Duration] = []
    var mcpTestDelay: Duration?
    var hubActionStaysRunning = false
    var hubStatusDelay: Duration?
    var pluginPinInspectionResult = "{}"
    private(set) var pluginPinInspections: [String] = []
    var pluginInstallRequests: [(profile: String, request: PluginInstallRequest)] = []

    static func skill(_ name: String, enabled: Bool = true, provenance: String = "agent", usage: UInt32 = 0) -> SkillRow {
        SkillRow(name: name, description: "\(name) skill", category: "general", enabled: enabled, locked: false, provenance: provenance, usage: usage)
    }

    static func toolset(_ name: String, enabled: Bool = true) -> ToolsetRow {
        ToolsetRow(name: name, label: name.capitalized, description: "", platformLabel: "CLI", enabled: enabled, configured: true, tools: ["\(name)_run"])
    }

    func capabilitySkills(gatewayId: String, profile: String) async throws -> [SkillRow] {
        try record("capabilitySkills \(gatewayId) \(profile)")
        return lock.withLock { capSkills["\(gatewayId)/\(profile)"] ?? [] }
    }
    func setSkillEnabled(gatewayId: String, profile: String, name: String, enabled: Bool) async throws {
        try record("setSkillEnabled \(gatewayId) \(profile) \(name) \(enabled)")
        lock.withLock {
            let key = "\(gatewayId)/\(profile)"
            for i in (capSkills[key] ?? []).indices where capSkills[key]![i].name == name { capSkills[key]![i].enabled = enabled }
        }
    }
    func setSkillLocked(gatewayId: String, profile: String, name: String, locked: Bool) async throws {
        try record("setSkillLocked \(name) \(locked)")
        lock.withLock {
            let key = "\(gatewayId)/\(profile)"
            if let index = capSkills[key]?.firstIndex(where: { $0.name == name }) { capSkills[key]?[index].locked = locked }
        }
    }
    func skillContent(gatewayId: String, profile: String, name: String) async throws -> SkillContent {
        try record("skillContent \(profile) \(name)")
        if let skillContentDelay { try? await Task.sleep(for: skillContentDelay) }
        return SkillContent(name: name, content: "# \(name) (\(profile))", path: "/s/\(name)/SKILL.md")
    }
    func hubOfficialSkills(gatewayId: String, profile: String) async throws -> [HubSkill] { try record("hubOfficialSkills \(profile)"); return [] }
    func hubSearch(gatewayId: String, profile: String, query: String) async throws -> HubSearch {
        try record("hubSearch \(profile) \(query)")
        return HubSearch(results: hubHits.filter { $0.name.contains(query) }, timedOut: [])
    }
    func hubPreview(gatewayId: String, profile: String, identifier: String) async throws -> HubPreview {
        try record("hubPreview \(identifier)")
        guard let skill = hubHits.first(where: { $0.identifier == identifier }) else { throw HermesError.Rpc(code: 404, message: "Skill not found") }
        return HubPreview(skill: skill, skillMd: "# \(skill.name)", files: ["SKILL.md"])
    }
    func hubInstall(gatewayId: String, profile: String, identifier: String) async throws -> String {
        try record("hubInstall \(gatewayId) \(profile) \(identifier)")
        let name = "skills-install-\(identifier)"
        lock.withLock {
            actionStatuses[name] = [ActionStatus(name: name, running: true, exitCode: nil, lines: ["working"])]
            if !hubActionStaysRunning {
                actionStatuses[name]?.append(ActionStatus(name: name, running: false, exitCode: hubActionExit, lines: hubActionLines))
            }
            if !hubActionStaysRunning, hubActionExit == 0, let hit = hubHits.first(where: { $0.identifier == identifier }) {
                capSkills["\(gatewayId)/\(profile)", default: []].append(Self.skill(hit.name, provenance: "hub"))
            }
        }
        return name
    }
    func hubUninstall(gatewayId: String, profile: String, name: String) async throws -> String {
        try record("hubUninstall \(gatewayId) \(profile) \(name)")
        let action = "skills-uninstall-\(name)"
        lock.withLock {
            actionStatuses[action] = [ActionStatus(name: action, running: false, exitCode: 0, lines: ["removed"])]
            capSkills["\(gatewayId)/\(profile)"]?.removeAll { $0.name == name }
        }
        return action
    }
    func actionStatus(gatewayId: String, profile: String, name: String) async throws -> ActionStatus {
        try record("actionStatus \(name)")
        if let hubStatusDelay { try? await Task.sleep(for: hubStatusDelay) }
        return try lock.withLock {
            guard var queue = actionStatuses[name], let first = queue.first else { throw HermesError.Rpc(code: 404, message: "Unknown action: \(name)") }
            if queue.count > 1 { queue.removeFirst(); actionStatuses[name] = queue }
            return first
        }
    }
    func capabilityToolsets(gatewayId: String, profile: String) async throws -> [ToolsetRow] {
        let (rows, delay) = lock.withLock {
            let rows = capToolsets["\(gatewayId)/\(profile)"] ?? []
            return (rows, toolsetReadDelays.isEmpty ? nil : toolsetReadDelays.removeFirst())
        }
        try record("capabilityToolsets \(profile)")
        if let delay { try? await Task.sleep(for: delay) }
        return rows
    }
    func setToolsetEnabled(gatewayId: String, profile: String, name: String, enabled: Bool) async throws -> ToolsetToggleOutcome {
        try record("setToolsetEnabled \(profile) \(name) \(enabled)")
        lock.withLock {
            let key = "\(gatewayId)/\(profile)"
            if let index = capToolsets[key]?.firstIndex(where: { $0.name == name }) { capToolsets[key]?[index].enabled = enabled }
        }
        return ToolsetToggleOutcome(enabled: enabled, postSetupStarted: (enabled && name == "computer_use") ? "cua_driver" : nil)
    }
    func terminalBackends(gatewayId: String, profile: String) async throws -> TerminalBackends { try record("terminalBackends \(profile)"); return terminal }
    func selectTerminalBackend(gatewayId: String, profile: String, backend: String) async throws {
        if let capabilityWriteDelay { try? await Task.sleep(for: capabilityWriteDelay) }
        try record("selectTerminalBackend \(backend)")
        terminal.active = backend
        for i in terminal.backends.indices { terminal.backends[i].active = terminal.backends[i].name == backend }
    }
    func mcpServers(gatewayId: String, profile: String) async throws -> [McpServer] {
        try record("mcpServers \(gatewayId) \(profile)")
        return lock.withLock { capMcp["\(gatewayId)/\(profile)"] ?? [] }
    }
    func mcpCatalog(gatewayId: String, profile: String) async throws -> [McpCatalogEntry] {
        try record("mcpCatalog \(gatewayId) \(profile)")
        let have = lock.withLock { Set((capMcp["\(gatewayId)/\(profile)"] ?? []).map(\.name)) }
        return [McpCatalogEntry(name: "github", description: "GitHub", installed: have.contains("github"), enabled: false, requires: ["GITHUB_TOKEN"], transport: "stdio")]
    }
    func mcpAddServer(gatewayId: String, profile: String, draft: McpServerDraft) async throws -> McpServer {
        if let capabilityWriteDelay { try? await Task.sleep(for: capabilityWriteDelay) }
        try record("mcpAddServer \(gatewayId) \(profile) \(draft.name) url=\(draft.url ?? "-") command=\(draft.command ?? "-") preset=\(draft.preset ?? "-")")
        let server = McpServer(name: draft.name, transport: draft.url != nil ? "http" : "stdio", url: draft.url, command: draft.command ?? (draft.preset != nil ? "npx" : nil),
                               args: draft.args, envKeys: [], auth: nil, oauthTokensPresent: nil, enabled: true, plugin: nil)
        lock.withLock { capMcp["\(gatewayId)/\(profile)", default: []].append(server) }
        return server
    }
    func mcpEditServer(gatewayId: String, profile: String, draft: McpServerDraft) async throws {
        if let capabilityWriteDelay { try? await Task.sleep(for: capabilityWriteDelay) }
        try record("mcpEditServer \(profile) \(draft.name) url=\(draft.url ?? "-")")
    }
    func mcpSetEnabled(gatewayId: String, profile: String, name: String, enabled: Bool) async throws {
        if let capabilityWriteDelay { try? await Task.sleep(for: capabilityWriteDelay) }
        try record("mcpSetEnabled \(name) \(enabled)")
    }
    func mcpRemoveServer(gatewayId: String, profile: String, name: String) async throws -> Bool {
        try record("mcpRemoveServer \(profile) \(name)")
        return lock.withLock {
            let before = capMcp["\(gatewayId)/\(profile)"]?.count ?? 0
            capMcp["\(gatewayId)/\(profile)"]?.removeAll { $0.name == name }
            return before != (capMcp["\(gatewayId)/\(profile)"]?.count ?? 0)
        }
    }
    func mcpSetApiKey(gatewayId: String, profile: String, name: String, envVar: String?, value: String) async throws -> String {
        if let capabilityWriteDelay { try? await Task.sleep(for: capabilityWriteDelay) }
        try record("mcpSetApiKey \(profile) \(name) \(envVar ?? "-")")
        lock.withLock { apiKeysSent.append(value) }
        return envVar ?? "MCP_\(name.uppercased())_API_KEY"
    }
    func mcpTestServer(gatewayId: String, profile: String, name: String) async throws -> McpTestOutcome {
        let outcome = mcpTestOutcome
        try record("mcpTestServer \(profile) \(name)")
        if let mcpTestDelay { try? await Task.sleep(for: mcpTestDelay) }
        return outcome
    }
    func backendPlugins(gatewayId: String, profile: String) async throws -> [BackendPlugin] {
        try record("backendPlugins \(profile)")
        return lock.withLock { capPlugins["\(gatewayId)/\(profile)"] ?? [] }
    }
    func setBackendPluginEnabled(gatewayId: String, profile: String, key: String, enable: Bool) async throws -> PluginToggleOutcome {
        try record("setBackendPluginEnabled \(key) \(enable)")
        return PluginToggleOutcome(unchanged: false, restartRequired: false)
    }
    func removeBackendPlugin(gatewayId: String, profile: String, name: String) async throws { try record("removeBackendPlugin \(name)") }
    func lookupPluginCatalog(gatewayId: String, profile: String, name: String) async throws -> PluginCatalogLookup {
        try record("lookupPluginCatalog \(profile) \(name)")
        if let entry = lock.withLock({ pluginCatalog[name] }) {
            return PluginCatalogLookup(status: "found", entry: entry)
        }
        let valid = !name.isEmpty && name.allSatisfy { $0.isLetter || $0.isNumber || $0 == "-" || $0 == "_" }
        return PluginCatalogLookup(status: valid ? "unknown" : "invalid_name", entry: nil)
    }
    func inspectPlugin(gatewayId: String, profile: String, identifier: String?, catalogName: String?) async throws -> PluginInspection {
        try record("inspectPlugin \(profile) \(identifier ?? "-") catalog=\(catalogName ?? "-")")
        if let inspectPluginDelay { try? await Task.sleep(for: inspectPluginDelay) }
        if let inspectPluginError { throw inspectPluginError }
        return lock.withLock {
            if !pluginInspections.isEmpty {
                return pluginInspections.count > 1 ? pluginInspections.removeFirst() : pluginInspections[0]
            }
            return PluginInspection(
                ok: true, agent: true, desktop: false,
                agentName: catalogName ?? identifier?.split(separator: "/").last.map(String.init),
                desktopName: nil, sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                warnings: [], insecure: false, error: nil, unavailable: false, timedOut: false
            )
        }
    }
    func installAgentPlugin(gatewayId: String, profile: String, request: PluginInstallRequest) async throws -> PluginInstallOutcome {
        try record("installAgentPlugin \(profile) id=\(request.identifier ?? "-") catalog=\(request.catalogName ?? "-") force=\(request.force) enable=\(request.enable) ref=\(request.refSha ?? "-") inspected=\(request.inspectedSha ?? "-")")
        lock.withLock { pluginInstallRequests.append((profile, request)) }
        if let installPluginError { throw installPluginError }
        return lock.withLock {
            let outcome: PluginInstallOutcome
            if !pluginInstallOutcomes.isEmpty {
                outcome = pluginInstallOutcomes.count > 1 ? pluginInstallOutcomes.removeFirst() : pluginInstallOutcomes[0]
            } else {
                outcome = PluginInstallOutcome(
                    status: .installed,
                    pluginName: request.catalogName ?? request.identifier?.split(separator: "/").last.map(String.init) ?? "plugin",
                    enabled: request.enable, sha: request.refSha ?? request.inspectedSha ?? "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    afterInstallPath: nil, warnings: [], missingEnv: [], pythonDependencies: [], knownIssues: [],
                    liveMcpServers: [], liveSkills: [], nextChat: false, restartRequired: false, error: nil
                )
            }
            if outcome.status == .installed, let name = outcome.pluginName {
                var list = capPlugins["\(gatewayId)/\(profile)"] ?? []
                list.removeAll { $0.name == name }
                list.append(BackendPlugin(
                    name: name, key: "tools/\(name)", version: "1.0.0", description: "",
                    source: request.catalogName == nil ? "git" : "catalog",
                    status: outcome.enabled ? "enabled" : "disabled", tools: [], updateAvailable: false
                ))
                capPlugins["\(gatewayId)/\(profile)"] = list
            }
            return outcome
        }
    }
    func connectors(gatewayId: String, profile: String) async throws -> ConnectorList {
        try record("connectors \(profile)")
        return lock.withLock { capConnectors["\(gatewayId)/\(profile)"] } ?? ConnectorList(available: false, connectors: [])
    }
    func connectorAccounts(gatewayId: String, profile: String, connector: String?) async throws -> [ConnectorAccount] {
        try record("connectorAccounts \(profile)")
        return lock.withLock { capAccounts["\(gatewayId)/\(profile)"] ?? [] }
    }
    /// Answer `connectConnector` only after this long.
    var connectDelay: Duration?
    /// The deadline (Unix seconds) a new sign-in answers with.
    var connectDeadline: Double?

    func connectConnector(gatewayId: String, profile: String, connector: String, reconnect: Bool, alias: String?, connectionId: String?) async throws -> ConnectorOperation {
        let aliasSuffix = alias.map { " alias=\($0)" } ?? ""
        try record("connectConnector \(profile) \(connector) reconnect=\(reconnect) account=\(connectionId ?? "-")" + aliasSuffix)
        if let connectDelay { try? await Task.sleep(for: connectDelay) }
        return ConnectorOperation(opId: "op-1", settled: false, settledBy: nil, deadlineAt: connectDeadline ?? Date().timeIntervalSince1970 + 600,
                                  targets: [ConnectorTarget(name: connector, state: "initiated", detail: nil, connectUrl: "https://connect.example/\(connector)",
                                                            connectionId: connectionId ?? "conn-\(connector)-pending")])
    }
    func giveUpConnectorSignIn(gatewayId: String, profile: String, operation: ConnectorOperation) async throws {
        try record("giveUpConnectorSignIn \(profile) \(operation.opId) \(operation.targets.compactMap(\.connectionId).joined(separator: ","))")
    }
    /// What `connectorOperation` throws instead of answering (e.g. `unknown_operation`).
    var operationError: HermesError?

    func connectorOperation(gatewayId: String, profile: String, opId: String) async throws -> ConnectorOperation {
        try record("connectorOperation \(opId)")
        if let operationError { throw operationError }
        return try lock.withLock {
            guard !operationPolls.isEmpty else { throw HermesError.Unavailable(message: "no snapshot") }
            return operationPolls.count > 1 ? operationPolls.removeFirst() : operationPolls[0]
        }
    }
    func disconnectConnectorAccount(gatewayId: String, profile: String, connectionId: String) async throws -> Bool {
        try record("disconnectConnectorAccount \(connectionId)"); return true
    }
    func connectorTools(gatewayId: String, profile: String, connector: String) async throws -> [ConnectorTool] {
        try record("connectorTools \(connector)"); return [ConnectorTool(slug: "SEND", name: "Send", description: "", facet: "write")]
    }
    func skillsManageSearch(gatewayId: String, query: String) async throws -> [SkillHubHit] {
        try record("skillsManageSearch \(gatewayId) \(query)"); return botHubHits.filter { $0.name.contains(query) }
    }
    func skillsManageInstall(gatewayId: String, profile: String?, name: String) async throws -> String {
        try record("skillsManageInstall \(gatewayId) \(profile ?? "-") \(name)"); return name
    }

    func sessionArtifacts(gatewayId: String, sessionId: String, profile: String?) async throws -> ArtifactScan {
        try record("sessionArtifacts \(gatewayId) \(sessionId)")
        return artifactScans[sessionId] ?? ArtifactScan(artifacts: [], scannedMessages: 0, complete: true)
    }

    // MARK: Bot Screen (`ScreenTests.swift`)

    /// "gateway/profile" → what `displayStatus` answers (`displayStart` sets it running).
    var screenStatuses: [String: DisplayStatus] = [:]
    /// `displayStatus` answers after this long (read when the call starts).
    var screenStatusDelay: Duration?
    /// Optional deterministic gate invoked inside `displayStatus` so tests can hold a read
    /// in flight without wall-clock sleeps.
    var screenStatusGate: (@Sendable () async -> Void)?
    var screenOpenDelay: Duration?
    private var openedScreens: [(listener: ScreenListener, handle: FakeBotScreen)] = []

    /// Every `openBotScreen`: the listener the model handed over and the handle it got back.
    var screens: [(listener: ScreenListener, handle: FakeBotScreen)] {
        lock.withLock { openedScreens }
    }

    static func displayStatus(profile: String = "work", running: Bool = true, installed: Bool = true, supported: Bool = true,
                              blocker: String? = nil, holder: DisplayLeaseHolder = .agent, epoch: Int64 = 1) -> DisplayStatus {
        DisplayStatus(
            profile: profile, supported: supported, installed: installed, missing: installed ? [] : ["Xvnc"], running: running,
            pid: running ? 4242 : nil, display: running ? ":20" : nil, geometry: "1280x800",
            installCommand: installed ? nil : "sudo apt-get install -y tigervnc-standalone-server xfce4", browser: nil,
            blocker: blocker, memoryAvailableMb: 4096, memoryLimitMb: nil, placement: "gateway",
            lease: DisplayLease(holder: holder, viewerHash: nil, since: 1, epoch: epoch, reason: ""),
            profileKey: "/home/ana/.hermes/profiles/\(profile)"
        )
    }

    func displayStatus(gatewayId: String, profile: String) async throws -> DisplayStatus {
        try record("displayStatus \(profile)")
        let answer = screenStatuses["\(gatewayId)/\(profile)"]
        if let gate = screenStatusGate { await gate() }
        if let delay = screenStatusDelay { try? await Task.sleep(for: delay) }
        guard let status = answer else {
            throw HermesError.Rpc(code: 5300, message: "profile '\(profile)' not found")
        }
        return status
    }

    func displayStart(gatewayId: String, profile: String) async throws -> DisplayStatus {
        try record("displayStart \(profile)")
        return lock.withLock {
            var status = screenStatuses["\(gatewayId)/\(profile)"] ?? Self.displayStatus(profile: profile, running: false)
            status.running = true
            status.display = ":20"
            screenStatuses["\(gatewayId)/\(profile)"] = status
            return status
        }
    }

    func openBotScreen(gatewayId: String, profile: String, listener: ScreenListener) async throws -> BotScreen {
        let delay = screenOpenDelay
        try record("openBotScreen \(profile)")
        let handle = FakeBotScreen()
        lock.withLock { openedScreens.append((listener, handle)) }
        if let delay { try await Task.sleep(for: delay) }
        return handle
    }

    // MARK: - Batch 7: group chats

    /// gateway id → what `groupCapabilities` answers (default: canonical, every method).
    var groupCaps: [String: GroupCapabilities] = [:]
    /// gateway id → its rooms.
    var groupRoomList: [String: [GroupRoom]] = [:]
    var groupListDelay: Duration?
    /// room id → the reads `groupRead` answers in turn (the last one repeats).
    var groupReads: [String: [GroupRoomRead]] = [:]
    /// What `groupSend` answers in turn (default: sent).
    var groupSendOutcomes: [GroupSendOutcome] = []
    var groupPending: [String: GroupPendingSend] = [:]
    var groupCreateOutcome: GroupCreateOutcome?
    var groupReadDelay: Duration?
    var groupSendDelay: Duration?

    static func groupCapabilities(mode: GroupsMode = .canonical, seatsPeers: Bool = true) -> GroupCapabilities {
        GroupCapabilities(mode: mode, methods: nil, features: [], authorityGatewayId: "install:home", seatableProfiles: nil, seatsPeers: seatsPeers,
                          lend: GroupPeerTarget(ready: false, gateway: nil, catalogDigest: nil, renewal: false, reason: "peer_invite_unsupported"))
    }

    func groupCapabilities(gatewayId: String, profile: String?) async throws -> GroupCapabilities {
        try record("groupCapabilities \(gatewayId)")
        return lock.withLock { groupCaps[gatewayId] } ?? Self.groupCapabilities()
    }
    func groupRooms(gatewayId: String, profile: String?) async throws -> [GroupRoom] {
        try record("groupRooms \(gatewayId)")
        let rooms = lock.withLock { groupRoomList[gatewayId] } ?? []
        if let groupListDelay { try await Task.sleep(for: groupListDelay) }
        return rooms
    }
    func groupRead(gatewayId: String, profile: String?, roomId: String, fresh: Bool) async throws -> GroupRoomRead {
        try record("groupRead \(roomId) fresh=\(fresh)")
        if let groupReadDelay { try await Task.sleep(for: groupReadDelay) }
        return try lock.withLock {
            guard var reads = groupReads[roomId], !reads.isEmpty else { throw HermesError.Refused(reason: "not_found", message: "not_found") }
            let read = reads.count > 1 ? reads.removeFirst() : reads[0]
            groupReads[roomId] = reads
            return read
        }
    }
    func groupPendingSend(gatewayId: String, profile: String?, roomId: String) -> GroupPendingSend? {
        lock.withLock { groupPending[roomId] }
    }
    func groupDropSend(gatewayId: String, profile: String?, roomId: String) throws -> Bool {
        try record("groupDropSend \(roomId)")
        return lock.withLock { groupPending.removeValue(forKey: roomId) != nil }
    }
    func groupDropSendIfMatching(
        gatewayId: String,
        profile: String?,
        roomId: String,
        expectedEventId: String
    ) throws -> Bool {
        try record("groupDropSendIfMatching \(roomId) \(expectedEventId)")
        return lock.withLock {
            guard let existing = groupPending[roomId],
                  existing.handedBack,
                  existing.eventId == expectedEventId
            else { return false }
            groupPending.removeValue(forKey: roomId)
            return true
        }
    }
    func groupSend(gatewayId: String, profile: String?, roomId: String, draft: GroupDraft) async throws -> GroupSendOutcome {
        try record("groupSend \(roomId) \(draft.text) thread=\(draft.threadId ?? "-") files=\(draft.attachments.count)")
        if let gate = groupSendGate { await gate() }
        if let groupSendDelay { try? await Task.sleep(for: groupSendDelay) }
        return lock.withLock {
            if !groupSendOutcomes.isEmpty { return groupSendOutcomes.removeFirst() }
            return .sent(event: Self.groupEvent(seq: 99, kind: "message.user", text: draft.text, own: true))
        }
    }
    func groupStop(gatewayId: String, profile: String?, roomId: String, fresh: Bool, roomWorking: Bool) async throws -> UInt32 {
        try record("groupStop \(roomId) fresh=\(fresh)"); return 1
    }
    func groupAct(gatewayId: String, profile: String?, roomId: String, action: GroupPendingAction, choice: String?, memberName: String) async throws {
        try record("groupAct \(action.kind) \(action.taskId) \(choice ?? "-")")
    }
    func groupContinue(gatewayId: String, profile: String?, roomId: String, discussionEventId: String) async throws {
        try record("groupContinue \(discussionEventId)")
    }
    func groupRename(gatewayId: String, profile: String?, roomId: String, name: String) async throws -> GroupRoom {
        try record("groupRename \(roomId) \(name)"); return Self.groupRoom(roomId, name: name)
    }
    func groupSetContext(gatewayId: String, profile: String?, roomId: String, purpose: String, notes: String, routing: String?, leadMemberId: String?) async throws -> GroupContext {
        try record("groupSetContext \(roomId) \(routing ?? "-") \(leadMemberId ?? "-")")
        return GroupContext(purpose: purpose, notes: notes, routing: routing, leadMemberId: leadMemberId)
    }
    func groupDisband(gatewayId: String, profile: String?, roomId: String) async throws {
        try record("groupDisband \(roomId)")
        if let gate = groupDisbandGate { await gate() }
    }
    func groupUpload(gatewayId: String, profile: String?, roomId: String, name: String, mime: String, dataBase64: String) async throws -> GroupAttachment {
        try record("groupUpload \(name) \(mime)")
        return GroupAttachment(attachmentId: "att_\(name)", kind: mime.hasPrefix("image/") ? "image" : "file", name: name, mime: mime, size: UInt64(dataBase64.count))
    }
    func groupDownload(gatewayId: String, profile: String?, roomId: String, eventId: String, attachmentId: String) async throws -> Data {
        try record("groupDownload \(eventId) \(attachmentId)")
        if let gate = groupDownloadGate { await gate() }
        return Data("file".utf8)
    }
    func groupCreate(gatewayId: String, profile: String?, name: String, picks: [GroupMemberPick]) async throws -> GroupCreateOutcome {
        try record("groupCreate \(gatewayId) \(name) " + picks.map { "\($0.gatewayId)/\($0.profile)" }.joined(separator: ","))
        return lock.withLock { groupCreateOutcome } ?? GroupCreateOutcome(room: Self.groupRoom("new-room", name: name), unjoined: [])
    }
    func groupRejoinPeer(gatewayId: String, profile: String?, roomId: String, memberId: String) async throws {
        try record("groupRejoinPeer \(memberId)")
    }
    func groupRenewPeers(gatewayId: String, profile: String?, roomId: String, state: GroupRoomState) async {
        try? record("groupRenewPeers \(roomId)")
        if let gate = groupRenewGate { await gate() }
    }
    func groupForget(gatewayId: String, profile: String?, roomId: String) {
        try? record("groupForget \(roomId)")
    }
    func groupForgetGateway(gatewayId: String) {
        try? record("groupForgetGateway \(gatewayId)")
    }

    static func groupMember(_ id: String, peer: Bool = false) -> GroupMember {
        GroupMember(memberId: id, profile: id, handle: id, displayName: id.capitalized,
                    peer: peer ? GroupPeerPin(installationId: "install:b", capabilityDigest: "d", profile: id) : nil)
    }
    static func groupRoom(_ id: String, name: String = "Team", members: [GroupMember] = [groupMember("ada"), groupMember("linus")], updatedAt: Double = 1, latestSeq: Int64 = 1) -> GroupRoom {
        GroupRoom(roomId: id, name: name, members: members, authorityGatewayId: "install:home", authorityEpoch: 1, revision: 1,
                  createdAt: 1, updatedAt: updatedAt, disbandedAt: nil, latestSeq: latestSeq)
    }
    static func groupEvent(seq: Int64, kind: String = "message.member", text: String = "hi", member: String? = "ada", own: Bool = false, role: GroupEventRole? = nil, discussion: String? = nil) -> GroupEvent {
        GroupEvent(roomId: "r", seq: seq, eventId: "e\(seq)", kind: kind, role: role ?? (kind.hasPrefix("message") ? .message : .hidden),
                   actorKind: own ? "user" : "member", actorId: own ? "desktop" : (member ?? ""), actorProfile: nil, actorDisplayName: nil,
                   own: own, scheduled: false, createdAt: 1, text: text, threadId: "t", discussionEventId: discussion, memberId: own ? nil : member,
                   status: nil, reason: nil, memberIds: [], leadMemberId: nil, attachments: [], payloadJson: "{}")
    }
    static func groupState(_ room: GroupRoom, working: Bool = false, changeEvents: Bool = false, driver: Bool = true, actions: [GroupPendingAction] = [], peers: [GroupPeerStatus] = []) -> GroupRoomState {
        GroupRoomState(room: room, context: nil,
                       driver: driver ? GroupDriverStatus(running: true, working: working, blocked: false, counts: [:], pendingActions: actions, memberActivity: [],
                                                          lastError: nil, maxRounds: 3, maxContinues: 5, routingModes: ["everyone"]) : nil,
                       changeEvents: changeEvents, peers: peers)
    }

    // MARK: - Batch 7: the bot relay

    var relayEnabled = false
    func setBotRelay(enabled: Bool) async {
        try? record("setBotRelay \(enabled)")
        lock.withLock { relayEnabled = enabled }
    }
    func botRelayPass() async -> BotRelayPass {
        try? record("botRelayPass")
        return BotRelayPass(routes: 0, synced: 0, drained: 0, delivered: 0, waiting: 0)
    }
    func botRelayStatus() -> BotRelayStatus {
        BotRelayStatus(enabled: lock.withLock { relayEnabled }, routes: 0, gateways: 0, delivered: 0, waiting: 0, lastError: nil)
    }

    // MARK: - Batch 8: Settings & Config

    /// `(gatewayId, profile)` → raw JSON string stored on the fake gateway for config reads/writes.
    var storedConfigs: [String: String] = [:]
    var defaultConfigJson = #"{"approvals":{"mode":"smart","timeout":120},"display":{"personality":"","show_reasoning":true},"memory":{"provider":""},"toolsets":["web","terminal"]}"#
    var storedConfigSchema = ConfigSchema(
        fields: [
            ConfigFieldSchema(key: "approvals.mode", fieldType: "select", category: "security", description: "Approval mode", options: ["manual", "smart", "off"], searchable: false, clearable: false),
            ConfigFieldSchema(key: "display.show_reasoning", fieldType: "boolean", category: "display", description: "Show reasoning blocks", options: [], searchable: false, clearable: false),
            ConfigFieldSchema(key: "tts.provider", fieldType: "select", category: "tts", description: "TTS provider", options: ["edge", "openai"], searchable: false, clearable: false),
            ConfigFieldSchema(key: "tts.openai.voice", fieldType: "select", category: "tts", description: "OpenAI voice", options: [], searchable: false, clearable: false),
            ConfigFieldSchema(key: "toolsets", fieldType: "list", category: "agent", description: "Enabled toolsets", options: [], searchable: false, clearable: false),
        ],
        categoryOrder: ["general", "security", "display", "tts", "agent"]
    )
    var configReadDelay: Duration?
    var configDefaultsDelay: Duration?

    func configDefaults(gatewayId: String) async throws -> String {
        try record("configDefaults \(gatewayId)")
        if let configDefaultsDelay { try? await Task.sleep(for: configDefaultsDelay) }
        return lock.withLock { defaultConfigJson }
    }

    func configRead(gatewayId: String, profile: String?, includeDefaults: Bool) async throws -> ConfigDocument {
        let p = (profile?.isEmpty == false ? profile! : "default")
        try record("configRead \(gatewayId) \(p) \(includeDefaults)")
        if let configReadDelay { try? await Task.sleep(for: configReadDelay) }
        let json = lock.withLock { storedConfigs["\(gatewayId)/\(p)"] ?? defaultConfigJson }
        return ConfigDocument(profile: p, json: json, includeDefaults: includeDefaults)
    }

    func configSchema(gatewayId: String, profile: String?) async throws -> ConfigSchema {
        let p = (profile?.isEmpty == false ? profile! : "default")
        try record("configSchema \(gatewayId) \(p)")
        return lock.withLock { storedConfigSchema }
    }

    func configWrite(gatewayId: String, profile: String?, patchJson: String, preserveLanguage: Bool) async throws {
        let p = (profile?.isEmpty == false ? profile! : "default")
        try record("configWrite \(gatewayId) \(p) preserveLanguage=\(preserveLanguage) \(patchJson)")
        lock.withLock {
            let current = storedConfigs["\(gatewayId)/\(p)"] ?? defaultConfigJson
            if let merged = Self.mergeJsonObjects(base: current, over: patchJson) {
                storedConfigs["\(gatewayId)/\(p)"] = merged
            }
        }
    }

    private static func mergeJsonObjects(base: String, over: String) -> String? {
        guard let bd = base.data(using: .utf8),
              let od = over.data(using: .utf8),
              var bo = try? JSONSerialization.jsonObject(with: bd) as? [String: Any],
              let oo = try? JSONSerialization.jsonObject(with: od) as? [String: Any]
        else { return nil }
        func merge(_ dst: inout [String: Any], _ src: [String: Any]) {
            for (k, v) in src {
                if let subSrc = v as? [String: Any], var subDst = dst[k] as? [String: Any] {
                    merge(&subDst, subSrc)
                    dst[k] = subDst
                } else {
                    dst[k] = v
                }
            }
        }
        merge(&bo, oo)
        guard let out = try? JSONSerialization.data(withJSONObject: bo), let str = String(data: out, encoding: .utf8) else { return nil }
        return str
    }

    // MARK: Batch 8 Slice 2: Models, Auxiliary, MoA, Env, OAuth, Custom Endpoints

    var settingsSlice2Delay: Duration? {
        get { lock.withLock { slice2State.delay } }
        set { lock.withLock { slice2State.delay = newValue } }
    }

    /// provider id → the status its sign-in ends with after one `pending` poll (default `approved`;
    /// upstream: pending | approved | denied | expired | error, `oauth.py:97`).
    var oauthPollOutcome: [String: String] {
        get { lock.withLock { slice2State.oauthOutcome } }
        set { lock.withLock { slice2State.oauthOutcome = newValue } }
    }

    /// Every `settingsModelSet` request, in order.
    var modelSetRequests: [ModelAssignmentRequest] {
        lock.withLock { slice2State.modelSetRequests }
    }

    private struct Slice2FakeState {
        var delay: Duration?
        var mainModelByScope: [String: (provider: String, model: String)] = [:]
        var auxByScope: [String: [AuxiliaryTaskAssignment]] = [:]
        var moaByScope: [String: MoaConfig] = [:]
        var envSecretsByScope: [String: [String: String]] = ["g1/default": ["OPENAI_API_KEY": "sk-seed-openai-secret-9999"]]
        var oauthLoggedInByScope: [String: Set<String>] = ["g1/default": ["openai-codex"]]
        var oauthPollCount: [String: Int] = [:]
        var oauthOutcome: [String: String] = [:]
        /// session id → the profile it started with (`nil` = none).
        var oauthSessionProfile: [String: String?] = [:]
        var customEndpointsByScope: [String: [CustomEndpoint]] = [:]
        var modelSetRequests: [ModelAssignmentRequest] = []
    }

    private var slice2State: Slice2FakeState {
        get { slice2Storage }
        set { slice2Storage = newValue }
    }
    private var slice2Storage = Slice2FakeState()

    private func scopeKey(_ gatewayId: String, _ profile: String?) -> String {
        let p = (profile?.isEmpty == false ? profile! : "default")
        return "\(gatewayId)/\(p)"
    }

    func settingsModelInfo(gatewayId: String, profile: String?) async throws -> ModelInfo {
        let k = scopeKey(gatewayId, profile)
        try record("settingsModelInfo \(k)")
        let (delay, main) = lock.withLock {
            (slice2State.delay, slice2State.mainModelByScope[k] ?? ("anthropic", "claude-sonnet-4"))
        }
        if let delay { try? await Task.sleep(for: delay) }
        return ModelInfo(
            model: main.model,
            provider: main.provider,
            autoContextLength: 200_000,
            configContextLength: 0,
            effectiveContextLength: 200_000,
            capabilities: SettingsModelCapabilities(
                supportsTools: true,
                supportsVision: true,
                supportsReasoning: true,
                reasoning: true,
                fast: false,
                ultrafast: false,
                contextWindow: 200_000,
                maxOutputTokens: 16384,
                modelFamily: main.provider,
                free: false,
                hidden: false
            )
        )
    }

    func settingsModelOptions(
        gatewayId: String,
        profile: String?,
        refresh: Bool,
        includeUnconfigured: Bool,
        explicitOnly: Bool
    ) async throws -> SettingsModelOptions {
        let k = scopeKey(gatewayId, profile)
        try record("settingsModelOptions \(k) refresh=\(refresh)")
        let (main, endpoints) = lock.withLock {
            (
                slice2State.mainModelByScope[k] ?? ("anthropic", "claude-sonnet-4"),
                slice2State.customEndpointsByScope[k] ?? []
            )
        }
        var providers = [
            SettingsModelProvider(
                slug: "anthropic",
                name: "Anthropic",
                models: ["claude-sonnet-4", "claude-opus-4-1"],
                isCurrent: main.provider == "anthropic",
                authenticated: true,
                warning: nil,
                source: "external",
                apiUrl: nil,
                keyEnv: "ANTHROPIC_API_KEY",
                isUserDefined: false,
                capabilities: [:],
                modelsMeta: [:]
            ),
            SettingsModelProvider(
                slug: "openai",
                name: "OpenAI",
                models: ["gpt-5", "gpt-5-mini", "gpt-5-pro"],
                isCurrent: main.provider == "openai",
                authenticated: true,
                warning: nil,
                source: "env",
                apiUrl: nil,
                keyEnv: "OPENAI_API_KEY",
                isUserDefined: false,
                capabilities: [:],
                modelsMeta: [:]
            ),
        ]
        for ep in endpoints {
            let slug = "custom:\(ep.id)"
            providers.append(SettingsModelProvider(
                slug: slug,
                name: ep.name,
                models: ep.models.isEmpty ? [ep.model] : ep.models,
                isCurrent: main.provider == slug || ep.isCurrent,
                authenticated: true,
                warning: nil,
                source: "custom",
                apiUrl: ep.baseUrl,
                keyEnv: nil,
                isUserDefined: true,
                capabilities: [:],
                modelsMeta: [:]
            ))
        }
        return SettingsModelOptions(
            model: main.model,
            provider: main.provider,
            providers: providers,
            supportsReasoning: true
        )
    }

    func modelRecommendedDefault(gatewayId: String, provider: String, profile: String?) async throws -> RecommendedDefaultModel {
        let k = scopeKey(gatewayId, profile)
        try record("modelRecommendedDefault \(k) \(provider)")
        if provider == "nous" {
            return RecommendedDefaultModel(provider: "nous", model: "hermes-4-70b", freeTier: true)
        }
        return RecommendedDefaultModel(provider: provider, model: "gpt-5", freeTier: false)
    }

    func settingsModelSet(gatewayId: String, request: ModelAssignmentRequest) async throws -> ModelSetOutcome {
        let k = scopeKey(gatewayId, request.profile)
        try record("settingsModelSet \(k) \(request.scope) \(request.provider)/\(request.model) task=\(request.task) confirm=\(request.confirmExpensiveModel)")
        return lock.withLock {
            slice2State.modelSetRequests.append(request)
            if request.scope == "auxiliary" && request.task == "__reset__" {
                slice2State.auxByScope[k] = []
                return ModelSetOutcome(ok: true, confirmRequired: false, confirmMessage: nil, scope: "auxiliary", provider: "", model: "", baseUrl: "", notice: "Auxiliary overrides reset", reset: true, staleAux: [])
            }
            if request.scope == "auxiliary" {
                var list = slice2State.auxByScope[k] ?? Self.defaultAuxTasks()
                let idx = list.firstIndex { $0.task == request.task }
                let existingEffort = idx.flatMap { list[$0].reasoningEffort }
                let nextEffort: String? = switch request.reasoningEffort {
                case .untouched: existingEffort
                case .clear: nil
                case .set(let level): level
                }
                let updated = AuxiliaryTaskAssignment(
                    task: request.task,
                    provider: request.provider,
                    model: request.model,
                    baseUrl: request.baseUrl,
                    reasoningEffort: nextEffort,
                    localEndpoint: false,
                    label: request.task.capitalized,
                    hint: nil,
                    plugin: nil,
                    inheritFrom: nil,
                    effective: AuxiliaryEffectiveRoute(provider: request.provider, model: request.model, baseUrl: request.baseUrl)
                )
                if let idx { list[idx] = updated } else { list.append(updated) }
                slice2State.auxByScope[k] = list
                return ModelSetOutcome(ok: true, confirmRequired: false, confirmMessage: nil, scope: "auxiliary", provider: request.provider, model: request.model, baseUrl: request.baseUrl, notice: nil, reset: false, staleAux: [])
            }

            if request.model == "gpt-5-pro" && !request.confirmExpensiveModel {
                return ModelSetOutcome(
                    ok: false,
                    confirmRequired: true,
                    confirmMessage: "gpt-5-pro is an expensive flagship model. Confirm?",
                    scope: "main",
                    provider: request.provider,
                    model: request.model,
                    baseUrl: request.baseUrl,
                    notice: nil,
                    reset: false,
                    staleAux: []
                )
            }

            let prev = slice2State.mainModelByScope[k] ?? ("anthropic", "claude-sonnet-4")
            slice2State.mainModelByScope[k] = (request.provider, request.model)
            var stale: [StaleAuxPin] = []
            if prev.provider != request.provider {
                let aux = slice2State.auxByScope[k] ?? []
                stale = aux.filter { $0.provider != "auto" && !$0.provider.isEmpty && $0.provider != request.provider }
                    .map { StaleAuxPin(task: $0.task, provider: $0.provider, model: $0.model, baseUrl: $0.baseUrl) }
            }
            return ModelSetOutcome(
                ok: true,
                confirmRequired: false,
                confirmMessage: nil,
                scope: "main",
                provider: request.provider,
                model: request.model,
                baseUrl: request.baseUrl,
                notice: stale.isEmpty ? nil : "Main provider switched; check pinned auxiliary routes.",
                reset: false,
                staleAux: stale
            )
        }
    }

    private static func defaultAuxTasks() -> [AuxiliaryTaskAssignment] {
        [
            AuxiliaryTaskAssignment(task: "vision", provider: "auto", model: "", baseUrl: "", reasoningEffort: nil, localEndpoint: false, label: "Vision", hint: nil, plugin: nil, inheritFrom: nil, effective: nil),
            AuxiliaryTaskAssignment(task: "compression", provider: "auto", model: "", baseUrl: "", reasoningEffort: nil, localEndpoint: false, label: "Compression", hint: nil, plugin: nil, inheritFrom: nil, effective: nil),
        ]
    }

    func modelAuxiliary(gatewayId: String, profile: String?) async throws -> AuxiliaryModelsState {
        let k = scopeKey(gatewayId, profile)
        try record("modelAuxiliary \(k)")
        return lock.withLock {
            let main = slice2State.mainModelByScope[k] ?? ("anthropic", "claude-sonnet-4")
            let tasks = slice2State.auxByScope[k] ?? Self.defaultAuxTasks()
            return AuxiliaryModelsState(tasks: tasks, mainProvider: main.provider, mainModel: main.model)
        }
    }

    func modelMoa(gatewayId: String, profile: String?) async throws -> MoaConfig {
        let k = scopeKey(gatewayId, profile)
        try record("modelMoa \(k)")
        return lock.withLock {
            // Upstream's default: MoA off (`config_defaults.py:1404`).
            slice2State.moaByScope[k] ?? MoaConfig(
                defaultPreset: "default",
                activePreset: "",
                presets: [
                    MoaPreset(
                        name: "default",
                        referenceModels: [MoaModelSlot(provider: "anthropic", model: "claude-sonnet-4")],
                        aggregator: MoaModelSlot(provider: "openai", model: "gpt-5"),
                        degradedReferencePolicy: "loud",
                        enabled: true
                    ),
                ]
            )
        }
    }

    func modelMoaSave(gatewayId: String, config: MoaConfig, profile: String?) async throws -> MoaConfig {
        let k = scopeKey(gatewayId, profile)
        try record("modelMoaSave \(k)")
        lock.withLock { slice2State.moaByScope[k] = config }
        return config
    }

    func envList(gatewayId: String, profile: String?) async throws -> [EnvVarEntry] {
        let k = scopeKey(gatewayId, profile)
        try record("envList \(k)")
        let delay = lock.withLock { slice2State.delay }
        if let delay { try? await Task.sleep(for: delay) }
        return lock.withLock {
            let secrets = slice2State.envSecretsByScope[k] ?? [:]
            return [
                EnvVarEntry(
                    key: "OPENAI_API_KEY",
                    isSet: secrets["OPENAI_API_KEY"] != nil,
                    redactedValue: secrets["OPENAI_API_KEY"].map { _ in "sk-s...9999" },
                    description: "OpenAI API key",
                    url: "https://platform.openai.com",
                    category: "llm_provider",
                    isPassword: true,
                    tools: [],
                    advanced: false,
                    channelManaged: false,
                    provider: "openai",
                    providerLabel: "OpenAI",
                    providerProfiles: [],
                    providerPrimary: true,
                    custom: false
                ),
            ]
        }
    }

    func envSet(gatewayId: String, key: String, value: String, providerSetup: Bool, profile: String?) async throws {
        if value.hasPrefix("«redacted") || (value.hasPrefix("${") && value.hasSuffix("}")) {
            throw HermesError.InvalidConfig(message: "Refusing to save a masked credential preview.")
        }
        let k = scopeKey(gatewayId, profile)
        try record("envSet \(k) \(key)")
        lock.withLock {
            var map = slice2State.envSecretsByScope[k] ?? [:]
            map[key] = value
            slice2State.envSecretsByScope[k] = map
        }
    }

    func envDelete(gatewayId: String, key: String, profile: String?) async throws {
        let k = scopeKey(gatewayId, profile)
        try record("envDelete \(k) \(key)")
        _ = lock.withLock {
            slice2State.envSecretsByScope[k]?.removeValue(forKey: key)
        }
    }

    func envReveal(gatewayId: String, key: String, profile: String?) async throws -> String {
        let k = scopeKey(gatewayId, profile)
        try record("envReveal \(k) \(key)")
        if let delay = settingsSlice2Delay { try? await Task.sleep(for: delay) }
        return try lock.withLock {
            guard let v = slice2State.envSecretsByScope[k]?[key] else {
                throw HermesError.Rpc(code: 404, message: "Not set")
            }
            return v
        }
    }

    func providerValidate(gatewayId: String, key: String, value: String, apiKey: String?) async throws -> ProviderValidationOutcome {
        try record("providerValidate \(gatewayId) \(key)")
        if let gate = providerValidateGate { await gate() }
        return ProviderValidationOutcome(ok: true, reachable: true, message: "Verified", models: ["gpt-5"], resolvedBaseUrl: "https://api.openai.com/v1")
    }

    func oauthProviders(gatewayId: String, profile: String?) async throws -> [OAuthProviderInfo] {
        let k = scopeKey(gatewayId, profile)
        try record("oauthProviders \(k)")
        return lock.withLock {
            let logged = slice2State.oauthLoggedInByScope[k] ?? []
            return [
                OAuthProviderInfo(
                    id: "nous",
                    name: "Nous Portal",
                    flow: "device_code",
                    cliCommand: "hermes auth nous",
                    docsUrl: "https://portal.nousresearch.com",
                    disconnectHint: nil,
                    disconnectCommand: nil,
                    disconnectable: true,
                    status: OAuthProviderStatus(loggedIn: logged.contains("nous"), source: "hermes", sourceLabel: "Hermes OAuth", tokenPreview: logged.contains("nous") ? "nous...1234" : nil, expiresAt: nil, hasRefreshToken: true, lastRefresh: nil, freeTier: true, accountTier: nil, error: nil)
                ),
                OAuthProviderInfo(
                    id: "claude-pkce",
                    name: "Anthropic PKCE",
                    flow: "pkce",
                    cliCommand: "hermes auth claude",
                    docsUrl: "https://console.anthropic.com",
                    disconnectHint: nil,
                    disconnectCommand: nil,
                    disconnectable: true,
                    status: OAuthProviderStatus(loggedIn: logged.contains("claude-pkce"), source: "hermes", sourceLabel: nil, tokenPreview: nil, expiresAt: nil, hasRefreshToken: false, lastRefresh: nil, freeTier: false, accountTier: nil, error: nil)
                ),
                OAuthProviderInfo(
                    id: "anthropic",
                    name: "Claude Code (External)",
                    flow: "external",
                    cliCommand: "claude setup-token",
                    docsUrl: nil,
                    disconnectHint: "Disconnect via Claude CLI",
                    disconnectCommand: "claude logout",
                    disconnectable: false,
                    status: OAuthProviderStatus(loggedIn: true, source: "external", sourceLabel: "CLI", tokenPreview: nil, expiresAt: nil, hasRefreshToken: false, lastRefresh: nil, freeTier: false, accountTier: "max", error: nil)
                ),
            ]
        }
    }

    func oauthStart(gatewayId: String, providerId: String, profile: String?) async throws -> OAuthStartSession {
        let k = scopeKey(gatewayId, profile)
        try record("oauthStart \(k) \(providerId)")
        lock.withLock { slice2State.oauthSessionProfile["sess-\(providerId)"] = profile }
        if providerId == "claude-pkce" {
            return OAuthStartSession(sessionId: "sess-pkce", flow: "pkce", userCode: nil, verificationUrl: nil, authUrl: "https://console.anthropic.com/oauth/authorize?state=1", expiresIn: 300, pollInterval: 2)
        }
        return OAuthStartSession(sessionId: "sess-\(providerId)", flow: "device_code", userCode: "ABCD-1234", verificationUrl: "https://auth.example.com/device/\(providerId)", authUrl: nil, expiresIn: 300, pollInterval: 1)
    }

    func oauthSubmit(gatewayId: String, providerId: String, sessionId: String, code: String, profile: String?) async throws -> OAuthSubmitOutcome {
        let k = scopeKey(gatewayId, profile)
        try record("oauthSubmit \(k) \(providerId) \(sessionId)")
        if code == "bad" {
            return OAuthSubmitOutcome(ok: false, message: nil, error: "Invalid code")
        }
        lock.withLock {
            var set = slice2State.oauthLoggedInByScope[k] ?? []
            set.insert(providerId)
            slice2State.oauthLoggedInByScope[k] = set
        }
        return OAuthSubmitOutcome(ok: true, message: "Signed in", error: nil)
    }

    func oauthPoll(gatewayId: String, providerId: String, sessionId: String, profile: String?) async throws -> OAuthPollState {
        let k = scopeKey(gatewayId, profile)
        try record("oauthPoll \(k) \(providerId) \(sessionId)")
        return lock.withLock {
            let next = (slice2State.oauthPollCount[sessionId] ?? 0) + 1
            slice2State.oauthPollCount[sessionId] = next
            if next < 2 {
                return OAuthPollState(status: "pending", errorMessage: nil)
            }
            let outcome = slice2State.oauthOutcome[providerId] ?? "approved"
            guard outcome == "approved" else {
                return OAuthPollState(status: outcome, errorMessage: nil)
            }
            var set = slice2State.oauthLoggedInByScope[k] ?? []
            set.insert(providerId)
            slice2State.oauthLoggedInByScope[k] = set
            return OAuthPollState(status: "approved", errorMessage: nil)
        }
    }

    /// Upstream refuses a cancel whose profile isn't the session's (`oauth.py:976-981`).
    func oauthCancel(gatewayId: String, sessionId: String, profile: String?) async throws {
        try record("oauthCancel \(scopeKey(gatewayId, profile)) \(sessionId)")
        try lock.withLock {
            guard let started = slice2State.oauthSessionProfile[sessionId] else { return }
            if started != profile {
                throw HermesError.Rpc(code: 400, message: "OAuth session profile mismatch")
            }
            slice2State.oauthSessionProfile[sessionId] = nil
        }
    }

    func oauthDisconnect(gatewayId: String, providerId: String, profile: String?) async throws {
        let k = scopeKey(gatewayId, profile)
        try record("oauthDisconnect \(k) \(providerId)")
        _ = lock.withLock {
            slice2State.oauthLoggedInByScope[k]?.remove(providerId)
        }
    }

    func nousHandoff(gatewayId: String, profile: String?) async throws -> String {
        try record("nousHandoff \(gatewayId)")
        return "{\"free_tier\":true}"
    }

    func customEndpointsList(gatewayId: String, profile: String?) async throws -> [CustomEndpoint] {
        let k = scopeKey(gatewayId, profile)
        try record("customEndpointsList \(k)")
        return lock.withLock { slice2State.customEndpointsByScope[k] ?? [] }
    }

    /// `CustomEndpointUpdate.api_mode` accepts only these; anything else is a 422 (`web_models.py:52-54`).
    private static func refuseUnknownApiMode(_ request: CustomEndpointUpsertRequest) throws {
        guard let mode = request.apiMode else { return }
        if !["", "chat_completions", "codex_responses", "anthropic_messages"].contains(mode) {
            throw HermesError.Rpc(code: 422, message: "api_mode: Input should be '', 'chat_completions', 'codex_responses' or 'anthropic_messages'")
        }
    }

    func customEndpointValidate(gatewayId: String, request: CustomEndpointUpsertRequest) async throws -> CustomEndpointValidationOutcome {
        try record("customEndpointValidate \(gatewayId) \(request.baseUrl)")
        try Self.refuseUnknownApiMode(request)
        let ok = !request.baseUrl.contains("unreachable")
        return CustomEndpointValidationOutcome(ok: ok, reachable: ok, message: ok ? "Reachable" : "Connection refused", models: ok ? ["qwen3-32b"] : [], modelDetails: [], transportChecked: "chat_completions", resolvedBaseUrl: request.baseUrl)
    }

    func customEndpointUpsert(gatewayId: String, request: CustomEndpointUpsertRequest, profile: String?) async throws -> CustomEndpointMutationResult {
        let k = scopeKey(gatewayId, profile)
        try record("customEndpointUpsert \(k) \(request.name)")
        try Self.refuseUnknownApiMode(request)
        return lock.withLock {
            let id = request.id ?? request.name.lowercased().replacingOccurrences(of: " ", with: "-")
            let item = CustomEndpoint(id: id, name: request.name, baseUrl: request.baseUrl, model: request.model, models: request.models.isEmpty ? [request.model] : request.models, apiMode: request.apiMode ?? "", contextLength: request.contextLength, discoverModels: request.discoverModels, hasApiKey: request.apiKey?.isEmpty == false, apiKeyPreview: request.apiKey == nil ? nil : "sk-c...1111", isCurrent: request.makeDefault, source: "custom")
            var list = slice2State.customEndpointsByScope[k] ?? []
            list.removeAll { $0.id == id }
            list.append(item)
            slice2State.customEndpointsByScope[k] = list
            if request.makeDefault {
                slice2State.mainModelByScope[k] = ("custom:\(id)", request.model)
            }
            return CustomEndpointMutationResult(endpoints: list, savedId: id)
        }
    }

    func customEndpointActivate(gatewayId: String, endpointId: String, profile: String?) async throws -> CustomEndpointActivated {
        let k = scopeKey(gatewayId, profile)
        try record("customEndpointActivate \(k) \(endpointId)")
        return lock.withLock {
            var list = slice2State.customEndpointsByScope[k] ?? []
            var model = "qwen3-32b"
            for i in list.indices {
                list[i].isCurrent = (list[i].id == endpointId)
                if list[i].id == endpointId { model = list[i].model }
            }
            slice2State.customEndpointsByScope[k] = list
            slice2State.mainModelByScope[k] = ("custom:\(endpointId)", model)
            return CustomEndpointActivated(provider: "custom:\(endpointId)", model: model)
        }
    }

    func customEndpointDelete(gatewayId: String, endpointId: String, profile: String?) async throws -> [CustomEndpoint] {
        let k = scopeKey(gatewayId, profile)
        try record("customEndpointDelete \(k) \(endpointId)")
        return lock.withLock {
            var list = slice2State.customEndpointsByScope[k] ?? []
            list.removeAll { $0.id == endpointId }
            slice2State.customEndpointsByScope[k] = list
            return list
        }
    }

    // MARK: Batch 8 Slice 3: Profiles Admin

    var settingsSlice3Delay: Duration? {
        get { lock.withLock { slice3Storage.delay } }
        set { lock.withLock { slice3Storage.delay = newValue } }
    }

    private struct Slice3ProfilesState {
        var delay: Duration?
        var profilesByGateway: [String: [ProfileListEntry]] = [:]
        var soulByGateway: [String: [String: String]] = [:]
    }

    private var slice3Storage = Slice3ProfilesState()

    private static func defaultProfiles() -> [ProfileListEntry] {
        [
            ProfileListEntry(
                name: "default",
                path: "/home/ana/.hermes",
                isDefault: true,
                model: "claude-sonnet-4",
                provider: "anthropic",
                hasEnv: true,
                skillCount: 3,
                gatewayRunning: true,
                description: "",
                descriptionAuto: false,
                displayName: "",
                botTitle: "",
                distributionName: nil,
                distributionVersion: nil,
                distributionSource: nil,
                hasAlias: false
            ),
            ProfileListEntry(
                name: "work",
                path: "/home/ana/.hermes/profiles/work",
                isDefault: false,
                model: "gpt-5",
                provider: "openai",
                hasEnv: false,
                skillCount: 1,
                gatewayRunning: false,
                description: "Work workspace agent",
                descriptionAuto: false,
                displayName: "",
                botTitle: "Work Bot",
                distributionName: nil,
                distributionVersion: nil,
                distributionSource: nil,
                hasAlias: true
            ),
        ]
    }

    private func ensureSlice3Profiles(_ gatewayId: String) -> [ProfileListEntry] {
        if let existing = slice3Storage.profilesByGateway[gatewayId] {
            return existing
        }
        let seeded = Self.defaultProfiles()
        slice3Storage.profilesByGateway[gatewayId] = seeded
        slice3Storage.soulByGateway[gatewayId] = ["default": "# Default Soul", "work": "# Work Soul"]
        return seeded
    }

    func profilesListRest(gatewayId: String) async throws -> [ProfileListEntry] {
        try record("profilesListRest \(gatewayId)")
        let delay = lock.withLock { slice3Storage.delay }
        if let delay { try? await Task.sleep(for: delay) }
        return lock.withLock { ensureSlice3Profiles(gatewayId) }
    }

    func profileCreateRest(gatewayId: String, req: ProfileRestCreateRequest) async throws -> ProfileRestCreateOutcome {
        try record("profileCreateRest \(gatewayId) \(req.name)")
        if req.name == "default" || !isValidProfileSlug(name: req.name) {
            throw HermesError.InvalidConfig(message: "Invalid profile name.")
        }
        return try lock.withLock {
            var list = ensureSlice3Profiles(gatewayId)
            if list.contains(where: { $0.name == req.name }) {
                throw HermesError.Rpc(code: 409, message: "Profile '\(req.name)' already exists.")
            }
            let entry = ProfileListEntry(
                name: req.name,
                path: "/home/ana/.hermes/profiles/\(req.name)",
                isDefault: false,
                model: req.model,
                provider: req.provider,
                hasEnv: false,
                skillCount: 0,
                gatewayRunning: false,
                description: "",
                descriptionAuto: false,
                displayName: "",
                botTitle: "",
                distributionName: nil,
                distributionVersion: nil,
                distributionSource: nil,
                hasAlias: !req.noAlias
            )
            list.append(entry)
            slice3Storage.profilesByGateway[gatewayId] = list
            let soulText = req.soul ?? ""
            if !soulText.isEmpty {
                slice3Storage.soulByGateway[gatewayId, default: [:]][req.name] = soulText
            }
            return ProfileRestCreateOutcome(ok: true, name: req.name, path: entry.path, soulSet: !soulText.isEmpty, warning: nil)
        }
    }

    func profileRename(gatewayId: String, name: String, newName: String) async throws -> ProfileRenameOutcome {
        try record("profileRename \(gatewayId) \(name) \(newName)")
        if name != "default" && (newName == "default" || !isValidProfileSlug(name: newName)) {
            throw HermesError.InvalidConfig(message: "Invalid target slug.")
        }
        return try lock.withLock {
            var list = ensureSlice3Profiles(gatewayId)
            guard let idx = list.firstIndex(where: { $0.name == name }) else {
                throw HermesError.Rpc(code: 404, message: "Profile '\(name)' not found.")
            }
            if name == "default" {
                list[idx].displayName = newName
                slice3Storage.profilesByGateway[gatewayId] = list
                return ProfileRenameOutcome(ok: true, oldName: "default", newName: "default", displayName: newName, path: list[idx].path)
            }
            if list.contains(where: { $0.name == newName }) {
                throw HermesError.Rpc(code: 409, message: "Profile '\(newName)' already exists.")
            }
            let oldPath = list[idx].path
            list[idx].name = newName
            list[idx].path = "/home/ana/.hermes/profiles/\(newName)"
            slice3Storage.profilesByGateway[gatewayId] = list
            if let oldSoul = slice3Storage.soulByGateway[gatewayId]?.removeValue(forKey: name) {
                slice3Storage.soulByGateway[gatewayId, default: [:]][newName] = oldSoul
            }
            return ProfileRenameOutcome(ok: true, oldName: name, newName: newName, displayName: "", path: oldPath)
        }
    }

    func profileSoulGet(gatewayId: String, name: String) async throws -> ProfileSoulDocument {
        try record("profileSoulGet \(gatewayId) \(name)")
        return try lock.withLock {
            let list = ensureSlice3Profiles(gatewayId)
            guard list.contains(where: { $0.name == name }) else {
                throw HermesError.Rpc(code: 404, message: "Profile '\(name)' not found.")
            }
            let content = slice3Storage.soulByGateway[gatewayId]?[name] ?? ""
            return ProfileSoulDocument(content: content, exists: !content.isEmpty)
        }
    }

    func profileSoulSet(gatewayId: String, name: String, content: String) async throws {
        try record("profileSoulSet \(gatewayId) \(name)")
        try lock.withLock {
            let list = ensureSlice3Profiles(gatewayId)
            guard list.contains(where: { $0.name == name }) else {
                throw HermesError.Rpc(code: 404, message: "Profile '\(name)' not found.")
            }
            slice3Storage.soulByGateway[gatewayId, default: [:]][name] = content
        }
    }

    func profileDescriptionSet(gatewayId: String, name: String, description: String) async throws {
        try record("profileDescriptionSet \(gatewayId) \(name)")
        try lock.withLock {
            var list = ensureSlice3Profiles(gatewayId)
            guard let idx = list.firstIndex(where: { $0.name == name }) else {
                throw HermesError.Rpc(code: 404, message: "Profile '\(name)' not found.")
            }
            list[idx].description = description
            list[idx].descriptionAuto = false
            slice3Storage.profilesByGateway[gatewayId] = list
        }
    }

    func profileModelSet(gatewayId: String, name: String, provider: String?, model: String?) async throws {
        try record("profileModelSet \(gatewayId) \(name)")
        try lock.withLock {
            var list = ensureSlice3Profiles(gatewayId)
            guard let idx = list.firstIndex(where: { $0.name == name }) else {
                throw HermesError.Rpc(code: 404, message: "Profile '\(name)' not found.")
            }
            list[idx].provider = provider
            list[idx].model = model
            slice3Storage.profilesByGateway[gatewayId] = list
        }
    }

    func profileDescribeAuto(gatewayId: String, name: String, overwrite: Bool) async throws -> ProfileDescribeAutoOutcome {
        try record("profileDescribeAuto \(gatewayId) \(name) overwrite=\(overwrite)")
        return try lock.withLock {
            var list = ensureSlice3Profiles(gatewayId)
            guard let idx = list.firstIndex(where: { $0.name == name }) else {
                throw HermesError.Rpc(code: 404, message: "Profile '\(name)' not found.")
            }
            if !list[idx].description.isEmpty && !overwrite {
                return ProfileDescribeAutoOutcome(ok: false, reason: "already_has_description", description: list[idx].description, descriptionAuto: list[idx].descriptionAuto)
            }
            let soul = slice3Storage.soulByGateway[gatewayId]?[name] ?? ""
            if soul.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                return ProfileDescribeAutoOutcome(ok: false, reason: "no_identity_files", description: list[idx].description, descriptionAuto: list[idx].descriptionAuto)
            }
            let summary = "Auto summary for \(name)"
            list[idx].description = summary
            list[idx].descriptionAuto = true
            slice3Storage.profilesByGateway[gatewayId] = list
            return ProfileDescribeAutoOutcome(ok: true, reason: nil, description: summary, descriptionAuto: true)
        }
    }

    func profileExport(gatewayId: String, name: String, output: String?, extraFiles: [String: String]) async throws -> ProfileExportOutcome {
        try record("profileExport \(gatewayId) \(name) extra=\(extraFiles.keys.sorted())")
        if let delay = settingsSlice3Delay { try? await Task.sleep(for: delay) }
        return ProfileExportOutcome(ok: true, archive: output ?? "/tmp/\(name).hermes-profile.tar.gz")
    }

    func profileImport(gatewayId: String, archive: String, name: String?) async throws -> ProfileImportOutcome {
        try record("profileImport \(gatewayId) \(archive)")
        let finalName = name ?? "imported"
        return lock.withLock {
            var list = ensureSlice3Profiles(gatewayId)
            let entry = ProfileListEntry(
                name: finalName,
                path: "/home/ana/.hermes/profiles/\(finalName)",
                isDefault: false,
                model: nil,
                provider: nil,
                hasEnv: false,
                skillCount: 0,
                gatewayRunning: false,
                description: "Imported",
                descriptionAuto: false,
                displayName: "",
                botTitle: "",
                distributionName: nil,
                distributionVersion: nil,
                distributionSource: nil,
                hasAlias: true
            )
            list.append(entry)
            slice3Storage.profilesByGateway[gatewayId] = list
            return ProfileImportOutcome(ok: true, name: finalName, path: entry.path)
        }
    }

    func profileSetupCommand(gatewayId: String, name: String) async throws -> String {
        try record("profileSetupCommand \(gatewayId) \(name)")
        return name == "default" ? "hermes setup" : "\(name) setup"
    }

    // MARK: Batch 8 Slice 4: Cron Manage & Blueprints

    var settingsSlice4Delay: Duration? {
        get { lock.withLock { slice4Storage.delay } }
        set { lock.withLock { slice4Storage.delay = newValue } }
    }

    /// How long a Run Now waits before it answers (the run's length).
    var cronRunNowDelay: Duration? {
        get { lock.withLock { slice4Storage.runNowDelay } }
        set { lock.withLock { slice4Storage.runNowDelay = newValue } }
    }

    /// The last `cronJobUpdate` patch.
    var lastCronUpdatePatch: CronJobUpdatePatch? {
        lock.withLock { slice4Storage.lastUpdatePatch }
    }

    private struct Slice4CronState {
        var delay: Duration?
        var runNowDelay: Duration?
        var lastUpdatePatch: CronJobUpdatePatch?
        var jobsByGateway: [String: [CronManageJob]] = [:]
        var nextJobIndex = 2
    }

    private var slice4Storage = Slice4CronState()

    private static func defaultManageJobs() -> [CronManageJob] {
        [
            CronManageJob(
                id: "cron-1",
                name: "Morning Summary",
                title: "Morning Summary",
                prompt: "Summarize unread triage items.",
                script: nil,
                noAgent: false,
                scheduleExpr: "0 9 * * *",
                scheduleDisplay: "Daily at 09:00",
                deliver: "local",
                failureDeliver: nil,
                model: "claude-sonnet-4",
                provider: "anthropic",
                baseUrl: nil,
                timezone: "UTC",
                catchUp: true,
                repeat: nil,
                enabled: true,
                state: "scheduled",
                nextRunAt: "2026-11-14T09:00:00Z",
                lastRunAt: nil,
                lastStatus: nil,
                lastError: nil,
                lastCancelReason: nil,
                latestExecution: nil,
                liveExecution: nil,
                profile: "default"
            ),
        ]
    }

    private func ensureSlice4Jobs(_ gatewayId: String) -> [CronManageJob] {
        if let existing = slice4Storage.jobsByGateway[gatewayId] {
            return existing
        }
        let seeded = Self.defaultManageJobs()
        slice4Storage.jobsByGateway[gatewayId] = seeded
        return seeded
    }

    func setSlice4JobExecution(gatewayId: String, jobId: String, execution: CronJobExecution?, cancelReason: String? = nil) {
        lock.withLock {
            var list = ensureSlice4Jobs(gatewayId)
            guard let idx = list.firstIndex(where: { $0.id == jobId }) else { return }
            list[idx].liveExecution = (execution?.status == "running" || execution?.status == "claimed") ? execution : nil
            if let execution {
                list[idx].latestExecution = execution
            }
            if let cancelReason {
                list[idx].lastCancelReason = cancelReason
            }
            slice4Storage.jobsByGateway[gatewayId] = list
        }
    }

    func cronManageJobs(gatewayId: String, profile: String?) async throws -> [CronManageJob] {
        try record("cronManageJobs \(gatewayId) \(profile ?? "all")")
        let delay = lock.withLock { slice4Storage.delay }
        if let delay { try? await Task.sleep(for: delay) }
        return lock.withLock {
            let list = ensureSlice4Jobs(gatewayId)
            guard let profile, !profile.isEmpty, profile != "all" else { return list }
            return list.filter { ($0.profile ?? "default") == profile }
        }
    }

    func cronManageJob(gatewayId: String, profile: String?, jobId: String) async throws -> CronManageJob {
        try record("cronManageJob \(gatewayId) \(jobId)")
        return try lock.withLock {
            guard let found = ensureSlice4Jobs(gatewayId).first(where: { $0.id == jobId }) else {
                throw HermesError.Rpc(code: 404, message: "Job not found")
            }
            return found
        }
    }

    func cronJobCreate(gatewayId: String, profile: String?, input: CronJobCreateInput) async throws -> CronManageJob {
        try record("cronJobCreate \(gatewayId) \(profile ?? "default")")
        if let err = validateCronEditor(prompt: input.prompt, schedule: input.schedule, script: input.script, noAgent: input.noAgent) {
            throw HermesError.InvalidConfig(message: err)
        }
        return lock.withLock {
            var list = ensureSlice4Jobs(gatewayId)
            let idx = slice4Storage.nextJobIndex
            slice4Storage.nextJobIndex += 1
            let id = "job-\(idx)"
            let trimmedName = input.name?.trimmingCharacters(in: .whitespacesAndNewlines)
            let title = (trimmedName?.isEmpty == false ? trimmedName : nil) ?? input.prompt
            let deliver = (input.deliver?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty == false)
                ? input.deliver!.trimmingCharacters(in: .whitespacesAndNewlines)
                : "local"
            let created = CronManageJob(
                id: id,
                name: trimmedName,
                title: title,
                prompt: input.prompt,
                script: input.script,
                noAgent: input.noAgent,
                scheduleExpr: input.schedule,
                scheduleDisplay: input.schedule,
                deliver: deliver,
                failureDeliver: nil,
                model: input.model,
                provider: input.provider,
                baseUrl: input.baseUrl,
                timezone: input.timezone,
                catchUp: input.catchUp,
                repeat: input.`repeat`,
                enabled: !input.paused,
                state: input.paused ? "paused" : "scheduled",
                nextRunAt: nil,
                lastRunAt: nil,
                lastStatus: nil,
                lastError: nil,
                lastCancelReason: nil,
                latestExecution: nil,
                liveExecution: nil,
                profile: profile ?? "default"
            )
            list.append(created)
            slice4Storage.jobsByGateway[gatewayId] = list
            return created
        }
    }

    func cronJobUpdate(gatewayId: String, profile: String?, jobId: String, patch: CronJobUpdatePatch) async throws -> CronManageJob {
        try record("cronJobUpdate \(gatewayId) \(jobId)")
        return try lock.withLock {
            slice4Storage.lastUpdatePatch = patch
            var list = ensureSlice4Jobs(gatewayId)
            guard let i = list.firstIndex(where: { $0.id == jobId }) else {
                throw HermesError.Rpc(code: 404, message: "Job not found")
            }
            if let name = patch.name {
                let clean = name.trimmingCharacters(in: .whitespacesAndNewlines)
                list[i].name = clean.isEmpty ? nil : clean
                list[i].title = clean.isEmpty ? list[i].prompt : clean
            }
            if let prompt = patch.prompt { list[i].prompt = prompt }
            if let schedule = patch.schedule {
                list[i].scheduleExpr = schedule
                list[i].scheduleDisplay = schedule
            }
            if let deliver = patch.deliver {
                let clean = deliver.trimmingCharacters(in: .whitespacesAndNewlines)
                list[i].deliver = clean.isEmpty ? "local" : clean
            }
            if patch.clearFailureDeliver { list[i].failureDeliver = nil }
            else if let v = patch.failureDeliver { list[i].failureDeliver = v }
            if patch.clearModel { list[i].model = nil }
            else if let v = patch.model { list[i].model = v }
            if patch.clearProvider { list[i].provider = nil }
            else if let v = patch.provider { list[i].provider = v }
            if patch.clearBaseUrl { list[i].baseUrl = nil }
            else if let v = patch.baseUrl { list[i].baseUrl = v }
            if patch.clearScript { list[i].script = nil }
            else if let v = patch.script { list[i].script = v }
            if let noAgent = patch.noAgent { list[i].noAgent = noAgent }
            if patch.clearTimezone { list[i].timezone = nil }
            else if let v = patch.timezone { list[i].timezone = v }
            if patch.clearCatchUp { list[i].catchUp = nil }
            else if let v = patch.catchUp { list[i].catchUp = v }
            if patch.clearRepeat { list[i].`repeat` = nil }
            else if let v = patch.`repeat` { list[i].`repeat` = v }
            if let enabled = patch.enabled {
                list[i].enabled = enabled
                list[i].state = enabled ? "scheduled" : "paused"
            }
            slice4Storage.jobsByGateway[gatewayId] = list
            return list[i]
        }
    }

    func cronDeliveryTargets(gatewayId: String, profile: String?) async throws -> [CronDeliveryTarget] {
        try record("cronDeliveryTargets \(gatewayId) \(profile ?? "default")")
        return [
            CronDeliveryTarget(id: "local", name: "Local (save only)", homeTargetSet: true, homeEnvVar: nil),
            CronDeliveryTarget(id: "telegram", name: "Telegram", homeTargetSet: true, homeEnvVar: "TELEGRAM_HOME_CHANNEL"),
            CronDeliveryTarget(id: "slack", name: "Slack", homeTargetSet: false, homeEnvVar: "SLACK_HOME_CHANNEL"),
        ]
    }

    func cronBlueprints(gatewayId: String, profile: String?) async throws -> [CronBlueprint] {
        try record("cronBlueprints \(gatewayId) \(profile ?? "default")")
        return [
            CronBlueprint(
                key: "morning-brief",
                title: "Morning Brief",
                description: "Daily inbox summary",
                category: "Daily",
                tags: ["brief"],
                fields: [
                    CronBlueprintField(name: "time", fieldType: "time", label: "Time", defaultValue: "08:00", options: [], optional: false, strict: true, help: "HH:MM"),
                    CronBlueprintField(name: "deliver", fieldType: "enum", label: "Deliver", defaultValue: "origin", options: ["origin", "local", "telegram", "slack"], optional: false, strict: true, help: ""),
                ],
                source: "builtin",
                plugin: nil,
                appUrl: "",
                command: "hermes cron blueprint morning-brief"
            ),
        ]
    }

    func cronBlueprintInstantiate(gatewayId: String, profile: String?, blueprintKey: String, values: [CronBlueprintSlotValue]) async throws -> CronManageJob {
        try record("cronBlueprintInstantiate \(gatewayId) \(blueprintKey)")
        let timeVal = values.first(where: { $0.name == "time" })?.value.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        if timeVal.isEmpty {
            throw HermesError.Rpc(code: 422, message: cleanBlueprintFieldError(detail: "422: Field 'time' is required"))
        }
        let rawDeliver = values.first(where: { $0.name == "deliver" })?.value.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        let deliver = (rawDeliver.isEmpty || rawDeliver == "origin") ? "local" : rawDeliver
        return lock.withLock {
            var list = ensureSlice4Jobs(gatewayId)
            let idx = slice4Storage.nextJobIndex
            slice4Storage.nextJobIndex += 1
            let job = CronManageJob(
                id: "bp-\(idx)",
                name: "Morning Brief",
                title: "Morning Brief",
                prompt: "Run morning brief at \(timeVal)",
                script: nil,
                noAgent: false,
                scheduleExpr: "0 8 * * *",
                scheduleDisplay: "Daily at \(timeVal)",
                deliver: deliver,
                failureDeliver: nil,
                model: nil,
                provider: nil,
                baseUrl: nil,
                timezone: nil,
                catchUp: nil,
                repeat: nil,
                enabled: true,
                state: "scheduled",
                nextRunAt: nil,
                lastRunAt: nil,
                lastStatus: nil,
                lastError: nil,
                lastCancelReason: nil,
                latestExecution: nil,
                liveExecution: nil,
                profile: profile ?? "default"
            )
            list.append(job)
            slice4Storage.jobsByGateway[gatewayId] = list
            return job
        }
    }

    func cronJobCancel(gatewayId: String, profile: String?, jobId: String) async throws -> CronCancelOutcome {
        try record("cronJobCancel \(gatewayId) \(jobId)")
        return try lock.withLock {
            var list = ensureSlice4Jobs(gatewayId)
            guard let i = list.firstIndex(where: { $0.id == jobId }) else {
                throw HermesError.Rpc(code: 404, message: "Job not found")
            }
            if let live = list[i].liveExecution {
                list[i].liveExecution = nil
                list[i].latestExecution = CronJobExecution(id: live.id, status: "cancelled", claimedAt: live.claimedAt, error: nil)
                list[i].lastCancelReason = "cancelled on request (Stop)"
                slice4Storage.jobsByGateway[gatewayId] = list
                return CronCancelOutcome(jobId: jobId, cancelled: true, executionId: live.id, detail: nil)
            }
            return CronCancelOutcome(jobId: jobId, cancelled: false, executionId: nil, detail: "No execution in flight")
        }
    }

    // MARK: Batch 8 Slice 5: Memory, Curator & Delegation Routing

    var settingsSlice5Delay: Duration? {
        get { lock.withLock { slice5Storage.delay } }
        set { lock.withLock { slice5Storage.delay = newValue } }
    }

    var fakeMemorySubmittedValues: [MemoryProviderConfigValue] {
        lock.withLock { slice5Storage.lastSubmittedConfigValues }
    }

    func setFakeMemoryOAuthSequence(_ statuses: [MemoryProviderOAuthStatus?], provider: String = "honcho") {
        lock.withLock {
            slice5Storage.oauthPollSequence[provider] = statuses
        }
    }

    func setFakeMemoryMissingRoute(_ unavailable: Bool) {
        lock.withLock { slice5Storage.memoryUnavailable = unavailable }
    }

    /// What `oauth/start` answers; `nil` keeps the plain pending reply.
    func setFakeMemoryOAuthStart(_ status: MemoryProviderOAuthStatus?) {
        lock.withLock { slice5Storage.oauthStartStatus = status }
    }

    private struct Slice5MemoryDelegationState {
        var delay: Duration?
        var memoryUnavailable = false
        var activeMemoryProviderByGateway: [String: String] = [:]
        var memoryBytesByGateway: [String: (memory: UInt64, user: UInt64)] = [:]
        var providerFieldValuesByGateway: [String: [String: String]] = [:]
        var secretSetByGateway: [String: Set<String>] = [:]
        var lastSubmittedConfigValues: [MemoryProviderConfigValue] = []
        var curatorPausedByGateway: [String: Bool] = [:]
        var curatorLastRunAtByGateway: [String: String] = [:]
        var oauthPollSequence: [String: [MemoryProviderOAuthStatus?]] = [:]
        var oauthStartStatus: MemoryProviderOAuthStatus?
        var oauthConnectedByProvider: [String: Bool] = [:]
        var backendByGateway: [String: String] = [:]
        var modelRoutesByGateway: [String: [DelegationModelRoute]] = [:]
        var modelDefaultByGateway: [String: String?] = [:]
        var profileRoutesByGateway: [String: [DelegationProfileRoute]] = [:]
        var profileDefaultByGateway: [String: String?] = [:]
        var delegationPausedByGateway: [String: Bool] = [:]
    }

    private var slice5Storage = Slice5MemoryDelegationState()

    struct Slice6MessagingWebhooksState {
        var delay: Duration?
        var messagingUnavailable = false
        var webhooksUnavailable = false
        var hotServed = false
        var platformConflictError: String?
        var pairingLockoutError: String?
        var platformsByScope: [String: [MessagingPlatformInfo]] = [:]
        var submittedEnvByPlatform: [String: [MessagingPlatformEnvUpdate]] = [:]
        var pairingByScope: [String: PairingState] = [:]
        var relayByScope: [String: RelayLinksState] = [:]
        var relayPollSequence: [String: [RelayLinkCodeState]] = [:]
        /// An `inactive` poll adds the linked account (the code was used) unless this is off (it expired).
        var relayRedeemsCode = true
        var telegramPollSequence: [String: [TelegramOnboardingStatus]] = [:]
        var telegramExpiredOnStatus = false
        /// The gateway pruned the pairing (`_telegram_record_or_404`, `messaging.py:855-861`).
        var telegramNotFoundOnStatus = false
        var telegramExpiresAt = "2099-01-01T00:00:00Z"
        var webhooksByScope: [String: WebhooksState] = [:]
        var webhookNeedsRestart = true
    }

    private var slice6Storage = Slice6MessagingWebhooksState()

    private struct Slice7VaultBillingState {
        var delay: Duration?
        var oldGatewayError: HermesError?
        var vaultItemsByScope: [String: [VaultItem]] = [:]
        var vaultSourcesByScope: [String: [VaultSource]] = [:]
        var nextVaultSeq = 2
        var expectedPasswords: [String: String] = ["bitwarden": "correct-bw-pw"]
        var billingByScope: [String: BillingState] = [:]
        var subscriptionByScope: [String: SubscriptionState] = [:]
        var requireStepUpByScope: [String: Bool] = [:]
        /// One-shot `subscription.upgrade` status ("" = none sent); the plan changes only on "upgraded".
        var upgradeStatusByScope: [String: String] = [:]
        /// Answers for the next `billingChargeStatus` reads, in order, before the normal flow.
        var chargeStatusScript: [BillingChargeStatus] = []
        var chargePolls: [String: Int] = [:]
        var chargeAmounts: [String: String] = [:]
        var chargeIdempotencyKeys: [String: String] = [:]
        var nextChargeSeq = 1
        var chargeCallKeys: [String] = []
        var upgradeCallKeys: [String] = []
    }

    private var slice7Storage = Slice7VaultBillingState()

    private func maybeSleepSlice7() async {
        let d = lock.withLock { slice7Storage.delay }
        if let d {
            try? await Task.sleep(for: d)
        }
    }

    func configureSlice7Delay(_ delay: Duration?) {
        lock.withLock { slice7Storage.delay = delay }
    }

    func configureSlice7OldGatewayError(_ error: HermesError?) {
        lock.withLock { slice7Storage.oldGatewayError = error }
    }

    func configureSlice7FreeTier(gatewayId: String, profile: String?) {
        lock.withLock {
            let key = scopeKey(gatewayId, profile)
            slice7Storage.billingByScope[key] = BillingState(
                ok: true, loggedIn: false, freeTierAccount: true, freeTierModel: "nous/hermes-free",
                orgName: nil, orgSlug: nil, role: nil, isAdmin: false, canChangePlan: false,
                canCharge: false, balanceUsd: nil, balanceDisplay: nil, cliBillingEnabled: false,
                chargePresets: [], chargePresetsDisplay: [], minUsd: nil, maxUsd: nil,
                card: nil, paymentMethod: nil, monthlyCap: nil, autoReload: nil,
                keepGoingOnCredits: nil, portalUrl: nil, error: nil, usage: nil, planUsage: nil
            )
            slice7Storage.subscriptionByScope[key] = SubscriptionState(
                ok: true, loggedIn: false, isAdmin: false, canChangePlan: false,
                orgName: nil, orgId: nil, role: nil, context: nil, current: nil, tiers: [],
                portalUrl: nil, error: nil, usage: nil, planUsage: nil
            )
        }
    }

    func configureSlice7LinkAccount(gatewayId: String, profile: String?, requireStepUp: Bool) {
        lock.withLock {
            let key = scopeKey(gatewayId, profile)
            slice7Storage.requireStepUpByScope[key] = requireStepUp
            slice7Storage.billingByScope[key] = BillingState(
                ok: true, loggedIn: true, freeTierAccount: false, freeTierModel: nil,
                orgName: "Hermes Labs", orgSlug: "hermes-labs", role: "admin", isAdmin: true,
                canChangePlan: true, canCharge: true, balanceUsd: "12.50", balanceDisplay: "$12.50",
                cliBillingEnabled: true, chargePresets: ["10", "25", "50"], chargePresetsDisplay: ["$10", "$25", "$50"],
                minUsd: "5", maxUsd: "2000", card: nil,
                paymentMethod: BillingPaymentMethod(kind: "link", brand: nil, last4: nil, wallet: nil, email: "ada@example.org", rawKind: nil, resolvedVia: "stripe"),
                monthlyCap: BillingMonthlyCap(limitUsd: "200", limitDisplay: "$200.00", spentThisMonthUsd: "10.00", spentDisplay: "$10.00", isDefaultCeiling: false),
                autoReload: BillingAutoReload(enabled: false, thresholdUsd: "10", thresholdDisplay: "$10", reloadToUsd: "50", reloadToDisplay: "$50", card: BillingAutoReloadCard(kind: "default_card", paymentMethodId: nil, brand: nil, last4: nil)),
                keepGoingOnCredits: false, portalUrl: "https://portal.nousresearch.com/billing",
                error: nil, usage: nil, planUsage: nil
            )
        }
    }

    func configureSlice7UpgradeRecovery(gatewayId: String, profile: String?, requiresRecovery: Bool) {
        configureSlice7UpgradeStatus(gatewayId: gatewayId, profile: profile, status: requiresRecovery ? "requires_action" : nil)
    }

    func configureSlice7UpgradeStatus(gatewayId: String, profile: String?, status: String?) {
        lock.withLock {
            slice7Storage.upgradeStatusByScope[scopeKey(gatewayId, profile)] = status
        }
    }

    /// Every `billing:manage` call on this scope answers `insufficient_scope` until `billingStepUp`.
    func configureSlice7RequireStepUp(gatewayId: String, profile: String?) {
        lock.withLock {
            slice7Storage.requireStepUpByScope[scopeKey(gatewayId, profile)] = true
        }
    }

    func configureSlice7ChargeStatusScript(_ script: [BillingChargeStatus]) {
        lock.withLock { slice7Storage.chargeStatusScript = script }
    }

    private func slice7StepUpRefusal(_ key: String) -> BillingMutationOutcome? {
        guard slice7Storage.requireStepUpByScope[key] == true else { return nil }
        return BillingMutationOutcome(
            ok: false, error: "insufficient_scope", message: "Authorize billing scope in browser.",
            portalUrl: nil, retryAfter: nil, actor: nil, code: nil, recovery: nil
        )
    }

    func slice7ChargeIdempotencyKeys() -> [String] {
        lock.withLock { slice7Storage.chargeCallKeys }
    }

    private func maybeSleepSlice6() async {
        let d = lock.withLock { slice6Storage.delay }
        if let d {
            try? await Task.sleep(for: d)
        }
    }

    func configureSlice6Delay(_ delay: Duration?) {
        lock.withLock { slice6Storage.delay = delay }
    }

    func configureSlice6MessagingConflict(_ message: String?) {
        lock.withLock { slice6Storage.platformConflictError = message }
    }

    func configureSlice6PairingLockout(_ message: String?) {
        lock.withLock { slice6Storage.pairingLockoutError = message }
    }

    func configureSlice6RelayPortalMode(gatewayId: String, profile: String?, portalUrl: String?) {
        lock.withLock {
            let key = scopeKey(gatewayId, profile)
            slice6Storage.relayByScope[key] = RelayLinksState(
                managedBy: "portal",
                portalUrl: portalUrl,
                platforms: []
            )
        }
    }

    func configureSlice6RelayGatewayMode(
        gatewayId: String,
        profile: String?,
        pollStates: [RelayLinkCodeState],
        redeemsCode: Bool = true
    ) {
        lock.withLock {
            slice6Storage.relayRedeemsCode = redeemsCode
            let key = scopeKey(gatewayId, profile)
            slice6Storage.relayByScope[key] = RelayLinksState(
                managedBy: "gateway",
                portalUrl: nil,
                platforms: [
                    RelayPlatformLinks(platform: "telegram", botUrl: "https://t.me/hermes_relay_bot", accounts: []),
                ]
            )
            slice6Storage.relayPollSequence[key] = pollStates
        }
    }

    func configureSlice6TelegramPollSequence(
        pairingId: String,
        statuses: [TelegramOnboardingStatus],
        expireOnPoll: Bool = false,
        notFoundOnPoll: Bool = false,
        expiresAt: String = "2099-01-01T00:00:00Z"
    ) {
        lock.withLock {
            slice6Storage.telegramPollSequence[pairingId] = statuses
            slice6Storage.telegramExpiredOnStatus = expireOnPoll
            slice6Storage.telegramNotFoundOnStatus = notFoundOnPoll
            slice6Storage.telegramExpiresAt = expiresAt
        }
    }

    func configureSlice6WebhooksUnavailable(_ unavailable: Bool) {
        lock.withLock { slice6Storage.webhooksUnavailable = unavailable }
    }

    func fakeMessagingSubmittedEnv(platformId: String) -> [MessagingPlatformEnvUpdate] {
        lock.withLock { slice6Storage.submittedEnvByPlatform[platformId] ?? [] }
    }

    private static func defaultMessagingPlatforms() -> [MessagingPlatformInfo] {
        [
            MessagingPlatformInfo(
                id: "telegram",
                name: "Telegram",
                description: "Telegram Bot API adapter",
                docsUrl: "https://docs.example.com/messaging/telegram",
                enabled: true,
                configured: true,
                gatewayRunning: true,
                state: "connected",
                errorCode: nil,
                errorMessage: nil,
                ingressUrl: "https://gw.example.com/webhooks/telegram",
                supportsPairing: true,
                relayFronted: true,
                envVars: [
                    MessagingEnvVarInfo(
                        key: "TELEGRAM_BOT_TOKEN",
                        label: "Bot Token",
                        description: "BotFather token",
                        url: "https://core.telegram.org/bots",
                        required: true,
                        advanced: false,
                        isPassword: true,
                        isList: false,
                        isSet: true,
                        value: "",
                        redactedPreview: "1234••••90"
                    ),
                    MessagingEnvVarInfo(
                        key: "TELEGRAM_ALLOWED_USERS",
                        label: "Allowed Users",
                        description: "Comma-separated Telegram user IDs",
                        url: nil,
                        required: false,
                        advanced: false,
                        isPassword: false,
                        isList: true,
                        isSet: true,
                        value: "111111,222222",
                        redactedPreview: nil
                    ),
                    MessagingEnvVarInfo(
                        key: "TELEGRAM_PROXY_URL",
                        label: "Proxy URL",
                        description: "Optional outbound proxy",
                        url: nil,
                        required: false,
                        advanced: true,
                        isPassword: false,
                        isList: false,
                        isSet: false,
                        value: "",
                        redactedPreview: nil
                    ),
                ]
            ),
        ]
    }

    private func maybeSleepSlice5() async {
        let d = lock.withLock { slice5Storage.delay }
        if let d {
            try? await Task.sleep(for: d)
        }
    }

    private static func defaultDelegationRoutes() -> [DelegationModelRoute] {
        [
            DelegationModelRoute(
                name: "fast-worker",
                originalName: nil,
                description: "Fast summarization subagent",
                provider: "openai",
                model: "gpt-4o-mini",
                baseUrl: nil,
                apiMode: nil,
                reasoningEffort: nil,
                serviceTier: nil,
                daybreak: nil,
                apiKeyPreview: "sk-••••99",
                newApiKey: nil,
                preservedExtraJson: "{\"plugin_flag\":true}"
            ),
        ]
    }

    func memoryStatus(gatewayId: String, profile: String?) async throws -> MemoryStatus {
        try record("memoryStatus \(gatewayId) \(profile ?? "default")")
        await maybeSleepSlice5()
        return try lock.withLock {
            if slice5Storage.memoryUnavailable {
                throw HermesError.Unavailable(message: "Gateway is too old to inspect memory providers.")
            }
            let key = scopeKey(gatewayId, profile)
            let active = slice5Storage.activeMemoryProviderByGateway[key] ?? ""
            let sizes = slice5Storage.memoryBytesByGateway[key] ?? (memory: 4096, user: 1024)
            let secrets = slice5Storage.secretSetByGateway[key] ?? ["honcho:api_key"]
            let honchoConfigured = secrets.contains("honcho:api_key")
            return MemoryStatus(
                active: active,
                providers: [
                    MemoryProviderSummary(
                        name: "honcho",
                        description: "Honcho semantic long-term memory",
                        available: true,
                        configured: honchoConfigured,
                        status: honchoConfigured ? "ready" : "needs_config"
                    ),
                    MemoryProviderSummary(
                        name: "mem0",
                        description: "Mem0 external store",
                        available: true,
                        configured: false,
                        status: "needs_config"
                    ),
                ],
                memoryBytes: sizes.memory,
                userBytes: sizes.user
            )
        }
    }

    func memorySetProvider(gatewayId: String, profile: String?, provider: String) async throws -> String {
        try record("memorySetProvider \(gatewayId) \(provider)")
        await maybeSleepSlice5()
        return lock.withLock {
            let trimmed = provider.trimmingCharacters(in: .whitespacesAndNewlines)
            let normalized = isExternalMemoryProvider(provider: trimmed) ? trimmed : ""
            let key = scopeKey(gatewayId, profile)
            slice5Storage.activeMemoryProviderByGateway[key] = normalized
            return normalized
        }
    }

    func memoryReset(gatewayId: String, profile: String?, target: String) async throws -> MemoryResetOutcome {
        try record("memoryReset \(gatewayId) \(target)")
        let valid = try validateMemoryResetTarget(target: target)
        await maybeSleepSlice5()
        return lock.withLock {
            let key = scopeKey(gatewayId, profile)
            var sizes = slice5Storage.memoryBytesByGateway[key] ?? (memory: 4096, user: 1024)
            var deleted: [String] = []
            if valid == "memory" || valid == "all" {
                if sizes.memory > 0 { deleted.append("MEMORY.md") }
                sizes.memory = 0
            }
            if valid == "user" || valid == "all" {
                if sizes.user > 0 { deleted.append("USER.md") }
                sizes.user = 0
            }
            slice5Storage.memoryBytesByGateway[key] = sizes
            return MemoryResetOutcome(ok: true, deleted: deleted)
        }
    }

    func curatorStatus(gatewayId: String, profile: String?) async throws -> CuratorStatus {
        try record("curatorStatus \(gatewayId)")
        await maybeSleepSlice5()
        return lock.withLock {
            let key = scopeKey(gatewayId, profile)
            return CuratorStatus(
                enabled: true,
                paused: slice5Storage.curatorPausedByGateway[key] ?? false,
                intervalHours: 6.0,
                lastRunAt: slice5Storage.curatorLastRunAtByGateway[key],
                minIdleHours: 2.0,
                staleAfterDays: 30.0,
                archiveAfterDays: 90.0
            )
        }
    }

    func curatorSetPaused(gatewayId: String, profile: String?, paused: Bool) async throws -> Bool {
        try record("curatorSetPaused \(gatewayId) \(paused)")
        await maybeSleepSlice5()
        return lock.withLock {
            let key = scopeKey(gatewayId, profile)
            slice5Storage.curatorPausedByGateway[key] = paused
            return paused
        }
    }

    func curatorRun(gatewayId: String, profile: String?) async throws -> CuratorRunOutcome {
        try record("curatorRun \(gatewayId)")
        await maybeSleepSlice5()
        return lock.withLock {
            let key = scopeKey(gatewayId, profile)
            slice5Storage.curatorLastRunAtByGateway[key] = "2026-11-13T09:15:00Z"
            return CuratorRunOutcome(ok: true, pid: 4242, name: "curator-\(profile ?? "default")")
        }
    }

    func memoryProviderConfig(gatewayId: String, name: String, profile: String?) async throws -> MemoryProviderConfig {
        try record("memoryProviderConfig \(gatewayId) \(name)")
        if let gate = memoryProviderConfigGate { await gate(name) }
        await maybeSleepSlice5()
        return try lock.withLock {
            guard name == "honcho" || name == "mem0" else {
                throw HermesError.Rpc(code: 404, message: "Unknown memory provider '\(name)'")
            }
            let key = scopeKey(gatewayId, profile)
            let values = slice5Storage.providerFieldValuesByGateway[key] ?? [:]
            let secrets = slice5Storage.secretSetByGateway[key] ?? ["honcho:api_key"]
            return MemoryProviderConfig(
                name: name,
                label: name == "honcho" ? "Honcho" : "Mem0",
                docsUrl: "https://docs.example.com/memory/\(name)",
                fields: [
                    MemoryProviderField(
                        key: "workspace_id",
                        kind: "text",
                        label: "Workspace ID",
                        description: "Workspace slug",
                        info: nil,
                        group: "General",
                        inline: false,
                        isSet: values["\(name):workspace_id"] != nil,
                        placeholder: "default",
                        value: values["\(name):workspace_id"] ?? "main-ws",
                        options: []
                    ),
                    MemoryProviderField(
                        key: "api_key",
                        kind: "secret",
                        label: "API Key",
                        description: "Write-only credential",
                        info: nil,
                        group: "Credentials",
                        inline: false,
                        isSet: secrets.contains("\(name):api_key"),
                        placeholder: "hnc_...",
                        value: "",
                        options: []
                    ),
                ]
            )
        }
    }

    func memoryProviderConfigSave(gatewayId: String, name: String, profile: String?, values: [MemoryProviderConfigValue]) async throws {
        try record("memoryProviderConfigSave \(gatewayId) \(name) keys=\(values.map(\.key).sorted().joined(separator: ","))")
        await maybeSleepSlice5()
        lock.withLock {
            let key = scopeKey(gatewayId, profile)
            var stored = slice5Storage.providerFieldValuesByGateway[key] ?? [:]
            var secrets = slice5Storage.secretSetByGateway[key] ?? ["honcho:api_key"]
            for entry in values {
                let trimmed = entry.value.trimmingCharacters(in: .whitespacesAndNewlines)
                if entry.key == "api_key" {
                    // A blank secret is dropped, never cleared (`memory_providers.py:134-137`).
                    if !trimmed.isEmpty {
                        secrets.insert("\(name):api_key")
                    }
                } else if trimmed.isEmpty {
                    // A blank non-secret clears the key back to its default (`memory_providers.py:87-88`).
                    stored.removeValue(forKey: "\(name):\(entry.key)")
                } else {
                    stored["\(name):\(entry.key)"] = entry.value
                }
            }
            slice5Storage.providerFieldValuesByGateway[key] = stored
            slice5Storage.secretSetByGateway[key] = secrets
            slice5Storage.lastSubmittedConfigValues = values
            // Any declared save makes the provider active (`memory_providers.py:300-305`).
            slice5Storage.activeMemoryProviderByGateway[key] = name
        }
    }

    func memoryProviderOauthStatus(gatewayId: String, provider: String, profile: String?) async throws -> MemoryProviderOAuthStatus? {
        try record("memoryProviderOauthStatus \(gatewayId) \(provider)")
        await maybeSleepSlice5()
        return lock.withLock {
            if provider != "honcho" {
                return nil
            }
            if var seq = slice5Storage.oauthPollSequence[provider], !seq.isEmpty {
                let next = seq.removeFirst()
                slice5Storage.oauthPollSequence[provider] = seq
                if next?.state == "connected" {
                    slice5Storage.oauthConnectedByProvider[provider] = true
                }
                return next
            }
            let oauth = slice5Storage.oauthConnectedByProvider[provider] ?? false
            let secrets = slice5Storage.secretSetByGateway[scopeKey(gatewayId, profile)] ?? ["honcho:api_key"]
            let apiKey = secrets.contains("\(provider):api_key")
            // `connected` is also true for a stored API key (`connect.tsx:129`).
            return MemoryProviderOAuthStatus(
                connected: oauth || apiKey,
                state: oauth ? "connected" : "idle",
                auth: oauth ? "oauth" : (apiKey ? "apikey" : nil),
                detail: oauth ? "Authorized" : "Ready to connect"
            )
        }
    }

    func memoryProviderOauthStart(gatewayId: String, provider: String, profile: String?) async throws -> MemoryProviderOAuthStatus {
        try record("memoryProviderOauthStart \(gatewayId) \(provider)")
        await maybeSleepSlice5()
        return lock.withLock {
            slice5Storage.oauthStartStatus ?? MemoryProviderOAuthStatus(
                connected: false,
                state: "pending",
                auth: nil,
                detail: "Waiting for loopback callback"
            )
        }
    }

    func delegationRouting(gatewayId: String, profile: String?) async throws -> DelegationRoutingState {
        try record("delegationRouting \(gatewayId) \(profile ?? "default")")
        await maybeSleepSlice5()
        return lock.withLock {
            let key = scopeKey(gatewayId, profile)
            let configured = slice5Storage.backendByGateway[key] ?? "builtin"
            let modelRoutes = slice5Storage.modelRoutesByGateway[key] ?? Self.defaultDelegationRoutes()
            let modelDefault = slice5Storage.modelDefaultByGateway[key] ?? modelRoutes.first?.name
            let profileRoutes = slice5Storage.profileRoutesByGateway[key] ?? [
                DelegationProfileRoute(name: "researcher", description: "Deep code inspection profile")
            ]
            let profileDefault = slice5Storage.profileDefaultByGateway[key] ?? "researcher"
            return DelegationRoutingState(
                configured: configured,
                blockedReason: nil,
                backends: [
                    DelegationBackendInfo(
                        name: "builtin",
                        label: "Built-in Subagents",
                        description: "Use Hermes native delegation",
                        available: true,
                        reason: nil,
                        builtin: true,
                        routeKeys: ["model", "profile"]
                    ),
                    DelegationBackendInfo(
                        name: "crew",
                        label: "Crew Backend",
                        description: "External crew runner",
                        available: true,
                        reason: nil,
                        builtin: false,
                        routeKeys: ["model"]
                    ),
                ],
                modelOptions: modelRoutes,
                modelDefault: modelDefault,
                profileRoutes: profileRoutes,
                profileDefault: profileDefault,
                profiles: ["default", "researcher", "reviewer"]
            )
        }
    }

    func delegationSetBackend(gatewayId: String, profile: String?, backend: String) async throws -> String {
        try record("delegationSetBackend \(gatewayId) \(backend)")
        await maybeSleepSlice5()
        return lock.withLock {
            let key = scopeKey(gatewayId, profile)
            slice5Storage.backendByGateway[key] = backend
            return backend
        }
    }

    func delegationSaveModelMap(gatewayId: String, profile: String?, options: [DelegationModelRoute], defaultRoute: String?) async throws -> DelegationModelMapSaveOutcome {
        try record("delegationSaveModelMap \(gatewayId) count=\(options.count)")
        await maybeSleepSlice5()
        return lock.withLock {
            let key = scopeKey(gatewayId, profile)
            let previous = slice5Storage.modelRoutesByGateway[key] ?? Self.defaultDelegationRoutes()
            let saved = options.map { route in
                let prev = previous.first(where: { $0.name == (route.originalName ?? route.name) })
                let nextPreview: String?
                if let newKey = route.newApiKey, !newKey.isEmpty {
                    let suffix = String(newKey.suffix(2))
                    nextPreview = "sk-••••\(suffix)"
                } else {
                    nextPreview = route.apiKeyPreview ?? prev?.apiKeyPreview
                }
                return DelegationModelRoute(
                    name: route.name,
                    originalName: nil,
                    description: route.description,
                    provider: route.provider,
                    model: route.model,
                    baseUrl: route.baseUrl,
                    apiMode: route.apiMode,
                    reasoningEffort: route.reasoningEffort,
                    serviceTier: route.serviceTier,
                    daybreak: route.daybreak,
                    apiKeyPreview: nextPreview,
                    newApiKey: nil,
                    preservedExtraJson: route.preservedExtraJson ?? prev?.preservedExtraJson
                )
            }
            slice5Storage.modelRoutesByGateway[key] = saved
            slice5Storage.modelDefaultByGateway[key] = defaultRoute
            return DelegationModelMapSaveOutcome(options: saved, defaultRoute: defaultRoute)
        }
    }

    func delegationSaveProfileRoutes(gatewayId: String, profile: String?, routes: [DelegationProfileRoute], defaultProfile: String?) async throws -> DelegationProfileRoutesSaveOutcome {
        try record("delegationSaveProfileRoutes \(gatewayId) count=\(routes.count)")
        await maybeSleepSlice5()
        return lock.withLock {
            let key = scopeKey(gatewayId, profile)
            slice5Storage.profileRoutesByGateway[key] = routes
            slice5Storage.profileDefaultByGateway[key] = defaultProfile
            return DelegationProfileRoutesSaveOutcome(routes: routes, defaultProfile: defaultProfile)
        }
    }

    func delegationStatus(gatewayId: String, profile: String?) async throws -> DelegationLiveStatus {
        try record("delegationStatus \(gatewayId)")
        await maybeSleepSlice5()
        return lock.withLock {
            let key = scopeKey(gatewayId, profile)
            return DelegationLiveStatus(
                paused: slice5Storage.delegationPausedByGateway[key] ?? false,
                maxSpawnDepth: 2,
                maxConcurrentChildren: 4,
                active: [
                    DelegationActiveSubagent(
                        subagentId: "sub-1",
                        parentId: nil,
                        depth: 1,
                        goal: "Audit tests",
                        status: "running",
                        model: "gpt-4o-mini",
                        toolCount: 3,
                        lastTool: "grep"
                    ),
                ]
            )
        }
    }

    func delegationSetPaused(gatewayId: String, profile: String?, paused: Bool) async throws -> Bool {
        try record("delegationSetPaused \(gatewayId) \(paused)")
        await maybeSleepSlice5()
        return lock.withLock {
            let key = scopeKey(gatewayId, profile)
            slice5Storage.delegationPausedByGateway[key] = paused
            return paused
        }
    }

    // MARK: - Slice 6: Messaging, Relay, Telegram QR, Pairing & Webhooks

    func messagingPlatformsList(gatewayId: String, profile: String?) async throws -> [MessagingPlatformInfo] {
        try record("messagingPlatformsList \(gatewayId) \(profile ?? "default")")
        await maybeSleepSlice6()
        return try lock.withLock {
            if slice6Storage.messagingUnavailable {
                throw HermesError.Unavailable(message: "Gateway is too old for messaging platforms.")
            }
            let key = scopeKey(gatewayId, profile)
            let list = slice6Storage.platformsByScope[key] ?? Self.defaultMessagingPlatforms()
            slice6Storage.platformsByScope[key] = list
            return list
        }
    }

    func messagingPlatformUpdate(
        gatewayId: String,
        platformId: String,
        profile: String?,
        enabled: Bool?,
        env: [MessagingPlatformEnvUpdate],
        clearEnv: [String]
    ) async throws -> MessagingPlatformUpdateResult {
        try record("messagingPlatformUpdate \(gatewayId) \(platformId)")
        await maybeSleepSlice6()
        return try lock.withLock {
            if let conflict = slice6Storage.platformConflictError {
                throw HermesError.Rpc(code: 409, message: conflict)
            }
            let key = scopeKey(gatewayId, profile)
            var list = slice6Storage.platformsByScope[key] ?? Self.defaultMessagingPlatforms()
            slice6Storage.submittedEnvByPlatform[platformId] = env

            if let idx = list.firstIndex(where: { $0.id == platformId }) {
                var platform = list[idx]
                if let enabled {
                    platform.enabled = enabled
                }
                for item in env {
                    if let vIdx = platform.envVars.firstIndex(where: { $0.key == item.key }) {
                        platform.envVars[vIdx].isSet = true
                        if platform.envVars[vIdx].isPassword {
                            platform.envVars[vIdx].value = ""
                            platform.envVars[vIdx].redactedPreview = "••••set"
                        } else {
                            platform.envVars[vIdx].value = item.value
                        }
                    }
                }
                for clearedKey in clearEnv {
                    if let vIdx = platform.envVars.firstIndex(where: { $0.key == clearedKey }) {
                        platform.envVars[vIdx].isSet = false
                        platform.envVars[vIdx].value = ""
                        platform.envVars[vIdx].redactedPreview = nil
                    }
                }
                list[idx] = platform
                slice6Storage.platformsByScope[key] = list
            }
            return MessagingPlatformUpdateResult(
                ok: true,
                platform: platformId,
                hotServed: slice6Storage.hotServed
            )
        }
    }

    func messagingPlatformTest(gatewayId: String, platformId: String, profile: String?) async throws -> MessagingPlatformTestResult {
        try record("messagingPlatformTest \(gatewayId) \(platformId)")
        await maybeSleepSlice6()
        return MessagingPlatformTestResult(
            ok: true,
            state: "connected",
            message: "Bot verified (@hermes_bot)",
            authPosture: "allowlist"
        )
    }

    func messagingRelayLinks(gatewayId: String, profile: String?) async throws -> RelayLinksState {
        try record("messagingRelayLinks \(gatewayId) \(profile ?? "default")")
        await maybeSleepSlice6()
        return lock.withLock {
            let key = scopeKey(gatewayId, profile)
            return slice6Storage.relayByScope[key] ?? RelayLinksState(
                managedBy: "gateway",
                portalUrl: nil,
                platforms: [
                    RelayPlatformLinks(
                        platform: "telegram",
                        botUrl: "https://t.me/hermes_relay_bot",
                        accounts: []
                    ),
                ]
            )
        }
    }

    func messagingRelayRequestLink(gatewayId: String, platform: String, profile: String?) async throws -> RelayLinkCode {
        try record("messagingRelayRequestLink \(gatewayId) \(platform)")
        await maybeSleepSlice6()
        return RelayLinkCode(
            code: "LINK-1234",
            command: "/link LINK-1234",
            botUrl: "https://t.me/hermes_relay_bot?start=LINK-1234",
            expiresAt: "2099-01-01T00:00:00Z",
            platform: platform
        )
    }

    func messagingRelayLinkState(gatewayId: String, code: String, profile: String?) async throws -> RelayLinkCodeState {
        try record("messagingRelayLinkState \(gatewayId) \(code)")
        await maybeSleepSlice6()
        return lock.withLock {
            let key = scopeKey(gatewayId, profile)
            // Upstream answers `pending`, `inactive` (used or expired) or `refused` (`types/hermes.ts:415-419`);
            // a redeemed code shows only as a new account in `GET /api/messaging/relay`.
            var seq = slice6Storage.relayPollSequence[key] ?? [RelayLinkCodeState(code: code, state: "inactive")]
            let next = seq.isEmpty ? RelayLinkCodeState(code: code, state: "inactive") : seq.removeFirst()
            slice6Storage.relayPollSequence[key] = seq
            if next.state == "inactive" && slice6Storage.relayRedeemsCode {
                let linkedAccount = RelayLinkedAccount(
                    platform: "telegram",
                    platformUserId: "445566",
                    displayName: "Relay User",
                    username: "relayuser",
                    linkedAt: "2026-11-13T10:00:00Z"
                )
                slice6Storage.relayByScope[key] = RelayLinksState(
                    managedBy: "gateway",
                    portalUrl: nil,
                    platforms: [
                        RelayPlatformLinks(platform: "telegram", botUrl: "https://t.me/hermes_relay_bot", accounts: [linkedAccount]),
                    ]
                )
            }
            return next
        }
    }

    func messagingRelayUnlink(gatewayId: String, platform: String, platformUserId: String, profile: String?) async throws -> Bool {
        try record("messagingRelayUnlink \(gatewayId) \(platform) \(platformUserId)")
        await maybeSleepSlice6()
        return lock.withLock {
            let key = scopeKey(gatewayId, profile)
            if var state = slice6Storage.relayByScope[key] {
                for idx in state.platforms.indices {
                    state.platforms[idx].accounts.removeAll(where: { $0.platformUserId == platformUserId })
                }
                slice6Storage.relayByScope[key] = state
            }
            return true
        }
    }

    func telegramOnboardingStart(gatewayId: String, botName: String?, profile: String?) async throws -> TelegramOnboardingStart {
        try record("telegramOnboardingStart \(gatewayId) \(botName ?? "auto")")
        if let gate = telegramOnboardingStartGate { await gate() }
        await maybeSleepSlice6()
        return TelegramOnboardingStart(
            pairingId: "tg-onb-1",
            qrPayload: "https://t.me/BotFather?start=hermes_onb_1",
            deepLink: "https://t.me/BotFather?start=hermes_onb_1",
            expiresAt: lock.withLock { slice6Storage.telegramExpiresAt }
        )
    }

    func telegramOnboardingStatus(gatewayId: String, pairingId: String, profile: String?) async throws -> TelegramOnboardingStatus {
        try record("telegramOnboardingStatus \(gatewayId) \(pairingId)")
        await maybeSleepSlice6()
        return try lock.withLock {
            // Upstream answers `waiting` then `ready`; expired or claimed is a 410, a pruned pairing a 404
            // (`messaging.py:898-934`).
            if slice6Storage.telegramExpiredOnStatus {
                throw HermesError.Rpc(code: 410, message: "Telegram setup is no longer available. Start a new setup.")
            }
            if slice6Storage.telegramNotFoundOnStatus {
                throw HermesError.Rpc(code: 404, message: "Telegram setup session was not found. Start a new setup.")
            }
            var seq = slice6Storage.telegramPollSequence[pairingId] ?? []
            if seq.isEmpty {
                return TelegramOnboardingStatus(
                    status: "ready",
                    botUsername: "hermes_demo_bot",
                    ownerUserId: "555666777",
                    errorMessage: nil
                )
            }
            let next = seq.removeFirst()
            slice6Storage.telegramPollSequence[pairingId] = seq
            return next
        }
    }

    func telegramOnboardingApply(
        gatewayId: String,
        pairingId: String,
        allowedUserIds: [String],
        profile: String?
    ) async throws -> TelegramOnboardingApplyOutcome {
        try record("telegramOnboardingApply \(gatewayId) \(pairingId) count=\(allowedUserIds.count)")
        await maybeSleepSlice6()
        return TelegramOnboardingApplyOutcome(
            ok: true,
            botUsername: "hermes_demo_bot",
            needsRestart: true,
            hotServed: false,
            restartStarted: false
        )
    }

    func telegramOnboardingCancel(gatewayId: String, pairingId: String, profile: String?) async throws -> Bool {
        try record("telegramOnboardingCancel \(gatewayId) \(pairingId)")
        await maybeSleepSlice6()
        return true
    }

    func pairingList(gatewayId: String, profile: String?) async throws -> PairingState {
        try record("pairingList \(gatewayId) \(profile ?? "default")")
        await maybeSleepSlice6()
        return lock.withLock {
            let key = scopeKey(gatewayId, profile)
            if let existing = slice6Storage.pairingByScope[key] {
                return existing
            }
            let seeded = PairingState(
                pending: [
                    PairingUser(
                        platform: "telegram",
                        userId: "900123",
                        requestId: "req-1",
                        username: "alice",
                        displayName: "Alice",
                        createdAt: "2026-11-13T09:50:00Z",
                        approvedAt: nil
                    ),
                    PairingUser(
                        platform: "telegram",
                        userId: "900456",
                        requestId: "req-2",
                        username: "bob",
                        displayName: "Bob",
                        createdAt: "2026-11-13T09:51:00Z",
                        approvedAt: nil
                    ),
                ],
                approved: [
                    PairingUser(
                        platform: "discord",
                        userId: "777001",
                        requestId: nil,
                        username: "charlie",
                        displayName: "Charlie",
                        createdAt: nil,
                        approvedAt: "2026-11-12T18:00:00Z"
                    ),
                ]
            )
            slice6Storage.pairingByScope[key] = seeded
            return seeded
        }
    }

    func pairingApprove(gatewayId: String, platform: String, requestId: String, profile: String?) async throws -> PairingUser? {
        try record("pairingApprove \(gatewayId) \(platform) \(requestId)")
        await maybeSleepSlice6()
        return try lock.withLock {
            if let lockout = slice6Storage.pairingLockoutError {
                throw HermesError.Rpc(code: 429, message: lockout)
            }
            let key = scopeKey(gatewayId, profile)
            var state = slice6Storage.pairingByScope[key] ?? PairingState(pending: [], approved: [])
            guard let idx = state.pending.firstIndex(where: { $0.platform == platform && $0.requestId == requestId }) else {
                return nil
            }
            var user = state.pending.remove(at: idx)
            user.requestId = nil
            user.approvedAt = "2026-11-13T10:05:00Z"
            state.approved.append(user)
            slice6Storage.pairingByScope[key] = state
            return user
        }
    }

    func pairingRevoke(gatewayId: String, platform: String, userId: String, profile: String?) async throws -> Bool {
        try record("pairingRevoke \(gatewayId) \(platform) \(userId)")
        await maybeSleepSlice6()
        return lock.withLock {
            let key = scopeKey(gatewayId, profile)
            var state = slice6Storage.pairingByScope[key] ?? PairingState(pending: [], approved: [])
            let before = state.approved.count
            state.approved.removeAll(where: { $0.platform == platform && $0.userId == userId })
            slice6Storage.pairingByScope[key] = state
            return state.approved.count < before
        }
    }

    func pairingClearPending(gatewayId: String, platform: String?, profile: String?) async throws -> UInt32 {
        try record("pairingClearPending \(gatewayId) \(platform ?? "all")")
        await maybeSleepSlice6()
        return lock.withLock {
            let key = scopeKey(gatewayId, profile)
            var state = slice6Storage.pairingByScope[key] ?? PairingState(pending: [], approved: [])
            let removed: Int
            if let platform {
                let before = state.pending.count
                state.pending.removeAll(where: { $0.platform == platform })
                removed = before - state.pending.count
            } else {
                removed = state.pending.count
                state.pending.removeAll()
            }
            slice6Storage.pairingByScope[key] = state
            return UInt32(removed)
        }
    }

    func webhooksList(gatewayId: String, profile: String?) async throws -> WebhooksState {
        try record("webhooksList \(gatewayId) \(profile ?? "default")")
        await maybeSleepSlice6()
        return try lock.withLock {
            if slice6Storage.webhooksUnavailable {
                throw HermesError.Unavailable(message: "Gateway is too old to manage webhooks.")
            }
            let key = scopeKey(gatewayId, profile)
            let state = slice6Storage.webhooksByScope[key] ?? WebhooksState(enabled: false, subscriptions: [])
            slice6Storage.webhooksByScope[key] = state
            return state
        }
    }

    func webhooksEnable(gatewayId: String, profile: String?) async throws -> WebhookEnableOutcome {
        try record("webhooksEnable \(gatewayId) \(profile ?? "default")")
        await maybeSleepSlice6()
        return lock.withLock {
            let key = scopeKey(gatewayId, profile)
            var state = slice6Storage.webhooksByScope[key] ?? WebhooksState(enabled: false, subscriptions: [])
            state.enabled = true
            slice6Storage.webhooksByScope[key] = state
            return WebhookEnableOutcome(
                ok: true,
                enabled: true,
                hotReloaded: !slice6Storage.webhookNeedsRestart,
                needsRestart: slice6Storage.webhookNeedsRestart
            )
        }
    }

    func webhookCreate(gatewayId: String, profile: String?, request: WebhookCreateRequest) async throws -> WebhookCreateOutcome {
        try record("webhookCreate \(gatewayId) \(request.name)")
        await maybeSleepSlice6()
        return lock.withLock {
            let key = scopeKey(gatewayId, profile)
            var state = slice6Storage.webhooksByScope[key] ?? WebhooksState(enabled: true, subscriptions: [])
            let route = WebhookRoute(
                name: request.name,
                description: request.description,
                events: request.events,
                deliver: request.deliver,
                deliverOnly: request.deliverOnly,
                prompt: request.prompt,
                skills: request.skills,
                enabled: true,
                url: "https://gw.example.com/webhooks/\(request.name)"
            )
            state.subscriptions.append(route)
            slice6Storage.webhooksByScope[key] = state
            return WebhookCreateOutcome(route: route, secret: "whsec_one_time_secret_777")
        }
    }

    func webhookDelete(gatewayId: String, name: String, profile: String?) async throws {
        try record("webhookDelete \(gatewayId) \(name)")
        await maybeSleepSlice6()
        lock.withLock {
            let key = scopeKey(gatewayId, profile)
            if var state = slice6Storage.webhooksByScope[key] {
                state.subscriptions.removeAll(where: { $0.name == name })
                slice6Storage.webhooksByScope[key] = state
            }
        }
    }

    func webhookSetEnabled(gatewayId: String, name: String, enabled: Bool, profile: String?) async throws {
        try record("webhookSetEnabled \(gatewayId) \(name) \(enabled)")
        await maybeSleepSlice6()
        lock.withLock {
            let key = scopeKey(gatewayId, profile)
            if var state = slice6Storage.webhooksByScope[key],
               let idx = state.subscriptions.firstIndex(where: { $0.name == name })
            {
                state.subscriptions[idx].enabled = enabled
                slice6Storage.webhooksByScope[key] = state
            }
        }
    }

    // MARK: Batch 8 Slice 7 (Vault & Billing)

    private func seededVaultItems() -> [VaultItem] {
        [
            VaultItem(
                id: "v_1", kind: "login", label: "GitHub", origin: "https://github.com",
                createdAt: "2026-11-01T12:00:00Z", identifier: "octocat",
                identifierType: "username", hasOtp: true, allowedOrigins: [], backend: "local"
            )
        ]
    }

    private func seededVaultSources() -> [VaultSource] {
        [
            VaultSource(name: "local", displayName: "Local Vault", enabled: true, needsUnlock: false, unlocked: true, installed: true),
            VaultSource(name: "bitwarden", displayName: "Bitwarden", enabled: false, needsUnlock: true, unlocked: false, installed: true),
            VaultSource(name: "onepassword", displayName: "1Password", enabled: false, needsUnlock: true, unlocked: false, installed: false)
        ]
    }

    private func defaultBillingState() -> BillingState {
        BillingState(
            ok: true, loggedIn: true, freeTierAccount: false, freeTierModel: nil,
            orgName: "Hermes Labs", orgSlug: "hermes-labs", role: "admin", isAdmin: true,
            canChangePlan: true, canCharge: true, balanceUsd: "25.00", balanceDisplay: "$25.00",
            cliBillingEnabled: true, chargePresets: ["10", "25", "50"], chargePresetsDisplay: ["$10", "$25", "$50"],
            minUsd: "5", maxUsd: "2000",
            card: BillingCardInfo(brand: "Visa", last4: "4242", masked: "Visa •••• 4242", display: "Visa •••• 4242", resolvedVia: "stripe"),
            paymentMethod: BillingPaymentMethod(kind: "card", brand: "Visa", last4: "4242", wallet: nil, email: nil, rawKind: nil, resolvedVia: "stripe"),
            monthlyCap: BillingMonthlyCap(limitUsd: "200", limitDisplay: "$200.00", spentThisMonthUsd: "42.00", spentDisplay: "$42.00", isDefaultCeiling: false),
            autoReload: BillingAutoReload(enabled: false, thresholdUsd: "10", thresholdDisplay: "$10", reloadToUsd: "50", reloadToDisplay: "$50", card: BillingAutoReloadCard(kind: "default_card", paymentMethodId: nil, brand: nil, last4: nil)),
            keepGoingOnCredits: false, portalUrl: "https://portal.nousresearch.com/billing",
            error: nil,
            usage: UsageModel(
                available: true, status: "active", planName: "Pro", renewsAt: "2026-12-01T00:00:00Z",
                renewsDisplay: "Dec 1, 2026", subscriptionRemainingDisplay: "$18.40",
                topupRemainingDisplay: "$25.00", totalSpendableDisplay: "$43.40", hasTopup: true,
                planBar: UsageBar(kind: "plan", remainingDisplay: "$18.40", totalDisplay: "$25.00", spentDisplay: "$6.60", pctUsed: 26, fillFraction: 0.74),
                topupBar: UsageBar(kind: "topup", remainingDisplay: "$25.00", totalDisplay: "$50.00", spentDisplay: "$25.00", pctUsed: nil, fillFraction: 0.5)
            ),
            planUsage: nil
        )
    }

    private func defaultSubscriptionState() -> SubscriptionState {
        SubscriptionState(
            ok: true, loggedIn: true, isAdmin: true, canChangePlan: true,
            orgName: "Hermes Labs", orgId: "org_1", role: "admin", context: "team",
            current: CurrentSubscription(
                tierId: "pro", tierName: "Pro", monthlyCredits: "$25.00", creditsRemaining: "$18.40",
                cycleEndsAt: "2026-12-01T00:00:00Z", pendingDowngradeTierName: nil, pendingDowngradeAt: nil,
                pendingDowngradeDisplay: nil, cancelAtPeriodEnd: false, cancellationEffectiveAt: nil,
                cancellationEffectiveDisplay: nil
            ),
            tiers: [
                SubscriptionTierOption(tierId: "starter", name: "Starter", tierOrder: 1, dollarsPerMonthDisplay: "$10/mo", monthlyCredits: "$10.00", isCurrent: false, isEnabled: true),
                SubscriptionTierOption(tierId: "pro", name: "Pro", tierOrder: 2, dollarsPerMonthDisplay: "$25/mo", monthlyCredits: "$25.00", isCurrent: true, isEnabled: true),
                SubscriptionTierOption(tierId: "max", name: "Max", tierOrder: 3, dollarsPerMonthDisplay: "$100/mo", monthlyCredits: "$100.00", isCurrent: false, isEnabled: true)
            ],
            portalUrl: "https://portal.nousresearch.com/billing", error: nil, usage: nil, planUsage: nil
        )
    }

    func vaultList(gatewayId: String, profile: String?) async throws -> [VaultItem] {
        try record("vaultList \(gatewayId) \(profile ?? "default")")
        await maybeSleepSlice7()
        return try lock.withLock {
            if let err = slice7Storage.oldGatewayError { throw err }
            let key = scopeKey(gatewayId, profile)
            if slice7Storage.vaultItemsByScope[key] == nil {
                slice7Storage.vaultItemsByScope[key] = seededVaultItems()
            }
            return slice7Storage.vaultItemsByScope[key] ?? []
        }
    }

    func vaultSources(gatewayId: String, profile: String?) async throws -> [VaultSource] {
        try record("vaultSources \(gatewayId) \(profile ?? "default")")
        await maybeSleepSlice7()
        return try lock.withLock {
            if let err = slice7Storage.oldGatewayError { throw err }
            let key = scopeKey(gatewayId, profile)
            if slice7Storage.vaultSourcesByScope[key] == nil {
                slice7Storage.vaultSourcesByScope[key] = seededVaultSources()
            }
            return slice7Storage.vaultSourcesByScope[key] ?? []
        }
    }

    func vaultSourceSet(gatewayId: String, name: String, enabled: Bool, profile: String?) async throws -> Bool {
        try record("vaultSourceSet \(gatewayId) \(name) \(enabled)")
        await maybeSleepSlice7()
        return try lock.withLock {
            if let err = slice7Storage.oldGatewayError { throw err }
            let key = scopeKey(gatewayId, profile)
            var sources = slice7Storage.vaultSourcesByScope[key] ?? seededVaultSources()
            guard let idx = sources.firstIndex(where: { $0.name == name }) else {
                throw HermesError.Rpc(code: 5095, message: "Unknown source")
            }
            if enabled && !sources[idx].installed {
                throw HermesError.Rpc(code: 5095, message: "\(sources[idx].displayName) is not installed.")
            }
            sources[idx].enabled = enabled
            slice7Storage.vaultSourcesByScope[key] = sources
            return enabled
        }
    }

    func vaultUnlock(gatewayId: String, name: String, password: String, profile: String?) async throws -> Bool {
        // Never record raw `password` in test call log (`Owner Decision 3`).
        try record("vaultUnlock \(gatewayId) \(name)")
        await maybeSleepSlice7()
        return try lock.withLock {
            if let err = slice7Storage.oldGatewayError { throw err }
            if let expected = slice7Storage.expectedPasswords[name], expected != password {
                throw HermesError.Rpc(code: 5095, message: "Incorrect master password for \(name).")
            }
            let key = scopeKey(gatewayId, profile)
            var sources = slice7Storage.vaultSourcesByScope[key] ?? seededVaultSources()
            if let idx = sources.firstIndex(where: { $0.name == name }) {
                sources[idx].unlocked = true
                slice7Storage.vaultSourcesByScope[key] = sources
            }
            return true
        }
    }

    func vaultLock(gatewayId: String, name: String?, profile: String?) async throws -> Bool {
        try record("vaultLock \(gatewayId) \(name ?? "all")")
        await maybeSleepSlice7()
        return try lock.withLock {
            if let err = slice7Storage.oldGatewayError { throw err }
            let key = scopeKey(gatewayId, profile)
            var sources = slice7Storage.vaultSourcesByScope[key] ?? seededVaultSources()
            for idx in sources.indices where sources[idx].needsUnlock {
                if name == nil || sources[idx].name == name {
                    sources[idx].unlocked = false
                }
            }
            slice7Storage.vaultSourcesByScope[key] = sources
            return true
        }
    }

    func vaultAdd(gatewayId: String, request: VaultAddRequest, profile: String?) async throws -> String {
        // Never record secret fields in test call log (`Owner Decision 3`).
        try record("vaultAdd \(gatewayId) \(request.label)")
        await maybeSleepSlice7()
        return try lock.withLock {
            if let err = slice7Storage.oldGatewayError { throw err }
            let key = scopeKey(gatewayId, profile)
            var items = slice7Storage.vaultItemsByScope[key] ?? seededVaultItems()
            let newId = "v_\(slice7Storage.nextVaultSeq)"
            slice7Storage.nextVaultSeq += 1
            items.append(VaultItem(
                id: newId,
                kind: request.kind,
                label: request.label,
                origin: request.origin.isEmpty ? nil : request.origin,
                createdAt: "2026-11-13T10:00:00Z",
                identifier: request.identifier.isEmpty ? nil : request.identifier,
                identifierType: request.identifierType,
                hasOtp: !request.otpSecret.isEmpty,
                allowedOrigins: [],
                backend: "local"
            ))
            slice7Storage.vaultItemsByScope[key] = items
            return newId
        }
    }

    func vaultRemove(gatewayId: String, id: String, profile: String?) async throws -> Bool {
        try record("vaultRemove \(gatewayId) \(id)")
        await maybeSleepSlice7()
        return try lock.withLock {
            if let err = slice7Storage.oldGatewayError { throw err }
            let key = scopeKey(gatewayId, profile)
            var items = slice7Storage.vaultItemsByScope[key] ?? seededVaultItems()
            let before = items.count
            items.removeAll(where: { $0.id == id })
            slice7Storage.vaultItemsByScope[key] = items
            return items.count < before
        }
    }

    func billingState(gatewayId: String, profile: String?) async throws -> BillingState {
        try record("billingState \(gatewayId) \(profile ?? "default")")
        await maybeSleepSlice7()
        return try lock.withLock {
            if let err = slice7Storage.oldGatewayError { throw err }
            let key = scopeKey(gatewayId, profile)
            if slice7Storage.billingByScope[key] == nil {
                slice7Storage.billingByScope[key] = defaultBillingState()
            }
            return slice7Storage.billingByScope[key]!
        }
    }

    func billingCharge(gatewayId: String, amountUsd: String, idempotencyKey: String?, profile: String?) async throws -> BillingChargeOutcome {
        try record("billingCharge \(gatewayId) \(amountUsd)")
        if let gate = billingChargeGate { await gate() }
        await maybeSleepSlice7()
        return try lock.withLock {
            if let err = slice7Storage.oldGatewayError { throw err }
            let key = scopeKey(gatewayId, profile)
            let idem = idempotencyKey ?? "auto_idem"
            slice7Storage.chargeCallKeys.append(idem)
            if slice7Storage.requireStepUpByScope[key] == true {
                return BillingChargeOutcome(
                    ok: false, chargeId: nil, idempotencyKey: idem, error: "insufficient_scope",
                    message: "Authorize billing scope in browser.", portalUrl: "https://portal.nousresearch.com/billing",
                    retryAfter: nil, actor: nil, code: nil, recovery: nil
                )
            }
            let cacheKey = "\(idem)|\(amountUsd)"
            if let existing = slice7Storage.chargeIdempotencyKeys[cacheKey] {
                return BillingChargeOutcome(
                    ok: true, chargeId: existing, idempotencyKey: idem, error: nil,
                    message: nil, portalUrl: nil, retryAfter: nil, actor: nil, code: nil, recovery: nil
                )
            }
            let cid = "chg_\(slice7Storage.nextChargeSeq)"
            slice7Storage.nextChargeSeq += 1
            slice7Storage.chargeIdempotencyKeys[cacheKey] = cid
            slice7Storage.chargePolls[cid] = 1
            slice7Storage.chargeAmounts[cid] = amountUsd
            return BillingChargeOutcome(
                ok: true, chargeId: cid, idempotencyKey: idem, error: nil,
                message: nil, portalUrl: nil, retryAfter: nil, actor: nil, code: nil, recovery: nil
            )
        }
    }

    func billingChargeStatus(gatewayId: String, chargeId: String, profile: String?) async throws -> BillingChargeStatus {
        try record("billingChargeStatus \(gatewayId) \(chargeId)")
        await maybeSleepSlice7()
        return try lock.withLock {
            if let err = slice7Storage.oldGatewayError { throw err }
            if !slice7Storage.chargeStatusScript.isEmpty {
                return slice7Storage.chargeStatusScript.removeFirst()
            }
            let left = slice7Storage.chargePolls[chargeId] ?? 0
            if left > 0 {
                slice7Storage.chargePolls[chargeId] = left - 1
                return BillingChargeStatus(
                    ok: true, status: "pending", amountUsd: slice7Storage.chargeAmounts[chargeId],
                    settledAt: nil, reason: nil, error: nil, message: nil, portalUrl: nil, retryAfter: nil
                )
            }
            let key = scopeKey(gatewayId, profile)
            let added = Double(slice7Storage.chargeAmounts[chargeId] ?? "0") ?? 0
            var state = slice7Storage.billingByScope[key] ?? defaultBillingState()
            let prev = Double(state.balanceUsd ?? "0") ?? 0
            let nextTotal = prev + added
            state.balanceUsd = String(format: "%.2f", nextTotal)
            state.balanceDisplay = String(format: "$%.2f", nextTotal)
            slice7Storage.billingByScope[key] = state
            return BillingChargeStatus(
                ok: true, status: "settled", amountUsd: slice7Storage.chargeAmounts[chargeId],
                settledAt: "2026-11-13T10:02:00Z", reason: nil, error: nil, message: nil, portalUrl: nil, retryAfter: nil
            )
        }
    }

    func billingAutoReload(gatewayId: String, enabled: Bool, threshold: String?, topUpAmount: String?, profile: String?) async throws -> BillingMutationOutcome {
        try record("billingAutoReload \(gatewayId) \(enabled) \(threshold ?? "nil") \(topUpAmount ?? "nil")")
        await maybeSleepSlice7()
        return try lock.withLock {
            if let err = slice7Storage.oldGatewayError { throw err }
            // `methods_session.py:1911-1912`: both amounts, even to turn it off.
            guard let th = threshold, let rt = topUpAmount else {
                return BillingMutationOutcome(
                    ok: false, error: "invalid_request", message: "threshold and top_up_amount are required",
                    portalUrl: nil, retryAfter: nil, actor: nil, code: nil, recovery: nil
                )
            }
            let key = scopeKey(gatewayId, profile)
            var state = slice7Storage.billingByScope[key] ?? defaultBillingState()
            state.autoReload = BillingAutoReload(
                enabled: enabled, thresholdUsd: th, thresholdDisplay: "$\(th)",
                reloadToUsd: rt, reloadToDisplay: "$\(rt)",
                card: BillingAutoReloadCard(kind: "default_card", paymentMethodId: nil, brand: nil, last4: nil)
            )
            slice7Storage.billingByScope[key] = state
            return BillingMutationOutcome(ok: true, error: nil, message: enabled ? "Auto-Reload enabled." : "Auto-Reload disabled.", portalUrl: nil, retryAfter: nil, actor: nil, code: nil, recovery: nil)
        }
    }

    func billingKeepGoingOnCredits(gatewayId: String, enabled: Bool, profile: String?) async throws -> BillingMutationOutcome {
        try record("billingKeepGoingOnCredits \(gatewayId) \(enabled)")
        await maybeSleepSlice7()
        return try lock.withLock {
            if let err = slice7Storage.oldGatewayError { throw err }
            let key = scopeKey(gatewayId, profile)
            var state = slice7Storage.billingByScope[key] ?? defaultBillingState()
            state.keepGoingOnCredits = enabled
            slice7Storage.billingByScope[key] = state
            return BillingMutationOutcome(ok: true, error: nil, message: "Updated overage credits.", portalUrl: nil, retryAfter: nil, actor: nil, code: nil, recovery: nil)
        }
    }

    func billingStepUp(gatewayId: String, profile: String?) async throws -> BillingMutationOutcome {
        try record("billingStepUp \(gatewayId)")
        if let gate = billingStepUpGate { await gate() }
        await maybeSleepSlice7()
        return try lock.withLock {
            if let err = slice7Storage.oldGatewayError { throw err }
            let key = scopeKey(gatewayId, profile)
            slice7Storage.requireStepUpByScope[key] = false
            return BillingMutationOutcome(ok: true, error: nil, message: "Step-up verification complete.", portalUrl: nil, retryAfter: nil, actor: nil, code: nil, recovery: nil)
        }
    }

    func subscriptionState(gatewayId: String, profile: String?) async throws -> SubscriptionState {
        try record("subscriptionState \(gatewayId) \(profile ?? "default")")
        await maybeSleepSlice7()
        return try lock.withLock {
            if let err = slice7Storage.oldGatewayError { throw err }
            let key = scopeKey(gatewayId, profile)
            if slice7Storage.subscriptionByScope[key] == nil {
                slice7Storage.subscriptionByScope[key] = defaultSubscriptionState()
            }
            return slice7Storage.subscriptionByScope[key]!
        }
    }

    func subscriptionPreview(gatewayId: String, subscriptionTypeId: String, profile: String?) async throws -> SubscriptionPreview {
        try record("subscriptionPreview \(gatewayId) \(subscriptionTypeId)")
        if let gate = subscriptionPreviewGate { await gate() }
        await maybeSleepSlice7()
        return try lock.withLock {
            if let err = slice7Storage.oldGatewayError { throw err }
            if let refusal = slice7StepUpRefusal(scopeKey(gatewayId, profile)) {
                return SubscriptionPreview(
                    ok: false, effect: nil, reason: nil, currentTierId: nil, currentTierName: nil,
                    targetTierId: nil, targetTierName: nil, monthlyCreditsDelta: nil, amountDueNowCents: nil,
                    effectiveAt: nil, error: refusal.error, message: refusal.message, portalUrl: nil, retryAfter: nil
                )
            }
            let effect = subscriptionTypeId == "max" ? "charge_now" : (subscriptionTypeId == "starter" ? "scheduled" : "no_op")
            return SubscriptionPreview(
                ok: true, effect: effect, reason: nil, currentTierId: "pro", currentTierName: "Pro",
                targetTierId: subscriptionTypeId, targetTierName: subscriptionTypeId.capitalized,
                monthlyCreditsDelta: subscriptionTypeId == "max" ? "+$75.00" : "-$15.00",
                amountDueNowCents: effect == "charge_now" ? 7500 : nil,
                effectiveAt: "2026-12-01T00:00:00Z", error: nil, message: nil, portalUrl: nil, retryAfter: nil
            )
        }
    }

    func subscriptionChange(gatewayId: String, subscriptionTypeId: String?, cancel: Bool, profile: String?) async throws -> BillingMutationOutcome {
        try record("subscriptionChange \(gatewayId) cancel=\(cancel)")
        await maybeSleepSlice7()
        return try lock.withLock {
            if let err = slice7Storage.oldGatewayError { throw err }
            let key = scopeKey(gatewayId, profile)
            if let refusal = slice7StepUpRefusal(key) { return refusal }
            var state = slice7Storage.subscriptionByScope[key] ?? defaultSubscriptionState()
            var cur = state.current!
            if cancel {
                cur.cancelAtPeriodEnd = true
                cur.cancellationEffectiveAt = "2026-12-01T00:00:00Z"
                cur.cancellationEffectiveDisplay = "Dec 1, 2026"
                cur.pendingDowngradeTierName = nil
            } else if let target = subscriptionTypeId {
                cur.pendingDowngradeTierName = target.capitalized
                cur.pendingDowngradeDisplay = "Dec 1, 2026"
                cur.cancelAtPeriodEnd = false
            }
            state.current = cur
            slice7Storage.subscriptionByScope[key] = state
            return BillingMutationOutcome(ok: true, error: nil, message: "Scheduled subscription change.", portalUrl: nil, retryAfter: nil, actor: nil, code: nil, recovery: nil)
        }
    }

    func subscriptionResume(gatewayId: String, profile: String?) async throws -> BillingMutationOutcome {
        try record("subscriptionResume \(gatewayId)")
        await maybeSleepSlice7()
        return try lock.withLock {
            if let err = slice7Storage.oldGatewayError { throw err }
            let key = scopeKey(gatewayId, profile)
            if let refusal = slice7StepUpRefusal(key) { return refusal }
            var state = slice7Storage.subscriptionByScope[key] ?? defaultSubscriptionState()
            var cur = state.current!
            cur.cancelAtPeriodEnd = false
            cur.cancellationEffectiveAt = nil
            cur.cancellationEffectiveDisplay = nil
            cur.pendingDowngradeTierName = nil
            cur.pendingDowngradeDisplay = nil
            state.current = cur
            slice7Storage.subscriptionByScope[key] = state
            return BillingMutationOutcome(ok: true, error: nil, message: "Subscription resumed.", portalUrl: nil, retryAfter: nil, actor: nil, code: nil, recovery: nil)
        }
    }

    var upgradeCallKeys: [String] { lock.withLock { slice7Storage.upgradeCallKeys } }
    func subscriptionUpgrade(gatewayId: String, subscriptionTypeId: String, idempotencyKey: String?, profile: String?) async throws -> SubscriptionUpgradeOutcome {
        try record("subscriptionUpgrade \(gatewayId) \(subscriptionTypeId)")
        if let gate = subscriptionUpgradeGate { await gate() }
        await maybeSleepSlice7()
        return try lock.withLock {
            if let err = slice7Storage.oldGatewayError { throw err }
            if let idempotencyKey { slice7Storage.upgradeCallKeys.append(idempotencyKey) }
            let key = scopeKey(gatewayId, profile)
            if let refusal = slice7StepUpRefusal(key) {
                return SubscriptionUpgradeOutcome(
                    ok: false, status: nil, targetTierName: nil, recoveryUrl: nil, reason: nil,
                    idempotencyKey: idempotencyKey, error: refusal.error, message: refusal.message, portalUrl: nil, retryAfter: nil
                )
            }
            // `methods_session.py:1887-1891`: SCA, a decline or no status still answer `ok: true`.
            if let status = slice7Storage.upgradeStatusByScope.removeValue(forKey: key), status != "upgraded" {
                let recovery = ["requires_action", "payment_failed"].contains(status)
                return SubscriptionUpgradeOutcome(
                    ok: true, status: status.isEmpty ? nil : status, targetTierName: subscriptionTypeId.capitalized,
                    recoveryUrl: recovery ? "https://portal.nousresearch.com/billing/sca" : nil,
                    reason: status == "payment_failed" ? "card_declined" : nil,
                    idempotencyKey: idempotencyKey, error: nil, message: nil, portalUrl: nil, retryAfter: nil
                )
            }
            var state = slice7Storage.subscriptionByScope[key] ?? defaultSubscriptionState()
            var cur = state.current!
            cur.tierId = subscriptionTypeId
            cur.tierName = subscriptionTypeId.capitalized
            state.current = cur
            state.tiers = state.tiers.map { t in
                SubscriptionTierOption(
                    tierId: t.tierId, name: t.name, tierOrder: t.tierOrder,
                    dollarsPerMonthDisplay: t.dollarsPerMonthDisplay, monthlyCredits: t.monthlyCredits,
                    isCurrent: t.tierId == subscriptionTypeId, isEnabled: t.isEnabled
                )
            }
            slice7Storage.subscriptionByScope[key] = state
            return SubscriptionUpgradeOutcome(
                ok: true, status: "upgraded", targetTierName: subscriptionTypeId.capitalized,
                recoveryUrl: nil, reason: nil, idempotencyKey: idempotencyKey, error: nil, message: nil, portalUrl: nil, retryAfter: nil
            )
        }
    }

    // MARK: - Batch 9 Slice 3 (Command Center & Session Import)

    /// `gatewayStatus` / `gatewayLogs` answer only once these let them (read when the call starts).
    @TestLocked var gatewayStatusGate: (@Sendable () async -> Void)?
    @TestLocked var gatewayLogsGate: (@Sendable () async -> Void)?

    func gatewayStatus(gatewayId: String, profile: String?) async throws -> GatewayStatusSummary {
        try record("gatewayStatus \(gatewayId) \(profile ?? "")")
        if let gate = gatewayStatusGate { await gate() }
        return lock.withLock { opsStorage.status }
    }

    func systemStats(gatewayId: String, profile: String?) async throws -> GatewaySystemStats {
        try record("systemStats \(gatewayId) \(profile ?? "")")
        return lock.withLock { opsStorage.systemStats }
    }

    func gatewayLogs(gatewayId: String, profile: String?, file: String?, level: String?, component: String?, lines: UInt32?, search: String?) async throws -> GatewayLogsResponse {
        try record("gatewayLogs \(gatewayId) file=\(file ?? "agent") level=\(level ?? "ALL") search=\(search ?? "")")
        if let gate = gatewayLogsGate { await gate() }
        let lvl = level?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        let comp = component?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        let q = search?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        let hasFilter = (!lvl.isEmpty && lvl.caseInsensitiveCompare("ALL") != .orderedSame)
            || (!comp.isEmpty && comp.caseInsensitiveCompare("all") != .orderedSame)
            || !q.isEmpty
        return lock.withLock {
            let f = file ?? "agent"
            let raw = opsStorage.logsByFile[f] ?? []
            let filtered = raw.filter { line in
                let lvlOk = level.map { line.contains($0) } ?? true
                let searchOk = search.map { $0.isEmpty || line.lowercased().contains($0.lowercased()) } ?? true
                return lvlOk && searchOk
            }
            return GatewayLogsResponse(file: f, lines: filtered, exists: !filtered.isEmpty || hasFilter)
        }
    }

    func analyticsUsage(gatewayId: String, profile: String?, days: UInt32) async throws -> GatewayAnalytics {
        try record("analyticsUsage \(gatewayId) days=\(days)")
        return lock.withLock {
            var a = opsStorage.analytics
            a.periodDays = days
            return a
        }
    }

    func sessionForeignList(gatewayId: String, profile: String?, source: String?, offset: UInt32?, limit: UInt32?) async throws -> ForeignSessionPage {
        try record("sessionForeignList \(gatewayId) source=\(source ?? "all") offset=\(offset ?? 0)")
        return lock.withLock {
            let all = opsStorage.foreignRows.filter { source == nil || $0.source == source }
            let start = Int(offset ?? 0)
            let count = Int(limit ?? 50)
            let end = min(start + count, all.count)
            let slice = start < all.count ? Array(all[start..<end]) : []
            let next: UInt32? = end < all.count ? UInt32(end) : nil
            return ForeignSessionPage(sessions: slice, nextOffset: next, host: "hermes-box", unreadable: 0)
        }
    }

    func sessionForeignPreview(gatewayId: String, profile: String?, id: String) async throws -> ForeignSessionPreview {
        try record("sessionForeignPreview \(gatewayId) \(id)")
        return lock.withLock {
            ForeignSessionPreview(
                messages: [
                    ForeignTurn(role: "user", content: "Check cargo"),
                    ForeignTurn(role: "assistant", content: "Running offline tests"),
                ],
                total: 2, truncated: false, alreadyImported: opsStorage.importedIds[id], cwd: "/srv/repo-a"
            )
        }
    }

    func sessionForeignImport(gatewayId: String, profile: String?, id: String) async throws -> ForeignSessionImportOutcome {
        try record("sessionForeignImport \(gatewayId) \(id)")
        return lock.withLock {
            if let existing = opsStorage.importedIds[id] {
                return ForeignSessionImportOutcome(sessionId: existing, alreadyImported: true)
            }
            let sid = "imported-\(opsStorage.importedIds.count + 1)"
            opsStorage.importedIds[id] = sid
            return ForeignSessionImportOutcome(sessionId: sid, alreadyImported: false)
        }
    }

    // MARK: Batch 9 Slice 5: Voice STT/TTS & Wake Word

    final class VoiceStorage: @unchecked Sendable {
        var transcript = "hello from fake mic"
        var speakBytes = Data("RIFFfakewav".utf8)
        var voices = [
            ElevenLabsVoiceEntry(voiceId: "v1", name: "Rachel", label: "Rachel (premade)"),
            ElevenLabsVoiceEntry(voiceId: "v2", name: "Clyde", label: "Clyde (premade)"),
        ]
        var elevenLabsAvailable = true
        var elevenLabsError: String?
        var wakeStarted = true
        var wakeRefuseReason: String?
        var wakeListening = false
        var wakePaused = false
        var wakeEnabled = false
        var socketGeneration: UInt64 = 1
        var wakeOwnerSocketGeneration: UInt64?
        var wakeSessionId: String?
        var wakeDetectedProfile = "work"
        var emitWakeOnNextFeed = false
        var fedFrames: [Data] = []
        var sttLeaseCount = 0
        var ttsLeaseCount = 0

        func isWakeOwnedByCurrentSocket() -> Bool {
            wakeListening && wakeOwnerSocketGeneration == socketGeneration
        }
    }

    let voiceStorage = VoiceStorage()

    func voiceTranscribeAudio(gatewayId: String, profile: String?, audioBytes: Data, mimeType: String) async throws -> VoiceTranscribeOutcome {
        lock.withLock { log.append("voiceTranscribeAudio \(gatewayId) \(audioBytes.count) \(mimeType)") }
        if let gate = voiceTranscribeGate { await gate() }
        if let err = fail["voiceTranscribeAudio"] { throw err }
        return VoiceTranscribeOutcome(ok: true, transcript: voiceStorage.transcript, provider: "openai-whisper")
    }

    func voiceSpeakText(gatewayId: String, profile: String?, text: String) async throws -> VoiceSpeakOutcome {
        try record("voiceSpeakText \(gatewayId) \(text.count)")
        return VoiceSpeakOutcome(mimeType: "audio/wav", provider: "edge", audioBytes: voiceStorage.speakBytes)
    }

    func voiceSetTtsLease(gatewayId: String, profile: String?, lease: String, active: Bool) async throws -> AudioLeaseOutcome {
        try record("voiceSetTtsLease \(gatewayId) \(lease) active=\(active)")
        return lock.withLock {
            voiceStorage.ttsLeaseCount = active ? 1 : 0
            return AudioLeaseOutcome(ok: true, lease: lease, active: active, leases: UInt32(voiceStorage.ttsLeaseCount),
                                     action: active ? "loaded" : "unloaded", provider: "edge", error: nil, warmed: active, unloaded: active ? 0 : 1)
        }
    }

    func voiceSetSttLease(gatewayId: String, profile: String?, lease: String, active: Bool) async throws -> AudioLeaseOutcome {
        try record("voiceSetSttLease \(gatewayId) \(lease) active=\(active)")
        return lock.withLock {
            voiceStorage.sttLeaseCount = active ? 1 : 0
            return AudioLeaseOutcome(ok: true, lease: lease, active: active, leases: UInt32(voiceStorage.sttLeaseCount),
                                     action: active ? "loaded" : nil, provider: "openai-whisper", error: nil, warmed: active, unloaded: nil)
        }
    }

    func voiceElevenlabsVoices(gatewayId: String, profile: String?) async throws -> ElevenLabsVoicesOutcome {
        try record("voiceElevenlabsVoices \(gatewayId)")
        return lock.withLock {
            ElevenLabsVoicesOutcome(
                available: voiceStorage.elevenLabsAvailable,
                voices: voiceStorage.elevenLabsAvailable ? voiceStorage.voices : [],
                error: voiceStorage.elevenLabsError
            )
        }
    }

    func wakeStart(gatewayId: String, profile: String?, surface: String?, persist: Bool?, clientCapture: Bool?, sessionId: String?) async throws -> WakeStartOutcome {
        try record("wakeStart \(gatewayId) surface=\(surface ?? "-") persist=\(persist.map(String.init) ?? "-") client=\(clientCapture.map(String.init) ?? "-") session=\(sessionId ?? "-")")
        return lock.withLock {
            if !voiceStorage.wakeStarted {
                return WakeStartOutcome(started: false, reason: voiceStorage.wakeRefuseReason ?? "owned", hint: nil, phrase: "Hey Hermes",
                                        provider: "openwakeword", ownerSurface: "tui", enabledPersisted: false, capture: "client",
                                        sampleRate: 16_000, frameLength: 512)
            }
            if persist == true {
                voiceStorage.wakeEnabled = true
            }
            let trimmedSession = sessionId?.trimmingCharacters(in: .whitespacesAndNewlines)
            voiceStorage.wakeSessionId = (trimmedSession?.isEmpty == false) ? trimmedSession : nil
            voiceStorage.wakeListening = true
            voiceStorage.wakePaused = false
            voiceStorage.wakeOwnerSocketGeneration = voiceStorage.socketGeneration
            return WakeStartOutcome(started: true, reason: nil, hint: nil, phrase: "Hey Hermes",
                                    provider: "openwakeword", ownerSurface: surface ?? "gui", enabledPersisted: persist,
                                    capture: (clientCapture == true) ? "client" : "local", sampleRate: 16_000, frameLength: 512)
        }
    }

    func wakeStop(gatewayId: String, profile: String?, persist: Bool?) async throws -> WakeStopOutcome {
        try record("wakeStop \(gatewayId) persist=\(persist.map(String.init) ?? "-")")
        return lock.withLock {
            let was = voiceStorage.isWakeOwnedByCurrentSocket()
            let disabledPersisted = (persist == true) && voiceStorage.wakeEnabled
            if persist == true {
                voiceStorage.wakeEnabled = false
            }
            if was {
                voiceStorage.wakeListening = false
                voiceStorage.wakePaused = false
                voiceStorage.wakeSessionId = nil
                voiceStorage.wakeOwnerSocketGeneration = nil
            }
            return WakeStopOutcome(stopped: was, reason: was ? nil : "not_owner", disabledPersisted: disabledPersisted)
        }
    }

    func wakePause(gatewayId: String, profile: String?) async throws -> WakePauseOutcome {
        try record("wakePause \(gatewayId)")
        return lock.withLock {
            // Upstream `_owned_call` (`tools/wake_word.py:865-883`) returns true for any lease holder.
            let paused = voiceStorage.isWakeOwnedByCurrentSocket()
            if paused {
                voiceStorage.wakePaused = true
            }
            return WakePauseOutcome(paused: paused, reason: paused ? nil : "not_owner")
        }
    }

    func wakeResume(gatewayId: String, profile: String?) async throws -> WakeResumeOutcome {
        try record("wakeResume \(gatewayId)")
        return lock.withLock {
            let resumed = voiceStorage.isWakeOwnedByCurrentSocket()
            if resumed {
                voiceStorage.wakePaused = false
            }
            return WakeResumeOutcome(resumed: resumed, reason: resumed ? nil : "not_owner")
        }
    }

    func wakeStatus(gatewayId: String, profile: String?, surface: String?, clientCapture: Bool?) async throws -> WakeStatusOutcome {
        try record("wakeStatus \(gatewayId) surface=\(surface ?? "-")")
        return lock.withLock {
            let owned = voiceStorage.isWakeOwnedByCurrentSocket()
            return WakeStatusOutcome(
                listening: owned && !voiceStorage.wakePaused,
                ownedByCaller: owned,
                ownerSurface: owned ? (surface ?? "gui") : nil,
                phrase: "Hey Hermes",
                provider: "openwakeword",
                configuredSurface: "auto",
                inputDevice: WakeInputDeviceInfo(selector: nil, name: "Built-in Mic", error: nil, maxInputChannels: 1, defaultSampleRate: 16_000, hostapi: "Core Audio"),
                available: true,
                hint: "",
                enabled: voiceStorage.wakeEnabled,
                audioSilent: false,
                capture: (clientCapture == true) ? "client" : "local",
                localInputAvailable: false,
                sampleRate: 16_000,
                frameLength: 512
            )
        }
    }

    func wakeFeed(gatewayId: String, profile: String?, pcmInt16Le: Data, sampleRate: UInt32) async throws -> WakeFeedOutcome {
        try record("wakeFeed \(gatewayId) bytes=\(pcmInt16Le.count) rate=\(sampleRate)")
        enum FeedResult {
            case notOwner
            case fed
            case detected(GatewayListener?, String?, String)
        }
        let result: FeedResult = lock.withLock {
            // Upstream `methods_voice.py:705-711` + `feed_audio` reject unowned / new-socket feeds with `not_owner`.
            guard voiceStorage.isWakeOwnedByCurrentSocket() else {
                return .notOwner
            }
            voiceStorage.fedFrames.append(pcmInt16Le)
            guard !voiceStorage.wakePaused, voiceStorage.emitWakeOnNextFeed else {
                return .fed
            }
            voiceStorage.emitWakeOnNextFeed = false
            // Mirror `methods_voice.py:494`: pause server detector before emitting `wake.detected`.
            voiceStorage.wakePaused = true
            let payload = #"{"phrase":"Hey Hermes","profile":"\#(voiceStorage.wakeDetectedProfile)","start_new_session":true}"#
            return .detected(listener, voiceStorage.wakeSessionId, payload)
        }
        switch result {
        case .notOwner:
            return WakeFeedOutcome(fed: false, reason: "not_owner")
        case .fed:
            return WakeFeedOutcome(fed: true, reason: nil)
        case .detected(let targetListener, let sessionId, let payload):
            if let sessionId, !sessionId.isEmpty {
                targetListener?.onSessionEvent(
                    gatewayId: gatewayId,
                    sessionId: sessionId,
                    event: .other(eventType: "wake.detected", payloadJson: payload)
                )
            } else {
                targetListener?.onGatewayEvent(
                    gatewayId: gatewayId,
                    eventType: "wake.detected",
                    payloadJson: payload
                )
            }
            return WakeFeedOutcome(fed: true, reason: nil)
        }
    }

    // MARK: Batch 9 Slice 6: Learning Star Map & Pet Companion

    final class StarmapStorage: @unchecked Sendable {
        var nodes: [StarmapNode] = [
            StarmapNode(
                id: "skill:swift-testing", label: "swift-testing", kind: "skill",
                memorySource: nil, timestamp: "2026-11-14T00:00:00Z", category: "engineering",
                useCount: 7, state: "active", createdBy: "agent", pinned: false
            ),
            StarmapNode(
                id: "skill:security-rules", label: "security-rules", kind: "skill",
                memorySource: nil, timestamp: "2026-11-14T00:00:00Z", category: "security",
                useCount: 3, state: "active", createdBy: "agent", pinned: true
            ),
            StarmapNode(
                id: "mem:macos-hints", label: "macOS SwiftUI Hints", kind: "memory",
                memorySource: "MEMORY.md", timestamp: "2026-11-14T00:00:00Z", category: "memory",
                useCount: 2, state: "active", createdBy: nil, pinned: false
            )
        ]
        var edges: [StarmapEdge] = [
            StarmapEdge(source: "mem:macos-hints", target: "skill:swift-testing")
        ]
        var contents: [String: String] = [
            "skill:swift-testing": "# swift-testing\nUse async XCTest.\n",
            "skill:security-rules": "# security-rules\nPinned guardrail.\n",
            "mem:macos-hints": "Prefer optional selection bindings in SwiftUI List."
        ]
    }

    let starmapStorage = StarmapStorage()

    final class PetStorage: @unchecked Sendable {
        var enabled = true
        var activeSlug = "hermes-owl"
        var scale = 0.33
        var revision = "rev-owl-1"
        var metaUnsupported = false
        var pets: [PetGalleryEntry] = [
            PetGalleryEntry(slug: "hermes-owl", displayName: "Hermes Owl", installed: true, spritesheetUrl: "https://cdn.example/owl.png", curated: true, generated: false),
            PetGalleryEntry(slug: "hermes-fox", displayName: "Hermes Fox", installed: false, spritesheetUrl: "https://cdn.example/fox.png", curated: true, generated: false),
            PetGalleryEntry(slug: "custom-drake", displayName: "Custom Drake", installed: true, spritesheetUrl: "", curated: false, generated: true)
        ]
    }

    let petStorage = PetStorage()

    func starmapGraph(gatewayId: String, profile: String?) async throws -> StarmapGraphOutcome {
        try record("starmapGraph \(gatewayId) profile=\(profile ?? "-")")
        return lock.withLock {
            var catCounts: [String: UInt64] = [:]
            var skills: UInt64 = 0
            var memories: UInt64 = 0
            var uses: UInt64 = 0
            for n in starmapStorage.nodes {
                catCounts[n.category, default: 0] += 1
                if n.kind == "skill" { skills += 1 } else { memories += 1 }
                uses += n.useCount
            }
            let clusters = catCounts.keys.sorted().map { StarmapCluster(category: $0, count: catCounts[$0] ?? 0) }
            let memoryDocs = starmapStorage.nodes.filter { $0.kind == "memory" }.map {
                StarmapMemoryDoc(source: $0.memorySource ?? "MEMORY.md", timestamp: $0.timestamp, title: $0.label, body: starmapStorage.contents[$0.id] ?? "", fingerprint: $0.id)
            }
            let stats = StarmapStats(
                learnedSkills: skills, memoryNodes: memories,
                memorySkillEdges: UInt64(starmapStorage.edges.count), totalUses: uses, categories: UInt64(clusters.count)
            )
            return StarmapGraphOutcome(nodes: starmapStorage.nodes, edges: starmapStorage.edges, clusters: clusters, memory: memoryDocs, stats: stats)
        }
    }

    func starmapNodeDetail(gatewayId: String, profile: String?, id: String) async throws -> StarmapNodeDetailOutcome {
        try record("starmapNodeDetail \(gatewayId) \(id)")
        return lock.withLock {
            guard let node = starmapStorage.nodes.first(where: { $0.id == id }) else {
                return StarmapNodeDetailOutcome(ok: false, kind: nil, id: id, label: nil, content: nil, message: "Unknown node: \(id)")
            }
            return StarmapNodeDetailOutcome(ok: true, kind: node.kind, id: node.id, label: node.label, content: starmapStorage.contents[id] ?? "", message: nil)
        }
    }

    func starmapNodeEdit(gatewayId: String, profile: String?, id: String, content: String) async throws -> StarmapMutationOutcome {
        try record("starmapNodeEdit \(gatewayId) \(id)")
        return lock.withLock {
            guard let node = starmapStorage.nodes.first(where: { $0.id == id }) else {
                return StarmapMutationOutcome(ok: false, message: "Unknown node: \(id)")
            }
            starmapStorage.contents[id] = content
            return StarmapMutationOutcome(ok: true, message: "Updated \(node.label)")
        }
    }

    func starmapNodeDelete(gatewayId: String, profile: String?, id: String) async throws -> StarmapMutationOutcome {
        try record("starmapNodeDelete \(gatewayId) \(id)")
        return lock.withLock {
            guard let idx = starmapStorage.nodes.firstIndex(where: { $0.id == id }) else {
                return StarmapMutationOutcome(ok: false, message: "Unknown node: \(id)")
            }
            let node = starmapStorage.nodes[idx]
            if node.pinned {
                return StarmapMutationOutcome(ok: false, message: "Cannot delete pinned skill.")
            }
            starmapStorage.nodes.remove(at: idx)
            starmapStorage.edges.removeAll { $0.source == id || $0.target == id }
            starmapStorage.contents.removeValue(forKey: id)
            return StarmapMutationOutcome(ok: true, message: "Archived \(node.label)")
        }
    }

    func petInfoMeta(gatewayId: String, profile: String?) async throws -> PetInfoMetaOutcome {
        try record("petInfoMeta \(gatewayId) profile=\(profile ?? "-")")
        let unsupported = lock.withLock { petStorage.metaUnsupported }
        if unsupported {
            throw HermesError.Unavailable(message: "This gateway is too old to check active pet metadata.")
        }
        return lock.withLock {
            guard petStorage.enabled, let row = petStorage.pets.first(where: { $0.slug == petStorage.activeSlug }) else {
                return PetInfoMetaOutcome(enabled: false, slug: nil, displayName: nil, scale: nil, spritesheetRevision: nil)
            }
            return PetInfoMetaOutcome(enabled: true, slug: row.slug, displayName: row.displayName, scale: petStorage.scale, spritesheetRevision: petStorage.revision)
        }
    }

    func petInfo(gatewayId: String, profile: String?, knownRevision: String?) async throws -> PetInfoOutcome {
        try record("petInfo \(gatewayId) rev=\(knownRevision ?? "-")")
        let outcome: PetInfoOutcome = lock.withLock {
            guard petStorage.enabled, let row = petStorage.pets.first(where: { $0.slug == petStorage.activeSlug }) else {
                return PetInfoOutcome(enabled: false, slug: nil, displayName: nil, mime: nil, spritesheetBase64: nil, spritesheetRevision: nil, spritesheetUnchanged: false, frameW: nil, frameH: nil, framesPerState: nil, framesByState: [:], framesByRow: [:], loopMs: nil, scale: nil, stateRows: [])
            }
            if knownRevision == petStorage.revision {
                return PetInfoOutcome(enabled: true, slug: row.slug, displayName: row.displayName, mime: nil, spritesheetBase64: nil, spritesheetRevision: petStorage.revision, spritesheetUnchanged: true, frameW: nil, frameH: nil, framesPerState: nil, framesByState: [:], framesByRow: [:], loopMs: nil, scale: petStorage.scale, stateRows: [])
            }
            return PetInfoOutcome(
                enabled: true, slug: row.slug, displayName: row.displayName, mime: "image/png",
                spritesheetBase64: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=",
                spritesheetRevision: petStorage.revision, spritesheetUnchanged: false,
                frameW: 192, frameH: 208, framesPerState: 6,
                framesByState: ["idle": 6, "wave": 6, "run": 6],
                framesByRow: ["idle": 6, "waving": 6, "running": 6],
                loopMs: 1100, scale: petStorage.scale,
                stateRows: ["idle", "running-right", "running-left", "waving", "jumping", "failed", "waiting", "running", "review"]
            )
        }
        if let gate = petInfoGate { await gate() }
        return outcome
    }

    func petGallery(gatewayId: String, profile: String?, localOnly: Bool) async throws -> PetGalleryOutcome {
        try record("petGallery \(gatewayId) localOnly=\(localOnly)")
        return lock.withLock {
            let list = localOnly ? petStorage.pets.filter(\.installed) : petStorage.pets
            return PetGalleryOutcome(enabled: petStorage.enabled, active: petStorage.enabled ? petStorage.activeSlug : "", pets: list)
        }
    }

    func petSelect(gatewayId: String, profile: String?, slug: String) async throws -> PetSlugOutcome {
        try record("petSelect \(gatewayId) \(slug)")
        return lock.withLock {
            if let idx = petStorage.pets.firstIndex(where: { $0.slug == slug }) {
                petStorage.pets[idx].installed = true
                petStorage.enabled = true
                petStorage.activeSlug = slug
                petStorage.revision = "rev-\(slug)"
                return PetSlugOutcome(ok: true, slug: slug, displayName: petStorage.pets[idx].displayName)
            }
            return PetSlugOutcome(ok: false, slug: slug, displayName: nil)
        }
    }

    func petRemove(gatewayId: String, profile: String?, slug: String) async throws -> PetSlugOutcome {
        try record("petRemove \(gatewayId) \(slug)")
        return lock.withLock {
            var name: String?
            if let idx = petStorage.pets.firstIndex(where: { $0.slug == slug }) {
                name = petStorage.pets[idx].displayName
                if petStorage.pets[idx].generated {
                    petStorage.pets.remove(at: idx)
                } else {
                    petStorage.pets[idx].installed = false
                }
            }
            if petStorage.activeSlug == slug {
                petStorage.enabled = false
                petStorage.activeSlug = ""
            }
            return PetSlugOutcome(ok: true, slug: slug, displayName: name)
        }
    }

    func petRename(gatewayId: String, profile: String?, slug: String, name: String) async throws -> PetSlugOutcome {
        try record("petRename \(gatewayId) \(slug) \(name)")
        return lock.withLock {
            if let idx = petStorage.pets.firstIndex(where: { $0.slug == slug }) {
                petStorage.pets[idx].displayName = name
            }
            return PetSlugOutcome(ok: true, slug: slug, displayName: name)
        }
    }

    func petDisable(gatewayId: String, profile: String?) async throws -> Bool {
        try record("petDisable \(gatewayId)")
        return lock.withLock {
            petStorage.enabled = false
            return true
        }
    }

    func petScale(gatewayId: String, profile: String?, scale: Double) async throws -> PetScaleOutcome {
        try record("petScale \(gatewayId) \(scale)")
        return lock.withLock {
            let clamped = max(0.1, min(3.0, scale))
            petStorage.scale = clamped
            return PetScaleOutcome(ok: true, scale: clamped)
        }
    }

    func petExport(gatewayId: String, profile: String?, slug: String) async throws -> PetExportOutcome {
        try record("petExport \(gatewayId) \(slug)")
        return PetExportOutcome(ok: true, filename: "\(slug).zip", zipBytes: Data("PK\u{03}\u{04}pet".utf8))
    }

    func petThumb(gatewayId: String, profile: String?, slug: String, url: String?) async throws -> PetThumbOutcome {
        try record("petThumb \(gatewayId) \(slug)")
        return PetThumbOutcome(ok: true, slug: slug, dataUri: "data:image/png;base64,AA==")
    }

    func petGenerateStatus(gatewayId: String, profile: String?) async throws -> PetGenerateStatusOutcome {
        try record("petGenerateStatus \(gatewayId)")
        return PetGenerateStatusOutcome(available: true, providers: [PetGenProviderEntry(name: "openrouter", label: "OpenRouter Image", isDefault: true)])
    }

    func petGenerate(gatewayId: String, profile: String?, prompt: String?, referenceImage: String?, count: UInt32?, style: String?, provider: String?) async throws -> PetGenerateOutcome {
        try record("petGenerate \(gatewayId)")
        let draft = PetDraftEntry(index: 0, dataUri: "data:image/png;base64,AA==")
        return PetGenerateOutcome(ok: true, token: "gen-tok-1", drafts: [draft])
    }

    func petHatch(gatewayId: String, profile: String?, token: String, name: String, cancelToken: String?, index: UInt32?, description: String?, prompt: String?, style: String?, provider: String?) async throws -> PetHatchOutcome {
        try record("petHatch \(gatewayId) \(name)")
        let slug = "hatched-\(name.lowercased().replacingOccurrences(of: " ", with: "-"))"
        lock.withLock {
            if !petStorage.pets.contains(where: { $0.slug == slug }) {
                petStorage.pets.append(PetGalleryEntry(slug: slug, displayName: name, installed: true, spritesheetUrl: "", curated: false, generated: true))
            }
        }
        let info = PetInfoOutcome(
            enabled: false, slug: slug, displayName: name, mime: "image/png",
            spritesheetBase64: "AA==", spritesheetRevision: "rev-\(slug)", spritesheetUnchanged: false,
            frameW: 192, frameH: 208, framesPerState: 6, framesByState: [:], framesByRow: [:],
            loopMs: 1100, scale: 0.33, stateRows: ["idle"]
        )
        return PetHatchOutcome(ok: true, slug: slug, displayName: name, warnings: [], pet: info)
    }

    func petCancel(gatewayId: String, profile: String?, token: String?) async throws -> Bool {
        try record("petCancel \(gatewayId) \(token ?? "-")")
        return true
    }

    // MARK: Batch 9 Slice 7: i18n

    final class I18nStorage: @unchecked Sendable {
        var languages: [I18nLanguageEntry] = [
            I18nLanguageEntry(id: "en", endonym: "English", rtl: false, source: "bundled", surfaces: ["desktop", "common"]),
            I18nLanguageEntry(id: "zh", endonym: "简体中文", rtl: false, source: "bundled", surfaces: ["desktop", "common"]),
            I18nLanguageEntry(id: "zh-hant", endonym: "繁體中文", rtl: false, source: "bundled", surfaces: ["desktop", "common"]),
            I18nLanguageEntry(id: "ja", endonym: "日本語", rtl: false, source: "bundled", surfaces: ["desktop", "common"]),
            I18nLanguageEntry(id: "ar", endonym: "العربية", rtl: true, source: "bundled", surfaces: ["desktop", "common"]),
            I18nLanguageEntry(id: "ru", endonym: "Русский", rtl: false, source: "bundled", surfaces: ["desktop", "common"]),
            I18nLanguageEntry(id: "fr", endonym: "Français", rtl: false, source: "bundled", surfaces: ["desktop", "common"]),
            I18nLanguageEntry(id: "de", endonym: "Deutsch", rtl: false, source: "bundled", surfaces: ["desktop", "common"]),
            I18nLanguageEntry(id: "es", endonym: "Español", rtl: false, source: "bundled", surfaces: ["desktop", "common"]),
        ]
        var catalogs: [String: [String: String]] = [:]
        var blockedLockedKeysByLang: [String: [String]] = [:]
        var languagesError: Error?
        var catalogError: Error?
        var catalogDelayNanos: UInt64 = 0
    }

    let i18nStorage = I18nStorage()

    func i18nLanguages(gatewayId: String, profile: String?) async throws -> I18nLanguagesOutcome {
        try record("i18nLanguages \(gatewayId) profile=\(profile ?? "-")")
        return try lock.withLock {
            if let error = i18nStorage.languagesError { throw error }
            return I18nLanguagesOutcome(languages: i18nStorage.languages)
        }
    }

    func i18nCatalog(gatewayId: String, profile: String?, lang: String, surface: String?) async throws -> I18nCatalogOutcome {
        let normalized = i18nNormalizeLocale(raw: lang)
        try record("i18nCatalog \(gatewayId) profile=\(profile ?? "-") lang=\(normalized) surface=\(surface ?? "-")")
        let delay = lock.withLock { i18nStorage.catalogDelayNanos }
        if delay > 0 {
            try await Task.sleep(nanoseconds: delay)
        }
        return try lock.withLock {
            if let error = i18nStorage.catalogError { throw error }
            let raw = i18nStorage.catalogs[normalized] ?? [:]
            // Mirror `core/src/i18n.rs`: strip locked English-only keys into `blockedLockedKeys`.
            var messages: [String: String] = [:]
            var blocked = Set(i18nStorage.blockedLockedKeysByLang[normalized] ?? [])
            for (k, v) in raw {
                if i18nIsLockedEnglishOnlyKey(key: k) {
                    blocked.insert(k)
                } else {
                    messages[k] = v
                }
            }
            return I18nCatalogOutcome(
                lang: normalized,
                surface: surface ?? "desktop",
                messages: messages,
                blockedLockedKeys: blocked.sorted()
            )
        }
    }

    // MARK: Native P2P (HyperDHT / Bare Kit)

    var p2pProbeLatencyMs: UInt64 = 42
    var p2pRedeemHandler: ((String, String?, String, Bool, P2pRedeemListener) async throws -> P2pRedeemOutcome)?
    var p2pDiagnosticsReportByGateway: [String: String] = [:]
    var defaultP2pDiagnosticsReport = "Hermes P2P Diagnostics\nworklet=stopped nat=randomized:unknown,firewalled:unknown keepalive=idle events=0\nNo dial events recorded yet."
    var p2pDebugLogExportResult = "Hermes P2P Debug Log\nworklet=stopped"

    func setP2pTransport(transport: P2pTransport) {
        try? record("setP2pTransport")
    }

    func p2pSuspend() async {
        try? record("p2pSuspend")
    }

    func p2pResume() async {
        try? record("p2pResume")
    }

    func shutdownP2p() {
        try? record("shutdownP2p")
    }

    func redeemP2pInvite(
        inviteCode: String,
        gatewayName: String?,
        operatorName: String,
        makeActive: Bool,
        timeoutMs: UInt64,
        listener: P2pRedeemListener
    ) async throws -> P2pRedeemOutcome {
        try record("redeemP2pInvite")
        if let handler = lock.withLock({ p2pRedeemHandler }) {
            return try await handler(inviteCode, gatewayName, operatorName, makeActive, listener)
        }
        throw HermesError.Unavailable(message: "No P2P redeem handler configured in FakeGatewayClient.")
    }

    func redeemP2pInviteSecret(
        secret: P2pInviteSecret,
        gatewayName: String?,
        operatorName: String,
        makeActive: Bool,
        timeoutMs: UInt64,
        listener: P2pRedeemListener
    ) async throws -> P2pRedeemOutcome {
        try record("redeemP2pInviteSecret")
        if let handler = lock.withLock({ p2pRedeemHandler }) {
            return try await handler(secret.reveal(), gatewayName, operatorName, makeActive, listener)
        }
        throw HermesError.Unavailable(message: "No P2P redeem handler configured in FakeGatewayClient.")
    }

    func probeP2pGateway(gatewayId: String, timeoutMs: UInt64) async throws -> UInt64 {
        try record("probeP2pGateway \(gatewayId)")
        return lock.withLock { p2pProbeLatencyMs }
    }

    func p2pDiagnosticsReport(gatewayId: String) async -> String {
        try? record("p2pDiagnosticsReport \(gatewayId)")
        return lock.withLock { p2pDiagnosticsReportByGateway[gatewayId] ?? defaultP2pDiagnosticsReport }
    }

    func p2pDebugLogExport(appVersion: String) async -> String {
        try? record("p2pDebugLogExport \(appVersion)")
        return lock.withLock { p2pDebugLogExportResult }
    }

    // MARK: Password sign-in

    @TestLocked var signInGatewayHandler: (@Sendable (GatewayConfig, String, String) async throws -> GatewayConfig)?
    @TestLocked var signOutGatewayHandler: (@Sendable (String) async throws -> Void)?
    @TestLocked var probePasswordGatewayHandler: (@Sendable (GatewayConfig, String, String, UInt64) async throws -> UInt64)?

    func signInGateway(gateway: GatewayConfig, username: String, password: String) async throws -> GatewayConfig {
        try record("signInGateway \(gateway.id) \(username)")
        if let handler = signInGatewayHandler {
            return try await handler(gateway, username, password)
        }
        var saved = gateway
        saved.credential = .password
        saved.authToken = nil
        saved.authUsername = username
        saved.hasAuthToken = true
        return saved
    }

    func signOutGateway(gatewayId: String) async throws {
        try record("signOutGateway \(gatewayId)")
        if let handler = signOutGatewayHandler {
            try await handler(gatewayId)
        }
        gatewayStatuses[gatewayId] = .disconnected
    }

    func probePasswordGateway(gateway: GatewayConfig, username: String, password: String, timeoutMs: UInt64) async throws -> UInt64 {
        try record("probePasswordGateway \(gateway.id) \(username)")
        if let handler = probePasswordGatewayHandler {
            return try await handler(gateway, username, password, timeoutMs)
        }
        return 42
    }
}

/// A `BotScreen` with no Rust object behind it: it counts what the model asks of it.
final class FakeBotScreen: BotScreen, @unchecked Sendable {
    private let lock = NSLock()
    private var counts = (closes: 0, reconnects: 0)

    var closes: Int { lock.withLock { counts.closes } }
    var reconnects: Int { lock.withLock { counts.reconnects } }

    init() {
        super.init(noPointer: NoPointer())
    }

    required init(unsafeFromRawPointer pointer: UnsafeMutableRawPointer) {
        fatalError("a fake screen has no Rust object")
    }

    override func closeStream() {
        lock.withLock { counts.closes += 1 }
    }

    override func reconnect() {
        lock.withLock { counts.reconnects += 1 }
    }

    override func state() -> ScreenState { .connecting }

    /// What `snapshot()` answers (nil: no snapshot, as the real core does off stream).
    var snapshotUpdate: ScreenUpdate?
    override func snapshot() -> ScreenUpdate? { lock.withLock { snapshotUpdate } }
}
