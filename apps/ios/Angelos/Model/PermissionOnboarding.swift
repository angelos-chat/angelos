import Foundation
import Observation

/// A permission the onboarding explains and asks for, in the order it asks (PLAN item 11): local
/// network first (LAN and P2P gateways need it, and iOS can refuse a dial while its alert is still
/// up, Apple TN3179), then notifications (replies, approvals), then the camera, which only QR
/// pairing uses.
enum PermissionStep: String, CaseIterable, Codable, Sendable {
    case localNetwork
    case notifications
    case camera
}

/// What iOS says about one permission now.
enum PermissionStatus: Equatable, Sendable {
    /// Not on this device (no camera) or not reported (notifications outside an app bundle).
    case notApplicable
    case granted
    /// Never asked: iOS will show its alert.
    case notDetermined
    /// Refused (or restricted): iOS asks only once, so only its Settings app can change it.
    case denied

    /// iOS shows its alert only while the permission is undecided.
    var canRequest: Bool { self == .notDetermined }

    /// Still worth asking about: neither granted nor absent.
    var isOpen: Bool { self == .notDetermined || self == .denied }
}

/// The onboarding's saved progress (`UserDefaults`, key `permission.onboarding`).
struct PermissionOnboardingRecord: Codable, Equatable, Sendable {
    /// It ran to its end (or there was nothing to ask): it never shows at launch again.
    var completed = false
    /// Steps answered or skipped, so a relaunch resumes at the next one.
    var handled: Set<PermissionStep> = []
    /// The local network probe's last answer: iOS has no API to read it, so this is the app's only
    /// record of it (`nil` until a probe got one).
    var localNetworkAllowed: Bool?

    static let defaultsKey = "permission.onboarding"

    init() {}

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        completed = (try? c.decodeIfPresent(Bool.self, forKey: .completed)) ?? false
        handled = (try? c.decodeIfPresent(Set<PermissionStep>.self, forKey: .handled)) ?? []
        localNetworkAllowed = try? c.decodeIfPresent(Bool.self, forKey: .localNetworkAllowed)
    }

    var localNetworkStatus: PermissionStatus {
        switch localNetworkAllowed {
        case true?: .granted
        case false?: .denied
        case nil: .notDetermined
        }
    }

    static func load(from defaults: UserDefaults) -> PermissionOnboardingRecord {
        guard let data = defaults.data(forKey: defaultsKey),
              let stored = try? JSONDecoder().decode(PermissionOnboardingRecord.self, from: data)
        else { return PermissionOnboardingRecord() }
        return stored
    }

    func save(to defaults: UserDefaults) {
        if let data = try? JSONEncoder().encode(self) {
            defaults.set(data, forKey: Self.defaultsKey)
        }
    }
}

/// Why the onboarding is on screen.
enum OnboardingTrigger: Equatable, Sendable {
    /// The first run, before the first gateway.
    case launch
    /// The first P2P gateway was just added while local network access is still missing.
    case firstP2pGateway
}

/// One showing of the onboarding: its steps in order and the one on screen.
struct OnboardingSession: Equatable, Sendable {
    let trigger: OnboardingTrigger
    let steps: [PermissionStep]
    var index = 0

    var current: PermissionStep { steps[index] }
}

enum PermissionOnboardingRules {
    /// The first run's steps, in `PermissionStep` order: the open ones not yet answered or skipped.
    /// None once it completed, and none on an install that already has gateways (past its first run).
    static func firstRunSteps(
        record: PermissionOnboardingRecord,
        statuses: [PermissionStep: PermissionStatus],
        hasGateways: Bool
    ) -> [PermissionStep] {
        guard !record.completed, !hasGateways else { return [] }
        return PermissionStep.allCases.filter { step in
            !record.handled.contains(step) && statuses[step]?.isOpen == true
        }
    }
}

/// The onboarding's state machine, free of any platform API: shown once at the first run, resumed
/// after a relaunch, and again for local network alone when the first P2P gateway is added
/// without it.
struct PermissionOnboardingFlow: Equatable, Sendable {
    private(set) var record: PermissionOnboardingRecord
    private(set) var session: OnboardingSession?
    /// Asked or offered ("Not Now") in this run: nothing asks the same permission again straight after.
    private(set) var askedThisRun: Set<PermissionStep> = []
    /// Whether a P2P gateway existed at the last `observeGateways`; `nil` before the first.
    private var knownP2p: Bool?

    init(record: PermissionOnboardingRecord) {
        self.record = record
    }

    mutating func start(_ trigger: OnboardingTrigger, statuses: [PermissionStep: PermissionStatus], hasGateways: Bool) {
        guard session == nil else { return }
        switch trigger {
        case .launch:
            guard !record.completed else { return }
            let steps = PermissionOnboardingRules.firstRunSteps(record: record, statuses: statuses, hasGateways: hasGateways)
            if steps.isEmpty {
                record.completed = true
            } else {
                session = OnboardingSession(trigger: trigger, steps: steps)
            }
        case .firstP2pGateway:
            if statuses[.localNetwork]?.isOpen == true && !askedThisRun.contains(.localNetwork) {
                session = OnboardingSession(trigger: trigger, steps: [.localNetwork])
            }
        }
    }

    mutating func observeGateways(hasP2p: Bool, statuses: [PermissionStep: PermissionStatus]) {
        let before = knownP2p
        knownP2p = hasP2p
        if before == false && hasP2p {
            start(.firstP2pGateway, statuses: statuses, hasGateways: true)
        }
    }

    mutating func markAsked(_ step: PermissionStep) {
        askedThisRun.insert(step)
    }

    mutating func recordLocalNetworkAnswer(_ allowed: Bool?) {
        guard let allowed else { return }
        record.localNetworkAllowed = allowed
    }

    /// iOS answered for the step on screen (either way): on to the next.
    mutating func answered(_ step: PermissionStep) {
        if session?.current == step { advance() }
    }

    /// "Not Now" on the step on screen.
    mutating func skip() {
        guard let session else { return }
        askedThisRun.insert(session.current)
        advance()
    }

    /// Statuses read again (back from iOS Settings): a step settled meanwhile moves on.
    mutating func refresh(statuses: [PermissionStep: PermissionStatus]) {
        while let session, statuses[session.current]?.isOpen == false {
            advance()
        }
    }

    private mutating func advance() {
        guard let current = session else { return }
        record.handled.insert(current.current)
        if current.index + 1 < current.steps.count {
            session?.index += 1
        } else {
            session = nil
            record.completed = true
        }
    }
}

/// The onboarding for the views: `PermissionOnboardingFlow` saved in `UserDefaults` on each change.
@MainActor
@Observable
final class PermissionOnboarding {
    private(set) var flow: PermissionOnboardingFlow
    @ObservationIgnored private let defaults: UserDefaults

    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
        flow = PermissionOnboardingFlow(record: .load(from: defaults))
    }

    var session: OnboardingSession? { flow.session }
    var record: PermissionOnboardingRecord { flow.record }

    func wasAskedThisRun(_ step: PermissionStep) -> Bool {
        flow.askedThisRun.contains(step)
    }

    func start(_ trigger: OnboardingTrigger, statuses: [PermissionStep: PermissionStatus], hasGateways: Bool) {
        update { $0.start(trigger, statuses: statuses, hasGateways: hasGateways) }
    }

    func observeGateways(hasP2p: Bool, statuses: [PermissionStep: PermissionStatus]) {
        update { $0.observeGateways(hasP2p: hasP2p, statuses: statuses) }
    }

    func markAsked(_ step: PermissionStep) {
        update { $0.markAsked(step) }
    }

    func recordLocalNetworkAnswer(_ allowed: Bool?) {
        update { $0.recordLocalNetworkAnswer(allowed) }
    }

    func answered(_ step: PermissionStep) {
        update { $0.answered(step) }
    }

    func skip() {
        update { $0.skip() }
    }

    func refresh(statuses: [PermissionStep: PermissionStatus]) {
        update { $0.refresh(statuses: statuses) }
    }

    private func update(_ change: (inout PermissionOnboardingFlow) -> Void) {
        var next = flow
        change(&next)
        guard next != flow else { return }
        let recordChanged = next.record != flow.record
        flow = next
        if recordChanged { flow.record.save(to: defaults) }
    }
}
