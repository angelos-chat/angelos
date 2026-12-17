// Hand-written additions to the generated bindings in `Generated/hermes_core.swift`.

import Foundation

// The Rust objects behind these handles are `Send + Sync` (all state sits behind locks), so
// sharing them across Swift concurrency domains is sound.
extension HermesClient: @unchecked Sendable {}
extension MultiGatewayManager: @unchecked Sendable {}

extension GatewayConfig: @unchecked Sendable, Identifiable {}
extension ClarifyQuestion: @unchecked Sendable, Identifiable {
    public var id: String { qid }
}
extension SessionSummary: @unchecked Sendable, Identifiable {
    public var id: String { sessionId }
}
extension ProfileSummary: @unchecked Sendable, Identifiable {
    public var id: String { name }
}
extension ProfileSessions: @unchecked Sendable, Identifiable {
    public var id: String { profile.name }
}
extension TodoItem: @unchecked Sendable, Identifiable {}
// Plain values the chat keeps in its `Sendable` state (`ChatScrollState`, `ChatSurface.swift`).
extension TimelineFollowState: @unchecked Sendable {}
extension PendingPromptKind: @unchecked Sendable {}
extension PromptToast: @unchecked Sendable {}
extension PromptNotice: @unchecked Sendable {}
extension PromptNoticeTone: @unchecked Sendable {}
extension PromptNoticeBoard: @unchecked Sendable {}
extension ChatMessageAction: @unchecked Sendable {}
extension PendingSubmission: @unchecked Sendable, Identifiable {
    public var id: String { admissionId }
}
extension CommandEntry: @unchecked Sendable, Identifiable {
    public var id: String { name }
}
extension CompletionItem: @unchecked Sendable, Identifiable {
    public var id: String { text }
}
extension ModelProvider: @unchecked Sendable, Identifiable {
    public var id: String { slug }
}
extension HermesError: @unchecked Sendable {}
extension P2pDialErrorKind: @unchecked Sendable {}
extension SessionEvent: @unchecked Sendable {}
extension TurnFailure: @unchecked Sendable {}
extension TurnFailureKind: @unchecked Sendable {}
extension TurnFailureAction: @unchecked Sendable {}
extension ErrorSurface: @unchecked Sendable {}

// Source compatibility for callers constructing completions from older gateways.
public extension SessionEvent {
    static func messageComplete(text: String?, status: String?, reasoning: String?, error: String?) -> Self {
        .messageComplete(text: text, status: status, reasoning: reasoning, error: error,
                         errorSurface: nil, recoverable: nil, failureReason: nil)
    }
}
extension ConnectionStatus: @unchecked Sendable {}
extension SessionInfoUpdate: @unchecked Sendable {}
extension UsageInfo: @unchecked Sendable {}
extension ApprovalPrompt: @unchecked Sendable {}
extension ClarifyPrompt: @unchecked Sendable {}
extension CompletionResult: @unchecked Sendable {}
extension ModelOptions: @unchecked Sendable {}
extension TranscriptMessage: @unchecked Sendable {}
extension TranscriptPage: @unchecked Sendable {}
extension SessionSnapshot: @unchecked Sendable {}
extension PromptAttachment: @unchecked Sendable {}
extension AttachmentResult: @unchecked Sendable {}
extension MutationOutcome: @unchecked Sendable {}
extension SlashOutcome: @unchecked Sendable {}
extension SubmitReceipt: @unchecked Sendable {}
extension ConnectionPolicy: @unchecked Sendable {}
extension CreateSessionOptions: @unchecked Sendable {}
extension SessionEditOutcome: @unchecked Sendable {}
extension BranchOutcome: @unchecked Sendable {}
extension CompressOutcome: @unchecked Sendable {}
extension RewindOutcome: @unchecked Sendable {}
extension SessionSearchHit: @unchecked Sendable, Identifiable {
    public var id: String { "\(profile)\u{1F}\(sessionId)" }
}
extension ContextCategory: @unchecked Sendable, Identifiable {}
extension ContextFile: @unchecked Sendable, Identifiable {
    public var id: String { path }
}
extension ContextBreakdown: @unchecked Sendable {}
extension UsageBar: @unchecked Sendable, Identifiable {
    public var id: String { kind }
}
extension UsageBars: @unchecked Sendable {}
extension ProjectNode: @unchecked Sendable, Identifiable {}
extension ProjectTree: @unchecked Sendable {}
extension ProjectSessionsPage: @unchecked Sendable {}
extension ProjectSessionsRead: @unchecked Sendable {}
extension ProjectRead: @unchecked Sendable {}
extension ProjectList: @unchecked Sendable {}
extension ProjectListStep: @unchecked Sendable {}
extension ProjectInfo: @unchecked Sendable, Identifiable {}

// Phase 3: workspace.
extension FsEntry: @unchecked Sendable, Identifiable {
    public var id: String { path }
}
extension FsListing: @unchecked Sendable {}
extension FsTextFile: @unchecked Sendable {}
extension FsImage: @unchecked Sendable {}
extension FsWriteOutcome: @unchecked Sendable {}
extension FsStat: @unchecked Sendable {}
extension TopicName: @unchecked Sendable {}
extension CronDelivery: @unchecked Sendable {}
extension CronJob: @unchecked Sendable {}
extension CronJobAction: @unchecked Sendable {}
extension CronRun: @unchecked Sendable, Identifiable {}
extension MessageFiles: @unchecked Sendable {}
extension MessageFileKind: @unchecked Sendable {}
extension MessageFileReference: @unchecked Sendable {}
extension MessageFile: @unchecked Sendable, Identifiable {
    public var id: String { path }

    /// Core's classification of where this file reference points (`classifyMessageFilePath`).
    public var reference: MessageFileReference {
        classifyMessageFilePath(path: path)
    }

    /// Whether this reference is an external `http(s)` web address (click-only, never auto-fetched).
    public var isExternalUrl: Bool {
        reference == .externalUrl
    }

    /// Whether this reference is a safe path on the gateway host (absolute, or relative to session `cwd`).
    public var isGatewayPath: Bool {
        switch reference {
        case .gatewayAbsolute:
            workspaceContains(root: "/", path: path.trimmingCharacters(in: .whitespacesAndNewlines))
        case .gatewayRelative:
            true
        case .externalUrl, .unsafe:
            false
        }
    }
}
extension DefaultCwd: @unchecked Sendable {}
extension GitStatusFile: @unchecked Sendable {}
extension GitRepoStatus: @unchecked Sendable {}
extension GitShipPrRef: @unchecked Sendable {}
extension GitShipInfo: @unchecked Sendable {}
extension GitCommitContext: @unchecked Sendable {}
extension GitPullRequest: @unchecked Sendable, Identifiable {
    public var id: UInt32 { number }
}
extension GitPrListOutcome: @unchecked Sendable {}
extension ReviewFile: @unchecked Sendable, Identifiable {
    public var id: String { "\(path)\u{1F}\(staged)" }
}
extension ReviewList: @unchecked Sendable {}
extension DiffLine: @unchecked Sendable {}
extension DiffLineKind: @unchecked Sendable {}
extension GatewayProcess: @unchecked Sendable, Identifiable {
    public var id: String { processId }
}
extension ProcessKillOutcome: @unchecked Sendable {}
extension ProcessStopOutcome: @unchecked Sendable {}
extension SubagentInfo: @unchecked Sendable {}
extension FailedDelegationInfo: @unchecked Sendable {}
extension SubagentRoster: @unchecked Sendable {}
extension SubagentRosterSession: @unchecked Sendable, Identifiable {
    public var id: String { sessionId }
}
extension SubagentTail: @unchecked Sendable {}
extension SubagentUpdate: @unchecked Sendable {}
extension RollbackCheckpoint: @unchecked Sendable, Identifiable {
    public var id: String { hash }
}
extension RollbackListing: @unchecked Sendable {}
extension RollbackDiff: @unchecked Sendable {}
extension RollbackRestoreOutcome: @unchecked Sendable {}
extension SessionDiff: @unchecked Sendable {}
extension Artifact: @unchecked Sendable, Identifiable {
    public var id: String { value }
}
extension ArtifactKind: @unchecked Sendable {}
extension ArtifactScan: @unchecked Sendable {}
extension PreviewTarget: @unchecked Sendable {}
extension PreviewOriginMode: @unchecked Sendable {}
extension PreviewRoot: @unchecked Sendable {}
extension FilePreviewKind: @unchecked Sendable {}
extension PreviewContentType: @unchecked Sendable {}
extension PreviewStatDecision: @unchecked Sendable {}
extension PreviewNavigationDecision: @unchecked Sendable {}

// Batch 5: profiles and Hermes Bots.
extension BotRoster: @unchecked Sendable {}
extension BotSession: @unchecked Sendable {}
extension BotMeta: @unchecked Sendable {}
extension BotMetaPatch: @unchecked Sendable {}
extension BotMetaSaveOutcome: @unchecked Sendable {}
extension BotChatOpen: @unchecked Sendable {}
extension ProfileDetails: @unchecked Sendable {}
extension ProfileConfigureRequest: @unchecked Sendable {}
extension ProfileConfigureOutcome: @unchecked Sendable {}
extension ProfileCreateRequest: @unchecked Sendable {}
extension ProfileCreateOutcome: @unchecked Sendable {}
extension ProfileCreateReceipt: @unchecked Sendable {}
extension ProfileAsset: @unchecked Sendable {}
extension ProfileDeleteOutcome: @unchecked Sendable {}
extension RoutineList: @unchecked Sendable {}
extension RoutineAction: @unchecked Sendable {}
extension RoutineJob: @unchecked Sendable, Identifiable {
    public var id: String { jobId }
}

// Batch 6: Capabilities.
extension CapabilityPick: @unchecked Sendable, Identifiable { public var id: String { name } }
extension SkillRow: @unchecked Sendable, Identifiable { public var id: String { name } }
extension SkillContent: @unchecked Sendable {}
extension HubSkill: @unchecked Sendable, Identifiable { public var id: String { identifier } }
extension HubSearch: @unchecked Sendable {}
extension HubPreview: @unchecked Sendable {}
extension ActionStatus: @unchecked Sendable {}
extension ToolsetRow: @unchecked Sendable, Identifiable { public var id: String { name } }
extension ToolsetToggleOutcome: @unchecked Sendable {}
extension TerminalBackend: @unchecked Sendable, Identifiable { public var id: String { name } }
extension TerminalBackends: @unchecked Sendable {}
extension McpServer: @unchecked Sendable, Identifiable { public var id: String { name } }
extension McpServerDraft: @unchecked Sendable {}
extension McpCatalogEntry: @unchecked Sendable, Identifiable { public var id: String { name } }
extension McpTool: @unchecked Sendable, Identifiable { public var id: String { name } }
extension McpTestOutcome: @unchecked Sendable {}
extension BackendPlugin: @unchecked Sendable, Identifiable { public var id: String { key } }
extension PluginToggleOutcome: @unchecked Sendable {}
extension PluginCatalogEntry: @unchecked Sendable, Identifiable { public var id: String { name } }
extension PluginCatalogLookup: @unchecked Sendable {}
extension PluginInspection: @unchecked Sendable {}
extension PluginInstallRequest: @unchecked Sendable {}
extension PluginInstallStatus: @unchecked Sendable {}
extension PluginLiveServer: @unchecked Sendable, Identifiable { public var id: String { name } }
extension PluginInstallOutcome: @unchecked Sendable {}
extension ConnectorInfo: @unchecked Sendable, Identifiable { public var id: String { slug } }
extension ConnectorList: @unchecked Sendable {}
extension ConnectorAccount: @unchecked Sendable, Identifiable { public var id: String { connectionId } }
extension ConnectorTarget: @unchecked Sendable {}
extension ConnectorOperation: @unchecked Sendable {}
extension ConnectorTool: @unchecked Sendable, Identifiable { public var id: String { slug } }
extension SkillHubHit: @unchecked Sendable, Identifiable { public var id: String { name } }
extension ModelInfo: @unchecked Sendable {}
extension SettingsModelCapabilities: @unchecked Sendable {}
extension SettingsModelMeta: @unchecked Sendable {}
extension SettingsModelProvider: @unchecked Sendable {}
extension SettingsModelOptions: @unchecked Sendable {}
extension RecommendedDefaultModel: @unchecked Sendable {}
extension AuxReasoningUpdate: @unchecked Sendable {}
extension ModelAssignmentRequest: @unchecked Sendable {}
extension StaleAuxPin: @unchecked Sendable {}
extension ModelSetOutcome: @unchecked Sendable {}
extension AuxiliaryEffectiveRoute: @unchecked Sendable {}
extension AuxiliaryTaskAssignment: @unchecked Sendable {}
extension AuxiliaryModelsState: @unchecked Sendable {}
extension MoaModelSlot: @unchecked Sendable {}
extension MoaPreset: @unchecked Sendable {}
extension MoaConfig: @unchecked Sendable {}
extension EnvVarProviderProfile: @unchecked Sendable {}
extension EnvVarEntry: @unchecked Sendable {}
extension ProviderValidationOutcome: @unchecked Sendable {}
extension OAuthProviderStatus: @unchecked Sendable {}
extension OAuthProviderInfo: @unchecked Sendable {}
extension OAuthStartSession: @unchecked Sendable {}
extension OAuthPollState: @unchecked Sendable {}
extension OAuthSubmitOutcome: @unchecked Sendable {}
extension CustomEndpointModelDetail: @unchecked Sendable {}
extension CustomEndpoint: @unchecked Sendable {}
extension CustomEndpointUpsertRequest: @unchecked Sendable {}
extension CustomEndpointValidationOutcome: @unchecked Sendable {}
extension CustomEndpointMutationResult: @unchecked Sendable {}
extension CustomEndpointActivated: @unchecked Sendable {}

// Slice 3 (Profiles) records.
extension ProfileListEntry: @unchecked Sendable {}
extension ProfileRestCreateRequest: @unchecked Sendable {}
extension ProfileRestCreateOutcome: @unchecked Sendable {}
extension ProfileRenameOutcome: @unchecked Sendable {}
extension ProfileSoulDocument: @unchecked Sendable {}
extension ProfileDescribeAutoOutcome: @unchecked Sendable {}
extension ProfileExportOutcome: @unchecked Sendable {}
extension ProfileImportOutcome: @unchecked Sendable {}

// Native P2P (HyperDHT through Bare Kit).
extension P2pInvitePreview: @unchecked Sendable {}
extension P2pInviteErrorKind: @unchecked Sendable {}
extension P2pInviteSecret: @unchecked Sendable {}
extension P2pPairingInput: @unchecked Sendable {}
extension P2pPairingInputError: @unchecked Sendable {}
extension P2pRedeemStage: @unchecked Sendable {}
extension P2pRedeemOutcome: @unchecked Sendable {}

extension SessionInfoUpdate {
    /// Nothing known yet.
    public static let empty = SessionInfoUpdate(
        model: nil, provider: nil, reasoningEffort: nil, fast: nil, serviceTier: nil, approvalMode: nil, yolo: nil,
        running: nil, title: nil, cwd: nil, profileName: nil, contextLength: nil
    )

    /// `self` with every field `update` carries applied (frames only carry what changed).
    public func merged(with update: SessionInfoUpdate) -> SessionInfoUpdate {
        SessionInfoUpdate(
            model: update.model ?? model,
            provider: update.provider ?? provider,
            reasoningEffort: update.reasoningEffort ?? reasoningEffort,
            fast: update.fast ?? fast,
            serviceTier: update.serviceTier ?? serviceTier,
            approvalMode: update.approvalMode ?? approvalMode,
            yolo: update.yolo ?? yolo,
            running: update.running ?? running,
            title: update.title ?? title,
            cwd: update.cwd ?? cwd,
            profileName: update.profileName ?? profileName,
            contextLength: update.contextLength ?? contextLength
        )
    }
}

extension CreateSessionOptions {
    public static let inherit = CreateSessionOptions(model: nil, provider: nil, reasoning: nil, fast: nil, cwd: nil)
}

extension GatewayConfig {
    /// Typed view of `mode` (`"remote"` / `"ssh"` / `"p2p"`); unknown values read as `.remote`.
    public enum ConnectionMode: String, CaseIterable, Sendable {
        case remote
        case ssh
        /// Paired with an invite code; dialled over HyperDHT by the app's P2P runtime.
        case p2p
    }

    public var connectionMode: ConnectionMode {
        get { ConnectionMode(rawValue: mode) ?? .remote }
        set { mode = newValue.rawValue }
    }

    public var isSSH: Bool { connectionMode == .ssh }

    public var isP2P: Bool { connectionMode == .p2p }

    /// The SF Symbol lists and menus show for how the gateway is reached.
    public var connectionSystemImage: String {
        switch connectionMode {
        case .remote: "globe"
        case .ssh: "lock.shield"
        case .p2p: "point.3.connected.trianglepath.dotted"
        }
    }

    /// The runnable command that revokes this device on the server, for after the gateway is
    /// removed here (removing it only deletes the device key on this device). Targets the default
    /// instance so it runs as pasted (dialog copy notes `--instance NAME` for non-default
    /// instances); the target is the label `hermes-p2p list` shows, or the device's full public
    /// key when the server gave none, quoted for a POSIX shell. `nil` when neither is known, or
    /// for a gateway that is not P2P.
    public var p2pUnpairCommandHint: String? {
        guard isP2P else { return nil }
        let label = p2pLabel?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        let device = p2pDevicePublicKey?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        let target = label.isEmpty ? device : label
        guard !target.isEmpty else { return nil }
        return "hermes-p2p unpair '\(target.replacingOccurrences(of: "'", with: "'\\''"))'"
    }

    /// Confirmation message shown before removing this gateway. For P2P gateways, explains that
    /// deleting here only removes this device's key, shows the runnable `hermes-p2p unpair`
    /// command, and notes `--instance NAME` for a non-default instance.
    public var removalConfirmationMessage: String {
        if isSSH {
            return "Its saved token and SSH private key (if not shared by another gateway) go too. Chats stay on the gateway."
        }
        guard isP2P else { return "Its saved \(credential == .password ? "sign-in" : "token") goes too. Chats stay on the gateway." }
        let start = "Its device key is deleted from this device; chats stay on the gateway."
        guard let command = p2pUnpairCommandHint else {
            return start + " To revoke this device on the server too, run hermes-p2p unpair there with the label hermes-p2p list shows for it (for a non-default instance, add --instance NAME)."
        }
        return start + " To revoke this device on the server too, run there (for a non-default instance, add --instance NAME):\n\n" + command
    }

    /// Typed view of `credentialKind`; unknown values read as `.sessionToken` (the core's default).
    public enum CredentialKind: String, CaseIterable, Hashable, Sendable {
        case password
        case sessionToken = "session_token"
        case ticket

        public static let sshCases: [Self] = [.sessionToken, .ticket]
        public var label: String {
            switch self { case .password: "Password"; case .sessionToken: "Session token"; case .ticket: "Gateway ticket" }
        }
        /// New Direct gateways default to Password; existing gateways keep their kind; SSH never uses Password.
        public static func initial(for existing: GatewayConfig?, mode: ConnectionMode) -> Self {
            guard let kind = existing?.credential else { return mode == .ssh ? .sessionToken : .password }
            return (mode == .ssh && kind == .password) ? .sessionToken : kind
        }
    }

    public var credential: CredentialKind {
        get { CredentialKind(rawValue: credentialKind) ?? .sessionToken }
        set { credentialKind = newValue.rawValue }
    }

    /// Password gateway with no stored session; an unreadable Keychain is unknown, not signed out.
    public var isSignedOutPassword: Bool { credential == .password && !hasAuthToken && tokenUnreadableReason == nil }

    /// One-line address for lists: `user@host:port` over SSH, the server key's fingerprint over
    /// P2P, else the endpoint.
    public var addressSummary: String {
        switch connectionMode {
        case .remote:
            return endpoint
        case .ssh:
            let host = sshHost ?? "?"
            let user = sshUser.map { $0.isEmpty ? "" : "\($0)@" } ?? ""
            let port = sshPort.map { ":\($0)" } ?? ""
            return "ssh \(user)\(host)\(port)"
        case .p2p:
            let key = p2pServerKey?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            return "P2P · \(key.isEmpty ? "paired" : p2pKeyFingerprint(hexKey: key))"
        }
    }
}

extension HermesError {
    /// Human-readable text for alerts and inline errors (the generated `errorDescription`
    /// is a debug dump of the enum case).
    public var message: String {
        switch self {
        case .GatewayNotFound(let id): "Gateway “\(id)” was not found."
        case .DuplicateGateway(let id): "A gateway with id “\(id)” already exists."
        case .NoActiveGateway: "No active gateway is configured."
        case .InvalidConfig(let message): "Invalid configuration: \(message)"
        case .Storage(let message): "Could not update stored settings: \(message)"
        case .Connection(let message): "Connection failed: \(message)"
        case .P2p(_, let message): message
        case .NotConnected: "Not connected to a gateway."
        // A P2P dial's timeout carries a whole sentence (what timed out and what to check).
        case .Timeout(let method) where method.hasSuffix("."): method
        case .Timeout(let method): "The gateway did not answer “\(method)” in time."
        case .Rpc(let code, let message): "Gateway error \(code): \(message)"
        case .Refused(let reason, let message): HermesError.refusalText(reason: reason, message: message)
        case .Unavailable(let message), .StalePrompt(let message): message
        case .Protocol(let message): "Unexpected gateway response: \(message)"
        }
    }
}

extension HermesError {
    /// Plain words for a canonical owner's typed refusal.
    static func refusalText(reason: String, message: String) -> String {
        switch reason {
        case "revision_conflict": "Someone else changed this session first. Try again."
        case "stale_generation": "That turn has already moved on."
        case "session_busy": "The session is busy with a turn. Try again when it finishes."
        case "not_found": "The gateway no longer has this session."
        case "permission_denied": "This gateway does not let this app do that."
        case "profile_mismatch": "This connection may not use that profile."
        case "runtime_draining": "The gateway is restarting. Try again shortly."
        case "invalid_params": "The gateway rejected the request (\(message))."
        case "process_not_found": "This session no longer owns that process."
        case "invalid_checkpoint": "The gateway has no such checkpoint."
        case "unsupported_projection": "This session runs in a separate worker; the gateway cannot show its agents or processes."
        case "unsupported_terminal_backend": "Checkpoints of this session's sandbox cannot be shown from the gateway host."
        // A backend that hands a prompt to the gateway owning a messaging chat says, for people,
        // why it could not and whether to send again (`tui_gateway/methods_prompt.py`).
        case "SESSION_OWNER_BUSY", "SESSION_OWNER_UNCONFIRMED", "SESSION_NOT_OWNED": message
        // A P2P invite the server turned down, or a gateway removed while it paired: the core
        // says what happened and what to do (`p2p/redeem.rs`).
        case "invite_invalid", "invite_expired", "invite_used", "invite_busy", "invite_bad_request", "gateway_removed": message
        // Password sign-in / bearer auth refusals: core supplies our own copy (`native_auth.rs`).
        case "wrong_password", "rate_limited", "no_password_login", "no_sign_in", "auth_unavailable",
             "sign_in_interrupted", "wrong_host", "browser_sign_in_only", "needs_secure_storage", "sign_in_required":
            message
        default: "The gateway refused (\(reason)): \(message)"
        }
    }
}

extension P2pInviteError {
    /// The core's own words for what is wrong with the code (`p2p/invite.rs`).
    public var message: String {
        switch self {
        case .TooLong(let message), .BadPrefix(let message), .BadFormat(let message), .BadChecksum(let message),
             .BadEncoding(let message), .BadJson(let message), .DuplicateKey(let message),
             .UnsupportedVersion(let message), .BadField(let message):
            message
        }
    }
}

extension P2pPairingInputError {
    /// The core's fixed, non-echoing message for what is wrong with the link or invite (`p2p/pairing_input.rs`).
    public var message: String {
        switch self {
        case .NotHermes(let message), .MalformedLink(let message), .UnsupportedLink(let message),
             .TooLong(let message), .Invite(_, let message):
            message
        }
    }
}

extension P2pTransportError {
    public var message: String {
        switch self {
        case .Closed: "The P2P runtime has stopped."
        case .StaleGeneration: "The P2P runtime restarted. Try again."
        case .Unavailable(let message): message
        case .Backpressure: "The P2P runtime is busy. Try again."
        case .Backoff: "The P2P runtime is restarting. Try again in a moment."
        case .Failed(let message): message
        }
    }
}

extension SecretStoreError {
    public var message: String {
        switch self {
        case .Unreadable(let message): "The Keychain could not be read: \(message)"
        case .Failed(let message): "The Keychain refused: \(message)"
        }
    }
}

extension CronJobExecution: @unchecked Sendable, Identifiable {}
extension CronManageJob: @unchecked Sendable, Identifiable {}
extension CronDeliveryTarget: @unchecked Sendable, Identifiable {}
extension CronBlueprintField: @unchecked Sendable {}
extension CronBlueprint: @unchecked Sendable, Identifiable {
    public var id: String { key }
}
extension CronBlueprintSlotValue: @unchecked Sendable {}
extension CronJobCreateInput: @unchecked Sendable {}
extension CronJobUpdatePatch: @unchecked Sendable {}
extension CronCancelOutcome: @unchecked Sendable {}

extension MemoryProviderSummary: @unchecked Sendable, Identifiable {
    public var id: String { name }
}
extension MemoryStatus: @unchecked Sendable {}
extension MemoryResetOutcome: @unchecked Sendable {}
extension CuratorStatus: @unchecked Sendable {}
extension CuratorRunOutcome: @unchecked Sendable {}
extension MemoryProviderFieldOption: @unchecked Sendable {}
extension MemoryProviderField: @unchecked Sendable, Identifiable {
    public var id: String { key }
}
extension MemoryProviderConfig: @unchecked Sendable {}
extension MemoryProviderConfigValue: @unchecked Sendable {}
extension MemoryProviderOAuthStatus: @unchecked Sendable {}

extension DelegationBackendInfo: @unchecked Sendable, Identifiable {
    public var id: String { name }
}
extension DelegationModelRoute: @unchecked Sendable, Identifiable {
    public var id: String { name }
}
extension DelegationProfileRoute: @unchecked Sendable, Identifiable {
    public var id: String { name }
}
extension DelegationRoutingState: @unchecked Sendable {}
extension DelegationModelMapSaveOutcome: @unchecked Sendable {}
extension DelegationProfileRoutesSaveOutcome: @unchecked Sendable {}
extension DelegationActiveSubagent: @unchecked Sendable, Identifiable {
    public var id: String { subagentId }
}
extension DelegationLiveStatus: @unchecked Sendable {}
extension DelegationRouteValidation: @unchecked Sendable {}

extension MessagingEnvVarInfo: @unchecked Sendable, Identifiable {
    public var id: String { key }
}
extension MessagingPlatformEnvUpdate: @unchecked Sendable {}
extension MessagingPlatformInfo: @unchecked Sendable, Identifiable {}
extension MessagingPlatformTestResult: @unchecked Sendable {}
extension MessagingPlatformUpdateResult: @unchecked Sendable {}
extension PairingUser: @unchecked Sendable, Identifiable {
    public var id: String { requestId ?? "\(platform):\(userId)" }
}
extension PairingState: @unchecked Sendable {}
extension RelayLinkCode: @unchecked Sendable {}
extension RelayLinkCodeState: @unchecked Sendable {}
extension RelayLinkedAccount: @unchecked Sendable, Identifiable {
    public var id: String { "\(platform):\(platformUserId)" }
}
extension RelayPlatformLinks: @unchecked Sendable, Identifiable {
    public var id: String { platform }
}
extension RelayLinksState: @unchecked Sendable {}
extension TelegramOnboardingStart: @unchecked Sendable {}
extension TelegramOnboardingStatus: @unchecked Sendable {}
extension TelegramOnboardingApplyOutcome: @unchecked Sendable {}
extension WebhookCreateRequest: @unchecked Sendable {}
extension WebhookRoute: @unchecked Sendable, Identifiable {
    public var id: String { name }
}
extension WebhooksState: @unchecked Sendable {}
extension WebhookEnableOutcome: @unchecked Sendable {}
extension WebhookCreateOutcome: @unchecked Sendable {}

// Vault & Billing (`Batch 8 Slice 7`)
extension VaultItem: @unchecked Sendable, Identifiable {}
extension VaultSource: @unchecked Sendable, Identifiable {
    public var id: String { name }
}
extension VaultAddRequest: @unchecked Sendable, CustomDebugStringConvertible {
    public var debugDescription: String {
        "VaultAddRequest(kind: \(kind), label: \(label), origin: \(origin), secrets: <redacted>)"
    }
}
extension UsageModel: @unchecked Sendable {}
extension PlanUsageGauge: @unchecked Sendable, Identifiable {
    public var id: String { label }
}
extension PlanUsage: @unchecked Sendable {}
extension BillingCardInfo: @unchecked Sendable {}
extension BillingPaymentMethod: @unchecked Sendable {}
extension BillingMonthlyCap: @unchecked Sendable {}
extension BillingAutoReloadCard: @unchecked Sendable {}
extension BillingAutoReload: @unchecked Sendable {}
extension BillingState: @unchecked Sendable {}
extension BillingChargeOutcome: @unchecked Sendable {}
extension BillingChargeStatus: @unchecked Sendable {}
extension BillingMutationOutcome: @unchecked Sendable {}
extension CurrentSubscription: @unchecked Sendable {}
extension SubscriptionTierOption: @unchecked Sendable, Identifiable {
    public var id: String { tierId }
}
extension SubscriptionState: @unchecked Sendable {}
extension SubscriptionPreview: @unchecked Sendable {}
extension SubscriptionUpgradeOutcome: @unchecked Sendable {}
extension BillingAmountValidation: @unchecked Sendable {}
extension BillingAutoReloadValidation: @unchecked Sendable {}

// Batch 9 Slice 3: Command Center & Session Import.
extension GatewayPlatformStatus: @unchecked Sendable, Identifiable {
    public var id: String { name }
}
extension GatewayStatusSummary: @unchecked Sendable {}
extension SystemMemoryStats: @unchecked Sendable {}
extension SystemDiskStats: @unchecked Sendable {}
extension SystemProcessStats: @unchecked Sendable {}
extension GatewaySystemStats: @unchecked Sendable {}
extension GatewayLogsResponse: @unchecked Sendable {}
extension AnalyticsDailyEntry: @unchecked Sendable, Identifiable {
    public var id: String { day }
}
extension AnalyticsModelEntry: @unchecked Sendable, Identifiable {
    public var id: String { model }
}
extension AnalyticsToolEntry: @unchecked Sendable, Identifiable {
    public var id: String { tool }
}
extension AnalyticsSkillEntry: @unchecked Sendable, Identifiable {
    public var id: String { skill }
}
extension AnalyticsSkillsSummary: @unchecked Sendable {}
extension AnalyticsTotals: @unchecked Sendable {}
extension GatewayAnalytics: @unchecked Sendable {}
extension ForeignSessionRow: @unchecked Sendable, Identifiable {}
extension ForeignSessionPage: @unchecked Sendable {}
extension ForeignTurn: @unchecked Sendable {}
extension ForeignSessionPreview: @unchecked Sendable {}
extension ForeignSessionImportOutcome: @unchecked Sendable {}
extension I18nLanguageEntry: @unchecked Sendable, Identifiable {}
extension I18nLanguagesOutcome: @unchecked Sendable {}
extension I18nCatalogOutcome: @unchecked Sendable {}
extension ElevenLabsVoiceEntry: @unchecked Sendable {}
extension ElevenLabsVoicesOutcome: @unchecked Sendable {}
extension VoiceSpeakOutcome: @unchecked Sendable {}
extension VoiceTranscribeOutcome: @unchecked Sendable {}
extension WakeDetectedEvent: @unchecked Sendable {}
extension WakeFeedOutcome: @unchecked Sendable {}
extension WakeInputDeviceInfo: @unchecked Sendable {}
extension WakePauseOutcome: @unchecked Sendable {}
extension WakeResumeOutcome: @unchecked Sendable {}
extension WakeStartOutcome: @unchecked Sendable {}
extension WakeStatusOutcome: @unchecked Sendable {}
extension WakeStopOutcome: @unchecked Sendable {}
extension StarmapCluster: @unchecked Sendable {}
extension StarmapEdge: @unchecked Sendable {}
extension StarmapGraphOutcome: @unchecked Sendable {}
extension StarmapMemoryDoc: @unchecked Sendable {}
extension StarmapMutationOutcome: @unchecked Sendable {}
extension StarmapNode: @unchecked Sendable {}
extension StarmapNodeDetailOutcome: @unchecked Sendable {}
extension StarmapStats: @unchecked Sendable {}
extension PetDraftEntry: @unchecked Sendable {}
extension PetExportOutcome: @unchecked Sendable {}
extension PetGalleryEntry: @unchecked Sendable {}
extension PetGalleryOutcome: @unchecked Sendable {}
extension PetGenProviderEntry: @unchecked Sendable {}
extension PetGenerateOutcome: @unchecked Sendable {}
extension PetGenerateProgressEvent: @unchecked Sendable {}
extension PetGenerateStatusOutcome: @unchecked Sendable {}
extension PetHatchOutcome: @unchecked Sendable {}
extension PetHatchProgressEvent: @unchecked Sendable {}
extension PetInfoMetaOutcome: @unchecked Sendable {}
extension PetInfoOutcome: @unchecked Sendable {}
extension PetScaleOutcome: @unchecked Sendable {}
extension PetSlugOutcome: @unchecked Sendable {}
extension PetThumbOutcome: @unchecked Sendable {}

// Sidebar rows built by the core's sidebar rules (`cron_jobs.rs`, `messaging_sections.rs`,
// `workspace.rs`).
extension CronSessionRow: @unchecked Sendable, Identifiable {
    public var id: String { session.sessionId }
}
extension CronJobGroup: @unchecked Sendable, Identifiable {}
extension PinnedRow: @unchecked Sendable, Identifiable {}
extension MessagingRow: @unchecked Sendable, Identifiable {
    public var id: String { session.sessionId }
    public var isCron: Bool { cronJob != nil }
}
extension MessagingTopic: @unchecked Sendable, Identifiable {}
extension MessagingConversationGroup: @unchecked Sendable, Identifiable {}
extension MessagingSection: @unchecked Sendable, Identifiable {
    public var id: String { source }
}

extension SyntaxToken: @unchecked Sendable {}
extension SyntaxTokenKind: @unchecked Sendable {}

// Code view (`core/src/code_view.rs`).
extension CodeLanguage: @unchecked Sendable {}
extension CodeTokenKind: @unchecked Sendable {}
extension CodeSpan: @unchecked Sendable {}
extension CodeLine: @unchecked Sendable {}
extension CodeHighlightEngine: @unchecked Sendable {}
extension CodeHighlight: @unchecked Sendable {}
extension CodeMatch: @unchecked Sendable {}
extension DiffGutterKind: @unchecked Sendable {}
extension DiffGutterMark: @unchecked Sendable {}

// Bot roster rows and their looks (`bots.rs`).
extension RosterBot: @unchecked Sendable {}
extension BotMentionItem: @unchecked Sendable {}
extension BotRosterSection: @unchecked Sendable {}
extension BotAppearance: @unchecked Sendable {}
extension BotAvatarPick: @unchecked Sendable {}
extension BotCapabilityPicks: @unchecked Sendable {}
extension BotCapabilityKind: @unchecked Sendable {}

// The shared presentation rules (`core/src/design`).
extension BotRowStatus: @unchecked Sendable {}
extension BotRingKind: @unchecked Sendable {}
extension BotMarkPalette: @unchecked Sendable {}

extension ProjectGroup: @unchecked Sendable {}
extension ConfirmationKind: @unchecked Sendable {}
extension ConfirmationText: @unchecked Sendable {}

extension CompletionTrigger: @unchecked Sendable {}

// Kanban K1 (`core/src/kanban.rs`).
extension KanbanBoard: @unchecked Sendable {}
extension KanbanColumn: @unchecked Sendable, Identifiable {
    public var id: String { key }
}
extension KanbanCard: @unchecked Sendable, Identifiable {}
extension KanbanProgress: @unchecked Sendable {}
extension KanbanTaskDetail: @unchecked Sendable {}
extension KanbanTask: @unchecked Sendable, Identifiable {}
extension KanbanLinkedTask: @unchecked Sendable, Identifiable {}
extension KanbanChildResult: @unchecked Sendable, Identifiable {}
extension KanbanRun: @unchecked Sendable, Identifiable {}
extension KanbanComment: @unchecked Sendable, Identifiable {}
extension KanbanAttachment: @unchecked Sendable, Identifiable {}
extension KanbanBoardInfo: @unchecked Sendable, Identifiable {
    public var id: String { slug }
}

// Kanban K2–K3 records (`kanban.rs`, `notifications.rs`).
extension KanbanCreateTask: @unchecked Sendable {}
extension KanbanCreatedTask: @unchecked Sendable {}
extension KanbanAuxOutcome: @unchecked Sendable {}
extension KanbanDispatchOutcome: @unchecked Sendable {}
extension KanbanStatusCounts: @unchecked Sendable {}
extension KanbanNeedKind: @unchecked Sendable {}
extension KanbanNeed: @unchecked Sendable {}
extension KanbanNeedsScan: @unchecked Sendable {}
extension KanbanReplyOutcome: @unchecked Sendable {}
extension KanbanNotificationText: @unchecked Sendable {}

extension ConnectionStatus {
    public var isConnected: Bool {
        if case .connected = self { true } else { false }
    }
}

extension Error {
    /// The `message` of the core's errors (the generated `errorDescription` is a debug dump of the
    /// enum case), `localizedDescription` otherwise.
    public var hermesMessage: String {
        if let error = self as? HermesError { return error.message }
        if let error = self as? P2pInviteError { return error.message }
        if let error = self as? P2pPairingInputError { return error.message }
        if let error = self as? P2pTransportError { return error.message }
        if let error = self as? SecretStoreError { return error.message }
        return localizedDescription
    }
}
