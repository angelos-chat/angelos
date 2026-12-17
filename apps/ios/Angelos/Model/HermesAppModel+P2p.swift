import Foundation
import HermesCore

extension HermesAppModel {
    /// An invite redemption started from the gateway form, as the form shows it. It lives in the
    /// model (and the pairing itself in a detached task of the core), so closing the form or
    /// rotating the device does not lose a pairing under way.
    enum P2pRedeemState: Equatable {
        case idle
        case inProgress(P2pRedeemStage)
        case paired(GatewayConfig)
        /// The request went out but its answer was lost: the gateway is saved, marked pending,
        /// with its device key, and confirms itself on its first connect.
        case pending(GatewayConfig, message: String)
        case failed(String)

        var isPairing: Bool {
            if case .inProgress = self { return true }
            return false
        }
    }
}

/// Where a Hermes P2P pairing candidate originated (D3 / D7).
enum P2pPairingSource: String, Equatable, Sendable {
    case pasteOrType
    case cameraScan
    case photoImport
    case externalLink

    /// True only when opened from an OS deep link outside Angelos (`RootView.onOpenURL`).
    var isExternalLink: Bool { self == .externalLink }
}

/// Normative D3 security copy shared between the confirmation views and model tests.
enum P2pPairingCopy {
    static let persistentAccessNotice =
        "Pairing gives this device persistent owner access until revoked."
    static let externalLinkCommand = "hermes-p2p invite"
    static let externalLinkBannerPrefix =
        "This code came from a link opened outside Angelos. Pair only if you just ran "
    static let externalLinkBannerSuffix =
        " on your own server."
    static let externalLinkBanner =
        externalLinkBannerPrefix + externalLinkCommand + externalLinkBannerSuffix
    static let nameHintUnverifiedLabel = "Name hint (unverified)"
    static let clockSkewAdvice =
        "Expiry uses this device's clock; the server's clock decides."
    static let expiredAdvice =
        "This invite looks expired. The server's clock decides; if pairing fails, make a new invite."
    static let pairingInProgressNotice =
        "A pairing is already in progress. Wait for it to finish before opening another link."
    static let confirmationAlreadyOpenNotice =
        "Finish or cancel the current pairing before opening another link."
    static let gatewayEditorAlreadyOpenNotice =
        "Close the current gateway form before opening a pairing link."
    static let duplicateLinkInAnotherWindowNotice =
        "This pairing link is already open in another window."
    static let linkConfirmationClosedNotice =
        "Pairing confirmation closed. Reopen the link or scan the QR code to pair."
    static let linkExpiredError =
        "This pairing link is no longer available. Scan the QR code or open a fresh link."
}

/// A locally validated Hermes P2P pairing candidate ready for explicit confirmation (D2 / D3).
/// Holds the bearer invite solely inside core's opaque `P2pInviteSecret` handle so `description`,
/// `debugDescription`, string interpolation, and `dump()` never expose the invite code.
struct P2pParsedPairing: Equatable, CustomStringConvertible, CustomDebugStringConvertible, Sendable {
    let input: P2pPairingInput
    let source: P2pPairingSource

    var secret: P2pInviteSecret { input.secret }
    var preview: P2pInvitePreview { input.preview }
    var fromLink: Bool { input.fromLink }

    /// External deep links opened outside Angelos always display the D3 external-origin warning.
    var showsExternalLinkBanner: Bool { source.isExternalLink }

    var externalLinkBanner: String? {
        showsExternalLinkBanner ? P2pPairingCopy.externalLinkBanner : nil
    }

    static func == (lhs: P2pParsedPairing, rhs: P2pParsedPairing) -> Bool {
        lhs.preview == rhs.preview
            && lhs.fromLink == rhs.fromLink
            && lhs.source == rhs.source
    }

    var description: String {
        "P2pParsedPairing(source: \(source.rawValue), fromLink: \(fromLink), inviteId: \(preview.inviteId), serverFingerprint: \(preview.serverFingerprint), secret: \(secret))"
    }

    var debugDescription: String { description }
}

/// An invite code or pairing link as the form reads it, offline (`parseP2pPairingInput` /
/// `parseP2pPairingInputAt`, protocol/p2p-invite-v1.md §5): nothing yet, a validated candidate
/// carrying its opaque `P2pInviteSecret`, or a fixed non-echoing error message.
enum P2pInviteCheck: Equatable, CustomStringConvertible, CustomDebugStringConvertible, Sendable {
    case empty
    case valid(P2pParsedPairing)
    case invalid(String)

    init(_ rawInput: String, source: P2pPairingSource = .pasteOrType, now: Date? = nil) {
        guard !Self.trimOuterAsciiWhitespace(rawInput).isEmpty else {
            self = .empty
            return
        }
        do {
            let input: P2pPairingInput
            if let now {
                input = try parseP2pPairingInputAt(
                    input: rawInput,
                    nowUnixSecs: UInt64(max(0, floor(now.timeIntervalSince1970)))
                )
            } else {
                input = try parseP2pPairingInput(input: rawInput)
            }
            self = .valid(P2pParsedPairing(input: input, source: source))
        } catch {
            self = .invalid(error.hermesMessage)
        }
    }

    init(parsed: P2pParsedPairing) {
        self = .valid(parsed)
    }

    var parsed: P2pParsedPairing? {
        if case .valid(let parsed) = self { return parsed }
        return nil
    }

    var preview: P2pInvitePreview? {
        parsed?.preview
    }

    var secret: P2pInviteSecret? {
        parsed?.secret
    }

    var description: String {
        switch self {
        case .empty: "P2pInviteCheck.empty"
        case .valid(let parsed): "P2pInviteCheck.valid(\(parsed))"
        case .invalid(let message): "P2pInviteCheck.invalid(\(message))"
        }
    }

    var debugDescription: String { description }

    /// Strips only normative ASCII whitespace (`[ \t\r\n\v\f]`) so non-ASCII whitespace such as
    /// U+00A0 or U+FEFF reaches core's strict parser rather than being silently stripped.
    static func trimOuterAsciiWhitespace(_ text: String) -> Substring {
        func isAsciiWs(_ b: UInt8) -> Bool {
            b == 0x20 || b == 0x09 || b == 0x0A || b == 0x0B || b == 0x0C || b == 0x0D
        }
        let utf8 = text.utf8
        var start = utf8.startIndex
        var end = utf8.endIndex
        while start < end && isAsciiWs(utf8[start]) {
            start = utf8.index(after: start)
        }
        while end > start {
            let prev = utf8.index(before: end)
            if isAsciiWs(utf8[prev]) {
                end = prev
            } else {
                break
            }
        }
        return text[start..<end]
    }
}

/// Result of evaluating one or more QR payloads decoded from a camera frame or photo (D3 / D7 / D12).
enum P2pQrBatchResult: Equatable, CustomStringConvertible, CustomDebugStringConvertible, Sendable {
    case noCodesFound
    case single(P2pParsedPairing)
    case multiple([P2pParsedPairing])
    case invalid(String)

    var description: String {
        switch self {
        case .noCodesFound: "P2pQrBatchResult.noCodesFound"
        case .single(let parsed): "P2pQrBatchResult.single(\(parsed))"
        case .multiple(let items): "P2pQrBatchResult.multiple(\(items.count) items: \(items))"
        case .invalid(let message): "P2pQrBatchResult.invalid(\(message))"
        }
    }

    var debugDescription: String { description }
}

/// Evaluates raw QR string payloads through core's shared `parseP2pPairingInput(_at)`.
/// Deduplicates identical invites by full `P2pInvitePreview` (so invites sharing `t`/`inviteId`
/// with different server keys or bootstrap lists stay distinct) and never arbitrarily picks when
/// multiple distinct Hermes invites are present.
enum P2pQrBatchEvaluator {
    static func evaluate(
        payloads: [String],
        source: P2pPairingSource,
        now: Date? = nil
    ) -> P2pQrBatchResult {
        let nonEmpty = payloads.filter { !P2pInviteCheck.trimOuterAsciiWhitespace($0).isEmpty }
        guard !nonEmpty.isEmpty else { return .noCodesFound }

        var seenPayloads = Set<String>()
        var seenPreviews = Set<P2pInvitePreview>()
        var valid: [P2pParsedPairing] = []
        var bestError: (rank: Int, message: String)?

        for payload in nonEmpty {
            guard seenPayloads.insert(payload).inserted else { continue }
            do {
                let input: P2pPairingInput
                if let now {
                    input = try parseP2pPairingInputAt(
                        input: payload,
                        nowUnixSecs: UInt64(max(0, floor(now.timeIntervalSince1970)))
                    )
                } else {
                    input = try parseP2pPairingInput(input: payload)
                }
                if seenPreviews.insert(input.preview).inserted {
                    valid.append(P2pParsedPairing(input: input, source: source))
                }
            } catch let err as P2pPairingInputError {
                let rank = errorSpecificityRank(err)
                if bestError == nil || rank > bestError!.rank {
                    bestError = (rank, err.hermesMessage)
                }
            } catch {
                if bestError == nil {
                    bestError = (0, error.hermesMessage)
                }
            }
        }

        if valid.count == 1 {
            return .single(valid[0])
        }
        if valid.count > 1 {
            return .multiple(valid)
        }
        return .invalid(bestError?.message ?? "Not a Hermes pairing link or invite code.")
    }

    private static func errorSpecificityRank(_ error: P2pPairingInputError) -> Int {
        switch error {
        case .NotHermes: 1
        case .TooLong: 2
        case .MalformedLink: 3
        case .Invite: 4
        case .UnsupportedLink: 5
        }
    }
}

/// Outcome of routing an external `hermes-p2p://pair` URL into the model's modal queue.
enum P2pIncomingLinkOutcome: Equatable, Sendable {
    case enqueued(token: UUID)
    case duplicateIgnored
    case busy(notice: String)
    case rejected(message: String)
}

/// Sleep-inclusive monotonic clock (`ContinuousClock` in production, controllable manual clock in
/// tests) used for expiring abandoned unconsumed `hermes-p2p://pair` links (`P2pTasks.pendingLinkTTL`).
protocol PendingLinkClocking: Sendable {
    var now: ContinuousClock.Instant { get }
    func sleep(until deadline: ContinuousClock.Instant) async throws
}

/// Default production clock backed by `ContinuousClock` (`mach_continuous_time` on Darwin /
/// `CLOCK_BOOTTIME` on Linux), which keeps advancing while the device sleeps.
struct SystemContinuousPendingLinkClock: PendingLinkClocking {
    var now: ContinuousClock.Instant { ContinuousClock.now }

    func sleep(until deadline: ContinuousClock.Instant) async throws {
        try await ContinuousClock().sleep(until: deadline)
    }
}

/// In-memory one-shot box entry for an external `hermes-p2p://pair` link.
/// `createdAt` is recorded on `pendingLinkClock` (`ContinuousClock`, which keeps counting through
/// device sleep) so wall-clock changes cannot expire or extend pending links.
struct PendingP2pLinkEntry: CustomStringConvertible, CustomDebugStringConvertible {
    let parsed: P2pParsedPairing
    let createdAt: ContinuousClock.Instant
    var window: String?

    var description: String {
        "PendingP2pLinkEntry(window: \(window ?? "nil"), parsed: \(parsed))"
    }

    var debugDescription: String { description }
}

/// Tracks a live `GatewayEditorView` currently showing an unsubmitted P2P invite confirmation.
struct P2pConfirmingEntry: Equatable {
    let inviteId: String
    let window: String?
}

/// Single-generation input coordinator for the new-gateway P2P pairing form (D3 / D7 / D12).
/// Keeps typing/paste, QR camera scanning, photo import, candidate selection, mode switches,
/// pairing start, clear, and dismissal on one monotonic `inputGeneration`:
/// - Any superseding action bumps `inputGeneration` so late async results are discarded.
/// - Async results never silently replace an already-confirmed candidate (`hasConfirmedCandidate`)
///   or an active/pending pairing (`isPairing || isPairedPending`).
struct P2pPairingFormState: Equatable, Sendable {
    enum AuxSheet: Identifiable, Equatable, Sendable {
        case scanner(generation: UInt64)
        case chooseCandidate(id: UUID, generation: UInt64, candidates: [P2pParsedPairing])

        var id: String {
            switch self {
            case .scanner(let generation): "qr-scanner-\(generation)"
            case .chooseCandidate(let id, _, _): "qr-pick-\(id.uuidString)"
            }
        }

        var generation: UInt64 {
            switch self {
            case .scanner(let generation): generation
            case .chooseCandidate(_, let generation, _): generation
            }
        }
    }

    private(set) var inputGeneration: UInt64 = 0
    private(set) var isAlive: Bool = true
    private(set) var isP2pNewMode: Bool = true
    private(set) var inviteText: String = ""
    private(set) var inviteCheck: P2pInviteCheck = P2pInviteCheck("")
    private(set) var decodingPhoto: Bool = false
    private(set) var activePhotoGeneration: UInt64?
    private(set) var photoError: String?
    private(set) var auxSheet: AuxSheet?
    var redeemFailureDismissed: Bool = false

    init(isP2pNewMode: Bool = true) {
        self.isP2pNewMode = isP2pNewMode
    }

    /// True when a valid invite candidate is loaded under an enabled Pair button.
    var hasConfirmedCandidate: Bool {
        inviteCheck.secret != nil
    }

    var hasNonTextLoadedInvite: Bool {
        guard let parsed = inviteCheck.parsed else { return false }
        return parsed.source != .pasteOrType
    }

    func canPair(isAnyPairingInProgress: Bool) -> Bool {
        isP2pNewMode && !isAnyPairingInProgress && !decodingPhoto && hasConfirmedCandidate
    }

    mutating func markAppeared() {
        isAlive = true
    }

    /// Whether a view `onDisappear` is transient because the editor sheet is still presented in
    /// `HermesAppModel` while covered by a nested auxiliary sheet (`QrScannerSheet` /
    /// `QrCandidatePickerList`) or a system child picker (`PhotosPicker` / `fileImporter`), e.g.
    /// when UIKit adapts sheets to full-screen covers in iPhone landscape (Codex 2 / Agy 1 / Claude 1).
    func isTransientDisappearance(
        showingSystemPicker: Bool,
        isEditorStillPresentedInModel: Bool
    ) -> Bool {
        isEditorStillPresentedInModel && (auxSheet != nil || showingSystemPicker)
    }

    /// Handles `GatewayEditorView.onDisappear`. Returns `true` iff this is a real dismissal
    /// (having called `markDismissed()`), or `false` when a nested sheet or system picker is
    /// transiently covering the still-presented editor.
    @discardableResult
    mutating func handleViewDisappear(
        showingSystemPicker: Bool,
        isEditorStillPresentedInModel: Bool
    ) -> Bool {
        guard !isTransientDisappearance(
            showingSystemPicker: showingSystemPicker,
            isEditorStillPresentedInModel: isEditorStillPresentedInModel
        ) else {
            return false
        }
        markDismissed()
        return true
    }

    /// Called when the form truly dismisses: invalidates all in-flight photo/camera/candidate work.
    mutating func markDismissed() {
        isAlive = false
        inputGeneration &+= 1
        decodingPhoto = false
        activePhotoGeneration = nil
        auxSheet = nil
    }

    /// Called when the connection mode picker changes. Leaving P2P (or switching back) bumps the
    /// generation and invalidates any pending photo/camera work.
    mutating func setP2pNewMode(_ enabled: Bool) {
        guard isP2pNewMode != enabled else { return }
        isP2pNewMode = enabled
        inputGeneration &+= 1
        decodingPhoto = false
        activePhotoGeneration = nil
        if !enabled {
            auxSheet = nil
        }
    }

    /// User typed or pasted into the invite field: bumps generation, invalidates any in-flight
    /// photo/camera decode, clears photo error, and re-evaluates the text.
    mutating func userEditedInviteText(_ text: String, now: Date? = nil) {
        inputGeneration &+= 1
        decodingPhoto = false
        activePhotoGeneration = nil
        auxSheet = nil
        inviteText = text
        inviteCheck = P2pInviteCheck(text, source: .pasteOrType, now: now)
        photoError = nil
        redeemFailureDismissed = true
    }

    /// Explicit clear ("Use a Different Code" / "Clear Code"): bumps generation and removes any
    /// loaded candidate so the user can enter, scan, or choose another code.
    mutating func clearLoadedPairing() {
        inputGeneration &+= 1
        decodingPhoto = false
        activePhotoGeneration = nil
        auxSheet = nil
        inviteText = ""
        inviteCheck = P2pInviteCheck("")
        photoError = nil
        redeemFailureDismissed = true
    }

    /// Called immediately before starting redemption in `pair()`: bumps generation so no stale
    /// photo/camera result can alter the invite during redemption.
    mutating func beginPairing() {
        inputGeneration &+= 1
        decodingPhoto = false
        activePhotoGeneration = nil
        auxSheet = nil
        redeemFailureDismissed = false
    }

    /// Load an external deep-link candidate when the `.newFromLink` editor appears.
    /// Never replaces an existing confirmation or an active/pending pairing.
    @discardableResult
    mutating func applyExternalLink(
        _ parsed: P2pParsedPairing,
        isPairing: Bool = false,
        isPairedPending: Bool = false
    ) -> Bool {
        guard isAlive, isP2pNewMode, !isPairing, !isPairedPending, !hasConfirmedCandidate else {
            return false
        }
        inputGeneration &+= 1
        decodingPhoto = false
        activePhotoGeneration = nil
        auxSheet = nil
        inviteText = ""
        inviteCheck = P2pInviteCheck(parsed: parsed)
        photoError = nil
        redeemFailureDismissed = true
        return true
    }

    mutating func setLinkExpiredError(_ message: String) {
        photoError = message
    }

    /// Begin an in-app QR camera scan. Returns the generation token to stamp on the scan session,
    /// or `nil` if a confirmation is already loaded or pairing is active.
    @discardableResult
    mutating func beginCameraScan(isPairing: Bool, isPairedPending: Bool) -> UInt64? {
        guard isAlive, isP2pNewMode, !isPairing, !isPairedPending, !hasConfirmedCandidate else {
            return nil
        }
        inputGeneration &+= 1
        let gen = inputGeneration
        decodingPhoto = false
        activePhotoGeneration = nil
        photoError = nil
        auxSheet = .scanner(generation: gen)
        return gen
    }

    /// Apply a camera scan selection only if its generation is still current and no confirmation
    /// or active/pending pairing exists.
    @discardableResult
    mutating func applyCameraResult(
        _ parsed: P2pParsedPairing,
        generation: UInt64,
        isPairing: Bool,
        isPairedPending: Bool
    ) -> Bool {
        guard isAlive,
              isP2pNewMode,
              !isPairing,
              !isPairedPending,
              generation == inputGeneration,
              !hasConfirmedCandidate
        else { return false }
        auxSheet = nil
        inviteText = ""
        inviteCheck = P2pInviteCheck(parsed: parsed)
        photoError = nil
        redeemFailureDismissed = true
        return true
    }

    /// Begin decoding a picked photo. Returns the generation token for that decode task, or `nil`
    /// if a confirmation is already loaded or pairing is active.
    @discardableResult
    mutating func beginPhotoImport(isPairing: Bool, isPairedPending: Bool) -> UInt64? {
        guard isAlive, isP2pNewMode, !isPairing, !isPairedPending, !hasConfirmedCandidate else {
            return nil
        }
        inputGeneration &+= 1
        let gen = inputGeneration
        decodingPhoto = true
        activePhotoGeneration = gen
        photoError = nil
        auxSheet = nil
        return gen
    }

    /// Apply the result of a photo decode only if its generation is still current and no
    /// confirmation or active/pending pairing exists.
    @discardableResult
    mutating func applyPhotoOutcome(
        _ outcome: QrImageDecodeOutcome,
        generation: UInt64,
        isPairing: Bool,
        isPairedPending: Bool
    ) -> Bool {
        if activePhotoGeneration == generation {
            decodingPhoto = false
            activePhotoGeneration = nil
        }
        guard isAlive,
              isP2pNewMode,
              !isPairing,
              !isPairedPending,
              generation == inputGeneration,
              !hasConfirmedCandidate
        else { return false }

        switch outcome {
        case .single(let parsed):
            inviteText = ""
            inviteCheck = P2pInviteCheck(parsed: parsed)
            photoError = nil
            redeemFailureDismissed = true
        case .multiple(let candidates):
            photoError = nil
            auxSheet = .chooseCandidate(id: UUID(), generation: generation, candidates: candidates)
        case .noCodesFound:
            photoError = "No QR code was found in that photo. Try another photo or paste the code."
        case .failed(let message):
            photoError = message
        }
        return true
    }

    /// Apply a candidate picked from the multi-QR photo chooser only if its generation matches
    /// and no confirmation or active/pending pairing exists.
    @discardableResult
    mutating func applyCandidatePick(
        _ parsed: P2pParsedPairing,
        generation: UInt64,
        isPairing: Bool,
        isPairedPending: Bool
    ) -> Bool {
        guard isAlive,
              isP2pNewMode,
              !isPairing,
              !isPairedPending,
              generation == inputGeneration,
              !hasConfirmedCandidate
        else { return false }
        auxSheet = nil
        inviteText = ""
        inviteCheck = P2pInviteCheck(parsed: parsed)
        photoError = nil
        redeemFailureDismissed = true
        return true
    }

    mutating func dismissAuxSheet() {
        guard auxSheet != nil else { return }
        auxSheet = nil
        inputGeneration &+= 1
    }
}

/// Mutable reference holder for `GatewayEditorView`'s teardown-sensitive state (in-flight tasks,
/// uncommitted SSH keys, and `saved` flag) so synchronous model-driven teardown always sees the
/// latest state and runs idempotently at most once (Codex 2 / Agy 1 / Claude 1).
@MainActor
final class GatewayEditorTeardownBox {
    /// Monotonic generations for UniFFI async calls (probes, sign-in/out): drop late results instead of `Task.cancel()`.
    var probeGeneration: UInt64 = 0
    var authGeneration: UInt64 = 0
    var qrPhotoDecodeTask: Task<Void, Never>?
    var keyImportTask: Task<Void, Never>?
    var uncommittedSshKeyIds: Set<String> = []
    var saved = false
    private(set) var didTeardown = false

    nonisolated init() {}

    func cancelQrPhotoDecode() {
        qrPhotoDecodeTask?.cancel()
        qrPhotoDecodeTask = nil
    }

    func invalidateProbe() {
        probeGeneration &+= 1
    }

    func cancelKeyImport() {
        keyImportTask?.cancel()
        keyImportTask = nil
    }

    func markSaved(keepingSshKeyId keptKeyId: String?, deleteSshKey: (String) -> Void) {
        saved = true
        for keyId in uncommittedSshKeyIds where keyId != keptKeyId {
            deleteSshKey(keyId)
        }
        uncommittedSshKeyIds.removeAll()
    }

    /// Executes full idempotent teardown for a truly dismissed editor: cancels all async tasks,
    /// runs view-side form dismissal (`formState.markDismissed()` / clearing passphrase state),
    /// deletes uncommitted SSH keys when `!saved`, and unregisters the P2P redeem owner.
    @discardableResult
    func teardown(
        onDismissForm: () -> Void,
        deleteSshKey: (String) -> Void,
        unregisterOwner: () -> Void
    ) -> Bool {
        guard !didTeardown else { return false }
        didTeardown = true
        cancelQrPhotoDecode()
        onDismissForm()
        probeGeneration &+= 1
        authGeneration &+= 1
        cancelKeyImport()
        if !saved {
            for keyId in uncommittedSshKeyIds {
                deleteSshKey(keyId)
            }
            uncommittedSshKeyIds.removeAll()
        }
        unregisterOwner()
        return true
    }
}

/// The P2P runtime's bookkeeping: the redemption under way, the in-memory deep-link one-shot box,
/// and the lifecycle transitions (`suspendP2pInBackground`, `enqueueAppForeground`) plus coalesced
/// network-change passes (`enqueueNetworkChange`). Suspend and foreground run on `lifecycleChain` so
/// an in-flight `networkChanged()` liveness check never head-of-line blocks `suspendP2pInBackground()`.
struct P2pTasks {
    /// Abandoned unconsumed deep links expire from memory after 10 minutes on `ContinuousClock`
    /// (keeps counting while the device sleeps).
    static let pendingLinkTTL: Duration = .seconds(600)

    var redeemAttempt = 0
    var redeem: Task<Void, Never>?
    /// Live `GatewayEditorView` owner tokens currently on screen (`registerP2pRedeemOwner` /
    /// `unregisterP2pRedeemOwner`), so a late pairing result never stays stranded under a closed
    /// editor's owner id.
    var liveOwners: Set<UUID> = []
    /// In-memory one-shot box for external `hermes-p2p://pair` links, keyed by random `UUID`
    /// tokens carried in `GatewayEditorTarget.newFromLink(token)`. Never persisted or logged.
    var pendingLinks: [UUID: PendingP2pLinkEntry] = [:]
    /// Link tokens already consumed by a live `GatewayEditorView`, retained until that sheet
    /// dismisses or its window closes so modal-queue reconciliation keeps the open sheet valid.
    var consumedLinkTokens: Set<UUID> = []
    /// Invite IDs and owning windows of consumed link tokens while their confirmation is still
    /// shown, so duplicate links arriving in any window are deduplicated (with a notice when
    /// opened in a different window) across the hand-off from one-shot box to editor.
    var consumedLinkInvites: [UUID: P2pConfirmingEntry] = [:]
    /// Live editors currently holding a valid unsubmitted P2P confirmation candidate, keyed by
    /// editor owner id, so a second link never silently replaces a candidate under an enabled Pair.
    var confirmingInvites: [UUID: P2pConfirmingEntry] = [:]
    /// Monotonic generation for the single scheduled pending-link expiry tick task.
    var pendingLinkExpiryGeneration: UInt64 = 0
    /// Earliest deadline currently scheduled on `pendingLinkExpiryTask`.
    var pendingLinkExpiryDeadline: ContinuousClock.Instant?
    /// Scheduled expiry tick on `pendingLinkClock` that calls `syncModalQueue()` when the earliest
    /// unconsumed deep link expires.
    var pendingLinkExpiryTask: Task<Void, Never>?
    /// The runtime should sleep: the app is in the background with nothing to keep up.
    var suspended = false
    /// The runtime is up (it was never put to sleep, or woke since): P2P gateways may be dialled.
    var awake = true
    /// Latest network path status (`NWPath.Status` projection). Only `.unsatisfied` blocks
    /// automatic redials; `.satisfied` and `.requiresConnection` (e.g. on-demand VPN) stay
    /// dial-able.
    var networkPathStatus: NetworkPathStatus = .satisfied
    /// Whether automatic network-change, foreground, launch, and retry dials are allowed on the
    /// current network path.
    var networkAllowsAutomaticRedial: Bool {
        networkPathStatus.allowsAutomaticRedial
    }
    /// Bumped every time the device reports an `.unsatisfied` (offline) path, so automatic connect
    /// tasks queued before that transition never start even if an online transition follows before
    /// they run.
    var networkOfflineEpoch: UInt64 = 0
    var sequence = 0
    /// Bumped on every network-change update (and on suspend/foreground/shutdown) so bursts of
    /// path updates collapse to the latest change and stale queued updates never dial or retry.
    var networkChangeSequence = 0
    /// The last suspend/foreground transition; the next lifecycle transition waits for it.
    var lifecycleChain: Task<Void, Never>?
    /// The last network-change check; newer network changes serialize behind it and supersede
    /// older queued ones. Never awaited by `suspendP2pInBackground()` or `enqueueAppForeground()`.
    var networkChain: Task<Void, Never>?
}

/// Hands the core's redemption stages (called on its own threads) to the main actor.
private final class MainActorP2pRedeemListener: P2pRedeemListener, @unchecked Sendable {
    private let handler: @MainActor @Sendable (P2pRedeemStage) -> Void

    init(onStage handler: @escaping @MainActor @Sendable (P2pRedeemStage) -> Void) {
        self.handler = handler
    }

    func onStage(stage: P2pRedeemStage) {
        let deliver = handler
        Task { @MainActor in deliver(stage) }
    }
}

extension HermesAppModel {
    // MARK: - Pairing

    /// Hand the core the platform's P2P runtime (Bare Kit's worklet on iOS), which it starts the
    /// first time a P2P gateway connects or an invite is redeemed.
    func attachPlatformP2p(transport: any P2pTransport) {
        client.setP2pTransport(transport: transport)
    }

    /// Offline validation and preview of a `hermes-p2p://pair` link or raw `hermes-p2p-v1:` invite
    /// code via core's shared pairing-input parser (`parseP2pPairingInput` / `parseP2pPairingInputAt`).
    func parseP2pInviteCode(_ code: String, now: Date? = nil) throws -> P2pInvitePreview {
        try parseP2pPairing(code, source: .pasteOrType, now: now).preview
    }

    /// Offline validation of a pairing link or raw invite code returning a secret-bearing
    /// `P2pParsedPairing` (carrying core's opaque `P2pInviteSecret` so callers never need `reveal()`).
    func parseP2pPairing(
        _ input: String,
        source: P2pPairingSource = .pasteOrType,
        now: Date? = nil
    ) throws -> P2pParsedPairing {
        let parsed: P2pPairingInput
        if let now {
            parsed = try parseP2pPairingInputAt(
                input: input,
                nowUnixSecs: UInt64(max(0, floor(now.timeIntervalSince1970)))
            )
        } else {
            parsed = try parseP2pPairingInput(input: input)
        }
        return P2pParsedPairing(input: parsed, source: source)
    }

    /// Default "Focus this gateway" toggle value for a newly paired P2P gateway (D3):
    /// - For external links: OFF whenever other gateways already exist (preventing an external
    ///   link from hijacking the active gateway), ON only when no gateways exist yet.
    /// - For non-link gateways (paste/type, in-app scan, photo, Direct, SSH): keeps the existing
    ///   default of OFF.
    func defaultMakeActiveForNewP2pGateway(source: P2pPairingSource) -> Bool {
        Self.defaultMakeActiveForNewP2pGateway(source: source, existingGatewayCount: gateways.count)
    }

    static func defaultMakeActiveForNewP2pGateway(
        source: P2pPairingSource,
        existingGatewayCount: Int
    ) -> Bool {
        switch source {
        case .externalLink:
            return existingGatewayCount == 0
        case .pasteOrType, .cameraScan, .photoImport:
            return false
        }
    }

    /// Whether `RootView` in `window` is the topmost surface for `lastNotice` / `lastError`.
    /// False whenever a modal sheet or Bot Screen cover is active in `window`, so busy notices and
    /// rejected-link errors render visibly on the presented surface instead of behind it.
    func rootOwnsFeedback(inWindow window: String) -> Bool {
        activeModal(window: window) == nil && !isScreenCoverVisible(inWindow: window)
    }

    /// Whether `GroupBotScreenView` in `window` is the topmost surface for `lastNotice` / `lastError`.
    func coverOwnsFeedback(inWindow window: String) -> Bool {
        isScreenCoverVisible(inWindow: window) && activeModal(window: window, onCover: true) == nil
    }

    // MARK: - External Deep-Link Routing & One-Shot Token Box (D3 / D7)

    /// Handle an OS-delivered `hermes-p2p://pair?code=...` URL from `RootView.onOpenURL`.
    /// - Parses strictly via core's `parseP2pPairLink(_at)` (rejecting raw codes and echoing nothing).
    /// - Never auto-redeems and never logs or places the secret in modal identifiers.
    /// - Stores the parsed input in the in-memory UUID-keyed one-shot box stamped with monotonic
    ///   `pendingLinkClock()` and enqueues `.gatewayEditor(.newFromLink(token))` in `window`'s modal
    ///   queue (cold launch and iPad multi-window safe).
    /// - Deduplicates identical invite deliveries across all windows.
    /// - If a pairing is already in progress, a confirmation is open/queued, or any gateway editor
    ///   is already open/queued in that window, shows a visible notice instead of replacing or
    ///   silently stacking behind it.
    @discardableResult
    func handleIncomingPairingURL(
        _ url: URL,
        inWindow window: String? = nil,
        now: Date? = nil
    ) -> P2pIncomingLinkOutcome {
        guard !isShutDown else {
            return .rejected(message: "Angelos is not ready to open pairing links.")
        }
        let monotonicNow = pendingLinkClock.now
        let unmountedClearedWindows = sweepExpiredPendingP2pLinks(
            at: monotonicNow,
            pruneModals: true,
            promoteUnmounted: false
        )
        defer {
            for clearedWin in unmountedClearedWindows {
                advanceModalQueueIfIdle(inWindow: clearedWin)
            }
        }

        let normalizedWindow: String? = {
            if let window, !window.isEmpty { return window }
            return activeModalWindowId
        }()
        if let explicit = window, !explicit.isEmpty, closedModalWindows.contains(explicit) {
            return .rejected(message: "Window is already closed.")
        }

        // Never disturb an active redemption with an incoming URL or error alert.
        if p2pRedeemState.isPairing {
            lastNotice = P2pPairingCopy.pairingInProgressNotice
            return .busy(notice: P2pPairingCopy.pairingInProgressNotice)
        }

        let input: P2pPairingInput
        do {
            if let now {
                input = try parseP2pPairLinkAt(
                    link: url.absoluteString,
                    nowUnixSecs: UInt64(max(0, floor(now.timeIntervalSince1970)))
                )
            } else {
                input = try parseP2pPairLink(link: url.absoluteString)
            }
        } catch {
            let message = error.hermesMessage
            lastError = message
            return .rejected(message: message)
        }

        let parsed = P2pParsedPairing(input: input, source: .externalLink)
        let inviteId = parsed.preview.inviteId

        // Deduplicate repeated deliveries of the exact same invite across ALL windows (Claude 3).
        // Opening the same link in another window surfaces a clear notice instead of silently doing nothing.
        switch duplicatePairingInviteMatch(inviteId, inWindow: normalizedWindow, at: monotonicNow) {
        case .none:
            break
        case .sameWindow:
            return .duplicateIgnored
        case .otherWindow:
            lastNotice = P2pPairingCopy.duplicateLinkInAnotherWindowNotice
            return .duplicateIgnored
        }

        // Never silently replace an existing external-link modal or an editor holding a valid
        // invite under an enabled Pair button (per-window).
        if hasActiveOrQueuedPairingConfirmation(inWindow: normalizedWindow, at: monotonicNow) {
            lastNotice = P2pPairingCopy.confirmationAlreadyOpenNotice
            return .busy(notice: P2pPairingCopy.confirmationAlreadyOpenNotice)
        }

        // Never silently stack a deep link behind an already-open `.new` or `.edit` gateway editor
        // in the same window (Agy 7): surface clear feedback on the open sheet instead.
        if hasActiveOrQueuedGatewayEditor(inWindow: normalizedWindow, at: monotonicNow) {
            lastNotice = P2pPairingCopy.gatewayEditorAlreadyOpenNotice
            return .busy(notice: P2pPairingCopy.gatewayEditorAlreadyOpenNotice)
        }

        let token = UUID()
        p2pTasks.pendingLinks[token] = PendingP2pLinkEntry(
            parsed: parsed,
            createdAt: monotonicNow,
            window: normalizedWindow
        )
        reschedulePendingP2pLinkExpiryTimer()
        presentGatewayEditor(.newFromLink(token), inWindow: window)
        return .enqueued(token: token)
    }

    /// Consume a one-shot external-link pairing payload by its opaque token. Returns `nil` if the
    /// token was already consumed, discarded, expired, or belongs to a window currently behind its
    /// `dismissing` fence (strictly one-shot). Never mutates `windowModals` or runs modal pruning
    /// re-entrantly (safe to call from `GatewayEditorView.onAppear` before `modalDidAppear`).
    func consumePendingP2pLink(_ token: UUID, at instant: ContinuousClock.Instant? = nil) -> P2pParsedPairing? {
        guard let entry = p2pTasks.pendingLinks[token] else {
            return nil
        }
        let current = instant ?? pendingLinkClock.now
        if isPendingP2pLinkExpired(entry, at: current) {
            p2pTasks.pendingLinks.removeValue(forKey: token)
            reschedulePendingP2pLinkExpiryTimer()
            return nil
        }
        if let win = entry.window, !win.isEmpty, windowModals[win]?.dismissing == true {
            return nil
        }
        p2pTasks.pendingLinks.removeValue(forKey: token)
        reschedulePendingP2pLinkExpiryTimer()
        p2pTasks.consumedLinkTokens.insert(token)
        p2pTasks.consumedLinkInvites[token] = P2pConfirmingEntry(
            inviteId: entry.parsed.preview.inviteId,
            window: entry.window
        )
        return entry.parsed
    }

    /// Clear the invite ID associated with a consumed link token when the user explicitly clears
    /// the loaded invite inside the open editor ("Use a Different Code"), while keeping the token
    /// alive for the open sheet until dismissal.
    func clearConsumedP2pLinkInvite(_ token: UUID) {
        p2pTasks.consumedLinkInvites.removeValue(forKey: token)
    }

    /// Drop any unconsumed or tracked link token when its modal or window closes.
    func discardPendingP2pLink(_ token: UUID) {
        let removedPending = p2pTasks.pendingLinks.removeValue(forKey: token) != nil
        p2pTasks.consumedLinkTokens.remove(token)
        p2pTasks.consumedLinkInvites.removeValue(forKey: token)
        if removedPending {
            reschedulePendingP2pLinkExpiryTimer()
        }
    }

    /// Cancel any scheduled pending-link expiry tick.
    func cancelPendingP2pLinkExpiryTimer() {
        p2pTasks.pendingLinkExpiryGeneration &+= 1
        p2pTasks.pendingLinkExpiryDeadline = nil
        p2pTasks.pendingLinkExpiryTask?.cancel()
        p2pTasks.pendingLinkExpiryTask = nil
    }

    /// Schedule (or update/cancel) the single expiry tick on `pendingLinkClock` for the earliest
    /// unconsumed pending link. When it fires, it calls `syncModalQueue()`, which sweeps expired
    /// entries and prunes orphaned modals at a top-level non-re-entrant point.
    func reschedulePendingP2pLinkExpiryTimer() {
        guard !isShutDown,
              let earliestCreatedAt = p2pTasks.pendingLinks.values.map(\.createdAt).min()
        else {
            cancelPendingP2pLinkExpiryTimer()
            return
        }
        let deadline = earliestCreatedAt.advanced(by: P2pTasks.pendingLinkTTL + .milliseconds(1))
        if p2pTasks.pendingLinkExpiryTask != nil, p2pTasks.pendingLinkExpiryDeadline == deadline {
            return
        }
        cancelPendingP2pLinkExpiryTimer()
        p2pTasks.pendingLinkExpiryDeadline = deadline
        let lifecycle = lifecycleGeneration
        let generation = p2pTasks.pendingLinkExpiryGeneration
        let clock = pendingLinkClock
        p2pTasks.pendingLinkExpiryTask = Task { [weak self] in
            do {
                try await clock.sleep(until: deadline)
            } catch {
                return
            }
            guard !Task.isCancelled,
                  let self,
                  self.isLifecycleActive(lifecycle),
                  self.p2pTasks.pendingLinkExpiryGeneration == generation
            else { return }
            self.p2pTasks.pendingLinkExpiryTask = nil
            self.p2pTasks.pendingLinkExpiryDeadline = nil
            self.syncModalQueue()
            if self.p2pTasks.pendingLinkExpiryTask == nil,
               !self.p2pTasks.pendingLinks.isEmpty,
               self.pendingLinkClock.now < deadline {
                self.reschedulePendingP2pLinkExpiryTimer()
            }
        }
    }

    private func isPendingP2pLinkExpired(
        _ entry: PendingP2pLinkEntry,
        at instant: ContinuousClock.Instant
    ) -> Bool {
        (instant - entry.createdAt) > P2pTasks.pendingLinkTTL
    }

    /// Sweep unconsumed external-link entries whose monotonic in-memory TTL
    /// (`P2pTasks.pendingLinkTTL`, measured on `ContinuousClock`) has elapsed.
    ///
    /// When `pruneModals` is `true` (ONLY from top-level non-re-entrant points with no uncommitted
    /// `WindowModalState` copy on the stack: the start of `syncModalQueue`, and
    /// `handleIncomingPairingURL`), also prunes orphaned unconsumed `.gatewayEditor(.newFromLink)`
    /// modals from `pendingRegistrationModals` and `windowModals`. Returns any windows whose
    /// unmounted active modal was cleared when `promoteUnmounted == false`.
    @discardableResult
    func sweepExpiredPendingP2pLinks(
        at instant: ContinuousClock.Instant? = nil,
        pruneModals: Bool = false,
        promoteUnmounted: Bool = true
    ) -> [String] {
        let current = instant ?? pendingLinkClock.now
        let expired = p2pTasks.pendingLinks.compactMap { token, entry -> UUID? in
            isPendingP2pLinkExpired(entry, at: current) ? token : nil
        }
        if !expired.isEmpty {
            for token in expired {
                p2pTasks.pendingLinks.removeValue(forKey: token)
            }
            reschedulePendingP2pLinkExpiryTimer()
        }
        guard pruneModals else { return [] }
        return pruneExpiredPendingP2pLinkModals(at: current, promoteUnmounted: promoteUnmounted)
    }

    /// Pure validity check: whether `token` still holds an unexpired unconsumed entry in the
    /// one-shot box. Does not mutate `p2pTasks` or `windowModals`.
    func hasValidPendingP2pLink(_ token: UUID, at instant: ContinuousClock.Instant? = nil) -> Bool {
        guard let entry = p2pTasks.pendingLinks[token] else { return false }
        let current = instant ?? pendingLinkClock.now
        return !isPendingP2pLinkExpired(entry, at: current)
    }

    /// Pure validity check: whether an already-active `.gatewayEditor(.newFromLink(token))` is
    /// still backed by either an unexpired one-shot entry or an active editor that already
    /// consumed it. Queued or re-queued modals must use `hasValidPendingP2pLink(_:)` so a spent
    /// token is never re-presented. Does not mutate `p2pTasks` or `windowModals`.
    func isPendingP2pLinkTokenAlive(_ token: UUID, at instant: ContinuousClock.Instant? = nil) -> Bool {
        if p2pTasks.consumedLinkTokens.contains(token) { return true }
        return hasValidPendingP2pLink(token, at: instant)
    }

    /// Reassign window ownership for pending link entries drained from `pendingRegistrationModals`.
    func assignPendingP2pLink(_ token: UUID, toWindow window: String) {
        if var entry = p2pTasks.pendingLinks[token] {
            entry.window = window
            p2pTasks.pendingLinks[token] = entry
        }
    }

    /// Record whether `owner` (`GatewayEditorView`) is currently showing a valid unsubmitted P2P
    /// invite confirmation so incoming links never silently replace it.
    func setP2pConfirmingInvite(_ inviteId: String?, forOwner owner: UUID, inWindow window: String? = nil) {
        if let inviteId, !inviteId.isEmpty {
            let win = (window?.isEmpty == false) ? window : nil
            p2pTasks.confirmingInvites[owner] = P2pConfirmingEntry(inviteId: inviteId, window: win)
        } else {
            p2pTasks.confirmingInvites.removeValue(forKey: owner)
        }
    }

    /// Clean up any pending, consumed, or confirming P2P link state scoped to a closing window.
    func clearPendingP2pLinks(forWindow window: String) {
        let doomedPendingTokens = p2pTasks.pendingLinks.compactMap { token, entry in
            entry.window == window ? token : nil
        }
        for token in doomedPendingTokens {
            p2pTasks.pendingLinks.removeValue(forKey: token)
            p2pTasks.consumedLinkTokens.remove(token)
            p2pTasks.consumedLinkInvites.removeValue(forKey: token)
        }
        if !doomedPendingTokens.isEmpty {
            reschedulePendingP2pLinkExpiryTimer()
        }
        let doomedConsumedTokens = p2pTasks.consumedLinkInvites.compactMap { token, entry in
            entry.window == window ? token : nil
        }
        for token in doomedConsumedTokens {
            p2pTasks.consumedLinkTokens.remove(token)
            p2pTasks.consumedLinkInvites.removeValue(forKey: token)
        }
        let doomedOwners = p2pTasks.confirmingInvites.compactMap { owner, entry in
            entry.window == window ? owner : nil
        }
        for owner in doomedOwners {
            p2pTasks.confirmingInvites.removeValue(forKey: owner)
        }
    }

    private enum DuplicateInviteMatch {
        case none
        case sameWindow
        case otherWindow
    }

    private func duplicatePairingInviteMatch(
        _ inviteId: String,
        inWindow targetWindow: String?,
        at instant: ContinuousClock.Instant
    ) -> DuplicateInviteMatch {
        var matchingWindows: [String?] = []
        for entry in p2pTasks.pendingLinks.values
        where entry.parsed.preview.inviteId == inviteId && !isPendingP2pLinkExpired(entry, at: instant) {
            matchingWindows.append(entry.window)
        }
        for entry in p2pTasks.consumedLinkInvites.values where entry.inviteId == inviteId {
            matchingWindows.append(entry.window)
        }
        for entry in p2pTasks.confirmingInvites.values where entry.inviteId == inviteId {
            matchingWindows.append(entry.window)
        }
        guard !matchingWindows.isEmpty else { return .none }
        let normalizedTarget = (targetWindow?.isEmpty == false) ? targetWindow : nil
        if matchingWindows.contains(where: { candidate in
            let normalizedCandidate = (candidate?.isEmpty == false) ? candidate : nil
            return normalizedCandidate == normalizedTarget
        }) {
            return .sameWindow
        }
        return .otherWindow
    }

    private func isLiveGatewayEditorTarget(
        _ target: GatewayEditorTarget,
        isActive: Bool,
        at instant: ContinuousClock.Instant
    ) -> Bool {
        guard let token = target.linkToken else { return true }
        if isActive {
            return isPendingP2pLinkTokenAlive(token, at: instant)
        }
        return hasValidPendingP2pLink(token, at: instant)
    }

    private func hasActiveOrQueuedPairingConfirmation(
        inWindow targetWindow: String?,
        at instant: ContinuousClock.Instant
    ) -> Bool {
        if let win = targetWindow, let state = windowModals[win] {
            if case .gatewayEditor(let target) = state.active,
               target.linkToken != nil,
               isLiveGatewayEditorTarget(target, isActive: true, at: instant) {
                return true
            }
            if state.queue.contains(where: { entry in
                if case .modal(.gatewayEditor(let target)) = entry.request,
                   target.linkToken != nil,
                   isLiveGatewayEditorTarget(target, isActive: false, at: instant) {
                    return true
                }
                return false
            }) {
                return true
            }
            if p2pTasks.confirmingInvites.values.contains(where: { $0.window == nil || $0.window == win }) {
                return true
            }
            return false
        }
        // Before any window registers (cold launch), check pendingRegistrationModals and any confirming editor.
        if pendingRegistrationModals.contains(where: { entry in
            if case .modal(.gatewayEditor(let target)) = entry.request,
               target.linkToken != nil,
               isLiveGatewayEditorTarget(target, isActive: false, at: instant) {
                return true
            }
            return false
        }) {
            return true
        }
        return !p2pTasks.confirmingInvites.isEmpty
    }

    private func hasActiveOrQueuedGatewayEditor(
        inWindow targetWindow: String?,
        at instant: ContinuousClock.Instant
    ) -> Bool {
        if let win = targetWindow, let state = windowModals[win] {
            if case .gatewayEditor(let target) = state.active,
               isLiveGatewayEditorTarget(target, isActive: true, at: instant) {
                return true
            }
            if state.queue.contains(where: { entry in
                if case .modal(.gatewayEditor(let target)) = entry.request,
                   isLiveGatewayEditorTarget(target, isActive: false, at: instant) {
                    return true
                }
                return false
            }) {
                return true
            }
            return false
        }
        return pendingRegistrationModals.contains { entry in
            if case .modal(.gatewayEditor(let target)) = entry.request,
               isLiveGatewayEditorTarget(target, isActive: false, at: instant) {
                return true
            }
            return false
        }
    }

    /// The P2P redemption state visible to a specific `GatewayEditorView` instance.
    /// Unrelated gateway editors in other windows see `.idle`.
    func p2pRedeemState(forOwner owner: UUID) -> P2pRedeemState {
        p2pRedeemOwner == owner ? p2pRedeemState : .idle
    }

    /// Whether another gateway editor (or an already-closed editor's backgrounded redemption) is
    /// currently pairing, explaining why `owner`'s Pair button is disabled until it settles.
    func isP2pRedeemInProgressElsewhere(forOwner owner: UUID) -> Bool {
        p2pRedeemState.isPairing && p2pRedeemOwner != owner
    }

    /// Register a `GatewayEditorView` owner on appear and sweep any finished P2P redemption result
    /// belonging either to `owner` or to an editor whose owner is no longer alive.
    func registerP2pRedeemOwner(_ owner: UUID) {
        p2pTasks.liveOwners.insert(owner)
        guard !p2pRedeemState.isPairing else { return }
        if p2pRedeemOwner == owner || p2pRedeemOwner.map({ !p2pTasks.liveOwners.contains($0) }) ?? true {
            clearP2pRedeemState()
        }
    }

    /// Unregister a `GatewayEditorView` owner on disappear and clear any finished result it owned.
    /// An in-flight redemption continues running in the model and will reset to `.idle` (surfacing
    /// a notice or error) instead of stranding its result under this dead owner.
    func unregisterP2pRedeemOwner(_ owner: UUID) {
        p2pTasks.liveOwners.remove(owner)
        p2pTasks.confirmingInvites.removeValue(forKey: owner)
        clearP2pRedeemState(forOwner: owner)
    }

    /// Atomically consume a `.paired` completion owned by `owner`: clears `p2pRedeemState` and
    /// `p2pRedeemOwner` and returns the paired gateway so only the originating editor shows the
    /// notice and dismisses itself.
    func consumePairedP2pRedeem(forOwner owner: UUID) -> GatewayConfig? {
        guard p2pRedeemOwner == owner, case .paired(let gateway) = p2pRedeemState else {
            return nil
        }
        p2pTasks.redeemAttempt &+= 1
        p2pRedeemOwner = nil
        p2pRedeemState = .idle
        return gateway
    }

    /// Forget a finished redemption (the form opens or closes). When `owner` is supplied, clears if
    /// `owner` owns the current redemption (or if its owner is no longer alive) so opening or
    /// closing another window's gateway editor never wipes a live sibling editor's pairing outcome.
    /// One under way stays; a stage it reports late changes nothing.
    func clearP2pRedeemState(forOwner owner: UUID? = nil) {
        guard !p2pRedeemState.isPairing else { return }
        if let owner, let currentOwner = p2pRedeemOwner,
           currentOwner != owner, p2pTasks.liveOwners.contains(currentOwner) {
            return
        }
        p2pTasks.redeemAttempt &+= 1
        p2pRedeemOwner = nil
        p2pRedeemState = .idle
    }

    /// Pair with the server named by an opaque `P2pInviteSecret` (preferred path: never reveals
    /// the bearer secret into Swift strings). Runs in the model's scope so closing the form or
    /// rotating does not lose an in-flight pairing. One pairing at a time.
    @discardableResult
    func startP2pRedeem(
        secret: P2pInviteSecret,
        gatewayName: String?,
        operatorName: String,
        makeActive: Bool,
        timeoutMs: UInt64 = 45_000,
        owner: UUID? = nil
    ) -> Bool {
        startP2pRedeemTask(owner: owner) { onStage in
            try await self.redeemP2pInviteSecret(
                secret: secret,
                gatewayName: gatewayName,
                operatorName: operatorName,
                makeActive: makeActive,
                timeoutMs: timeoutMs,
                onStage: onStage
            )
        }
    }

    /// Pair with the server an invite code or pairing link names, in the model's scope: the
    /// originating editor (`owner`) follows `p2pRedeemState(forOwner:)` and may close meanwhile.
    /// One pairing at a time. Prefer `startP2pRedeem(secret:...)` whenever a `P2pParsedPairing`
    /// is already held.
    @discardableResult
    func startP2pRedeem(
        inviteCode: String,
        gatewayName: String?,
        operatorName: String,
        makeActive: Bool,
        timeoutMs: UInt64 = 45_000,
        owner: UUID? = nil
    ) -> Bool {
        startP2pRedeemTask(owner: owner) { onStage in
            try await self.redeemP2pInvite(
                inviteCode: inviteCode,
                gatewayName: gatewayName,
                operatorName: operatorName,
                makeActive: makeActive,
                timeoutMs: timeoutMs,
                onStage: onStage
            )
        }
    }

    private func startP2pRedeemTask(
        owner: UUID?,
        perform: @escaping @MainActor (@escaping @MainActor @Sendable (P2pRedeemStage) -> Void) async throws -> P2pRedeemOutcome
    ) -> Bool {
        guard !isShutDown, !p2pRedeemState.isPairing else { return false }
        let lifecycle = lifecycleGeneration
        p2pTasks.redeemAttempt &+= 1
        let attempt = p2pTasks.redeemAttempt
        if let owner {
            p2pTasks.liveOwners.insert(owner)
        }
        p2pRedeemOwner = owner
        p2pRedeemState = .inProgress(.creatingIdentity)
        p2pTasks.redeem = Task { [weak self] in
            guard let self else { return }
            do {
                let outcome = try await perform { [weak self] stage in
                    guard let self, self.isLifecycleActive(lifecycle),
                          self.p2pTasks.redeemAttempt == attempt, self.p2pRedeemState.isPairing else { return }
                    self.p2pRedeemState = .inProgress(stage)
                }
                guard self.isLifecycleActive(lifecycle), self.p2pTasks.redeemAttempt == attempt else { return }
                let ownerIsDead = owner.map { !self.p2pTasks.liveOwners.contains($0) } ?? false
                switch outcome {
                case .paired(let gateway):
                    if ownerIsDead {
                        self.p2pRedeemOwner = nil
                        self.p2pRedeemState = .idle
                        self.lastNotice = "Paired with “\(gateway.name)”."
                    } else {
                        self.p2pRedeemState = .paired(gateway)
                    }
                case .pending(let gateway, let message):
                    if ownerIsDead {
                        self.p2pRedeemOwner = nil
                        self.p2pRedeemState = .idle
                        self.lastNotice = "Saved “\(gateway.name)” as pending."
                    } else {
                        self.p2pRedeemState = .pending(gateway, message: message)
                    }
                }
            } catch {
                guard self.isLifecycleActive(lifecycle), self.p2pTasks.redeemAttempt == attempt else { return }
                let ownerIsDead = owner.map { !self.p2pTasks.liveOwners.contains($0) } ?? false
                if ownerIsDead {
                    self.p2pRedeemOwner = nil
                    self.p2pRedeemState = .idle
                    self.lastError = error.hermesMessage
                } else {
                    self.p2pRedeemState = .failed(error.hermesMessage)
                }
            }
        }
        return true
    }

    /// Redeem an opaque `P2pInviteSecret` directly across UniFFI (`client.redeemP2pInviteSecret`)
    /// without calling `reveal()`. The list is read again either way, and the saved gateway is
    /// dialled at once.
    func redeemP2pInviteSecret(
        secret: P2pInviteSecret,
        gatewayName: String?,
        operatorName: String,
        makeActive: Bool,
        timeoutMs: UInt64 = 45_000,
        onStage: @escaping @MainActor @Sendable (P2pRedeemStage) -> Void = { _ in }
    ) async throws -> P2pRedeemOutcome {
        guard !isShutDown else { throw CancellationError() }
        let lifecycle = lifecycleGeneration
        let name = gatewayName?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        let author = operatorName.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !author.isEmpty else {
            throw HermesError.InvalidConfig(message: "Enter an operator name.")
        }
        let outcome: P2pRedeemOutcome
        do {
            outcome = try await client.redeemP2pInviteSecret(
                secret: secret,
                gatewayName: name.isEmpty ? nil : name,
                operatorName: author,
                makeActive: makeActive,
                timeoutMs: timeoutMs,
                listener: MainActorP2pRedeemListener(onStage: onStage)
            )
        } catch {
            if isLifecycleActive(lifecycle) { reloadGateways() }
            throw error
        }
        return finishRedeemOutcome(outcome, lifecycle: lifecycle)
    }

    /// Redeem an invite: the core makes this device's key for the gateway (kept in the secret
    /// store as `p2p-key/<id>`), reaches the server over HyperDHT and saves the gateway (pending
    /// when the server's answer was lost). The list is read again either way, and the gateway
    /// saved is dialled at once.
    func redeemP2pInvite(
        inviteCode: String,
        gatewayName: String?,
        operatorName: String,
        makeActive: Bool,
        timeoutMs: UInt64 = 45_000,
        onStage: @escaping @MainActor @Sendable (P2pRedeemStage) -> Void = { _ in }
    ) async throws -> P2pRedeemOutcome {
        guard !isShutDown else { throw CancellationError() }
        let lifecycle = lifecycleGeneration
        let name = gatewayName?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        let author = operatorName.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !author.isEmpty else {
            throw HermesError.InvalidConfig(message: "Enter an operator name.")
        }
        let outcome: P2pRedeemOutcome
        do {
            outcome = try await client.redeemP2pInvite(
                inviteCode: inviteCode.trimmingCharacters(in: .whitespacesAndNewlines),
                gatewayName: name.isEmpty ? nil : name,
                operatorName: author,
                makeActive: makeActive,
                timeoutMs: timeoutMs,
                listener: MainActorP2pRedeemListener(onStage: onStage)
            )
        } catch {
            // A failed attempt may still have dropped or kept a pending gateway.
            if isLifecycleActive(lifecycle) { reloadGateways() }
            throw error
        }
        return finishRedeemOutcome(outcome, lifecycle: lifecycle)
    }

    private func finishRedeemOutcome(
        _ outcome: P2pRedeemOutcome,
        lifecycle: UInt64
    ) -> P2pRedeemOutcome {
        guard isLifecycleActive(lifecycle) else { return outcome }
        reloadGateways()
        let saved: GatewayConfig
        switch outcome {
        case .paired(let gateway): saved = gateway
        case .pending(let gateway, _): saved = gateway
        }
        if !saved.paused {
            _ = startConnectTask(gatewayId: saved.id, interactive: true)
        }
        return outcome
    }

    // MARK: - Lifecycle

    /// Whether the P2P runtime is currently requested suspended (background sleep).
    var isP2pSuspended: Bool { p2pTasks.suspended }

    /// iOS freezes an app soon after it leaves the screen, and its sockets with it. With nothing
    /// working or waiting there (`hasBackgroundWork`), or once iOS's extra time is up, the P2P
    /// runtime goes to sleep first: the core suspends the DHT, then the worklet (`p2pSuspend`).
    /// This is called for every gateway, P2P or not (an invite may be redeemed before any P2P
    /// gateway exists). `nil` when the runtime already sleeps.
    @discardableResult
    func suspendP2pInBackground() -> Task<Void, Never>? {
        guard !isShutDown, !p2pTasks.suspended else { return nil }
        let lifecycle = lifecycleGeneration
        p2pTasks.suspended = true
        p2pTasks.awake = false
        p2pTasks.sequence &+= 1
        p2pTasks.networkChangeSequence &+= 1
        let sequence = p2pTasks.sequence
        let previous = p2pTasks.lifecycleChain
        let task = Task { [weak self] in
            await previous?.value
            guard let self, !Task.isCancelled, self.isLifecycleActive(lifecycle),
                  self.p2pTasks.sequence == sequence else { return }
            await self.client.p2pSuspend()
            self.dropP2pPreviewForwardsForSuspend()
        }
        p2pTasks.lifecycleChain = task
        return task
    }

    /// The app is back in front: ALWAYS runs `client.appForegrounded()` (a cheap 2 s liveness ping
    /// plus DHT resume when needed), then reconciles every P2P gateway from core status and dials
    /// any idle/disconnected gateways focused-first.
    /// - When `keptAliveWithinGrace == true` (returned within the background grace while sockets
    ///   stayed awake), skips the `"Reconnecting…"` overlay so live sockets return with zero flicker.
    /// - Otherwise holds last-known connected P2P gateways calmly at `"Reconnecting…"` (not red)
    ///   while the core resumes the DHT and checks sockets.
    @discardableResult
    func enqueueAppForeground(keptAliveWithinGrace: Bool = false) -> Task<Void, Never> {
        guard !isShutDown else { return Task {} }
        let lifecycle = lifecycleGeneration
        let wasSuspendedOrAsleep = p2pTasks.suspended || !p2pTasks.awake
        p2pTasks.suspended = false
        p2pTasks.sequence &+= 1
        p2pTasks.networkChangeSequence &+= 1
        let sequence = p2pTasks.sequence
        let previous = p2pTasks.lifecycleChain

        if !keptAliveWithinGrace || wasSuspendedOrAsleep {
            for gateway in gateways where gateway.isP2P && !gateway.paused {
                switch state(for: gateway.id) {
                case .connected:
                    setConnectionState(.reconnecting(attempt: 0, message: ""), for: gateway.id)
                case .reconnecting(let attempt, _) where wasSuspendedOrAsleep:
                    setConnectionState(.reconnecting(attempt: attempt, message: ""), for: gateway.id)
                default:
                    break
                }
            }
        }

        let task = Task { [weak self] in
            await previous?.value
            guard let self, !Task.isCancelled, self.isLifecycleActive(lifecycle),
                  self.p2pTasks.sequence == sequence else { return }
            await self.client.appForegrounded()
            guard !Task.isCancelled, self.isLifecycleActive(lifecycle),
                  self.p2pTasks.sequence == sequence else { return }
            // Reconcile EVERY P2P gateway from authoritative core status (no local overlay set
            // that a superseded foreground task could leave stuck on "Reconnecting…").
            var quietRedialIds: Set<String> = []
            for gateway in self.gateways where gateway.isP2P && !gateway.paused {
                if self.connectTasks[gateway.id] != nil { continue }
                switch self.client.connectionStatus(gatewayId: gateway.id) {
                case .connected:
                    self.setConnectionState(.connected, for: gateway.id)
                    self.onPreviewGatewayConnected(gateway.id)
                    if self.kanbanState(for: gateway.id).availability == .available {
                        self.syncKanbanNeedsLoop(gatewayId: gateway.id, immediate: true)
                        self.syncKanbanPoller(immediate: true)
                    } else if self.kanbanState(for: gateway.id).availability == .unknown {
                        self.onKanbanGatewayConnected(gateway.id)
                    }
                    // Shown connected here, a core `.connected` still on the bridge changes nothing
                    // and skips `didConnect`: a session a replay gap marked while this woke is
                    // resynced now, not left on its stale transcript.
                    for (ref, state) in self.sessions where ref.gatewayId == gateway.id && state.needsResync {
                        Task { await self.resync(ref) }
                    }
                case .connecting:
                    self.setConnectionState(.connecting, for: gateway.id)
                case let .reconnecting(attempt, delayMs, message):
                    // Core's reconnect_loop already owns recovery; do not start a duplicate connect().
                    self.setConnectionState(.reconnecting(attempt: Int(attempt), message: message), for: gateway.id, delayMs: delayMs)
                    self.onKanbanGatewayInactive(gateway.id)
                case .disconnected:
                    // Never map core `.disconnected` to UI `.connected`.
                    self.setConnectionState(.disconnected, for: gateway.id)
                    self.onKanbanGatewayInactive(gateway.id)
                case let .failed(message):
                    if case .reconnecting = self.state(for: gateway.id),
                       self.p2pTasks.networkAllowsAutomaticRedial {
                        // Failure occurred while suspended and core did not spawn reconnect_loop;
                        // redial quietly without flashing red Failed.
                        quietRedialIds.insert(gateway.id)
                    } else {
                        self.setConnectionState(.failed(message: message), for: gateway.id)
                    }
                    self.onKanbanGatewayInactive(gateway.id)
                }
            }
            self.p2pTasks.awake = true
            self.connectIdleGateways(retrying: quietRedialIds)
        }
        p2pTasks.lifecycleChain = task
        return task
    }

    /// Handle an event from `NetworkPathWatch`:
    /// - `.initial(status)` seeds the current reachability status (even before `start()` and even
    ///   when `.unsatisfied`) without triggering a `networkChanged()` / redial pass.
    /// - `.changed(status)` updates reachability and (once `start()` has run and the path is not
    ///   `.unsatisfied`) enqueues a coalesced network-change pass.
    @discardableResult
    func handleNetworkPathEvent(_ event: NetworkPathTracker.Event) -> Task<Void, Never> {
        switch event {
        case .initial(let status):
            recordNetworkPathStatus(status)
            return Task {}
        case .changed(let status):
            return enqueueNetworkChange(status: status)
        }
    }

    /// Record the latest network reachability status (including the initial `NWPathMonitor` report
    /// and updates arriving before `start()`). Only `.unsatisfied` marks the path offline; going
    /// offline supersedes pending network checks, bumps `networkOfflineEpoch`, and cancels queued
    /// automatic connect attempts without touching owner-initiated connects.
    func recordNetworkPathStatus(_ status: NetworkPathStatus) {
        guard !isShutDown else { return }
        p2pTasks.networkPathStatus = status
        setNetworkOnline(status.allowsAutomaticRedial)
        if !status.allowsAutomaticRedial {
            p2pTasks.networkOfflineEpoch &+= 1
            p2pTasks.networkChangeSequence &+= 1
            cancelQueuedAutomaticConnects()
        }
    }

    /// The device's network changed (Wi-Fi to cellular, on-demand VPN `.requiresConnection`, back
    /// online, or offline `.unsatisfied`):
    /// - Status is always recorded (even before `start()`), so an offline launch suppresses later
    ///   foreground redials; only the `networkChanged()` + redial pass is gated by `didStart`.
    /// - Bursts of path updates collapse to the latest pending change (`networkChangeSequence`):
    ///   superseded queued updates skip `client.networkChanged()` and never bump `networkChanges`
    ///   or trigger retries.
    /// - Only `.unsatisfied` blocks automatic redials (`.requiresConnection` stays dial-able so an
    ///   on-demand VPN can activate); an `.unsatisfied` update supersedes pending online changes
    ///   and cancels queued automatic dials.
    /// - Runs on `networkChain` rather than `lifecycleChain`, so a slow `client.networkChanged()`
    ///   check never blocks `suspendP2pInBackground()`.
    ///
    /// With a dial-able path and the app in front, after the core checks open sockets and
    /// re-announces an awake DHT, idle/failed gateways are dialled (`connectIdleGateways`) and
    /// `networkChanges` bumps so any dial in flight retries once if it fails.
    @discardableResult
    func enqueueNetworkChange(status: NetworkPathStatus = .satisfied) -> Task<Void, Never> {
        guard !isShutDown else { return Task {} }
        recordNetworkPathStatus(status)
        guard didStart, status.allowsAutomaticRedial else { return Task {} }
        p2pTasks.networkChangeSequence &+= 1
        let lifecycle = lifecycleGeneration
        let lifecycleSequence = p2pTasks.sequence
        let changeSequence = p2pTasks.networkChangeSequence
        let previousLifecycle = p2pTasks.lifecycleChain
        let previousNetwork = p2pTasks.networkChain
        let task = Task { [weak self] in
            await previousLifecycle?.value
            await previousNetwork?.value
            guard let self, !Task.isCancelled, self.isLifecycleActive(lifecycle),
                  self.p2pTasks.sequence == lifecycleSequence,
                  self.p2pTasks.networkChangeSequence == changeSequence,
                  self.p2pTasks.networkAllowsAutomaticRedial else { return }
            let unpaused = self.gateways.filter { !$0.paused }
            if unpaused.isEmpty { return }
            if self.p2pTasks.suspended && unpaused.allSatisfy(\.isP2P) { return }
            await self.client.networkChanged()
            guard !Task.isCancelled, self.isLifecycleActive(lifecycle),
                  self.p2pTasks.sequence == lifecycleSequence,
                  self.p2pTasks.networkChangeSequence == changeSequence,
                  self.p2pTasks.networkAllowsAutomaticRedial,
                  self.isAppActive else { return }
            self.networkChanges &+= 1
            self.connectIdleGateways()
        }
        p2pTasks.networkChain = task
        return task
    }

    /// Convenience overload mapping `Bool` reachability (`true` -> `.satisfied`,
    /// `false` -> `.unsatisfied`).
    @discardableResult
    func enqueueNetworkChange(isOnline: Bool) -> Task<Void, Never> {
        enqueueNetworkChange(status: isOnline ? .satisfied : .unsatisfied)
    }

    /// Fetch a sanitized plain-text P2P diagnostics report for one gateway from the running
    /// worklet (never starts a stopped worklet and never includes gateway names, keys, or addresses).
    func p2pDiagnosticsReport(gatewayId: String) async -> String {
        await client.p2pDiagnosticsReport(gatewayId: gatewayId)
    }

    /// Fetch a sanitized plain-text P2P debug log covering all gateways (app/build version, core
    /// session ring, and worklet ring) for sharing or saving.
    func p2pDebugLogExport(appVersion: String) async -> String {
        await client.p2pDebugLogExport(appVersion: appVersion)
    }
}
