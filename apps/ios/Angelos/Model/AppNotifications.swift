import Foundation
import HermesCore

/// What iOS allows the app's notifications, mirrored into `Foundation` for settings UI & tests.
enum NotificationAuthorizationStatus: Equatable, Sendable {
    case notDetermined
    case denied
    case authorized
    case unbundled
}

/// Persistent notification toggles (`notification.preferences`), kept separate from
/// `WorkspacePreferences` so layout preferences JSON keys stay unchanged.
struct NotificationPreferences: Codable, Equatable, Sendable {
    var enabled: Bool
    var soundEnabled: Bool
    var dockBadgeEnabled: Bool

    static let defaultsKey = "notification.preferences"

    init(enabled: Bool = true, soundEnabled: Bool = true, dockBadgeEnabled: Bool = true) {
        self.enabled = enabled
        self.soundEnabled = soundEnabled
        self.dockBadgeEnabled = dockBadgeEnabled
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        enabled = (try? c.decodeIfPresent(Bool.self, forKey: .enabled)) ?? true
        soundEnabled = (try? c.decodeIfPresent(Bool.self, forKey: .soundEnabled)) ?? true
        dockBadgeEnabled = (try? c.decodeIfPresent(Bool.self, forKey: .dockBadgeEnabled)) ?? true
    }

    static func load(from defaults: UserDefaults) -> NotificationPreferences {
        guard let data = defaults.data(forKey: defaultsKey),
              let stored = try? JSONDecoder().decode(NotificationPreferences.self, from: data)
        else { return NotificationPreferences() }
        return stored
    }

    func save(to defaults: UserDefaults) {
        if let data = try? JSONEncoder().encode(self) {
            defaults.set(data, forKey: Self.defaultsKey)
        }
    }
}

/// A system notification representing a request waiting on the user.
struct UserNotificationPayload: Equatable, Sendable {
    let identifier: String
    let threadIdentifier: String
    let ref: SessionRef
    let requestId: String
    let title: String
    let subtitle: String?
    let body: String
    let sound: Bool
}

/// An actionable in-app banner surfaced at the top of the workspace when a background tab/session
/// waits on an approval, clarify question, sudo password, or secret.
struct PromptBanner: Identifiable, Equatable, Sendable {
    enum Kind: Equatable, Sendable {
        case approval
        case clarify
        case sudo
        case secret
    }

    let id: String
    let kind: Kind
    let ref: SessionRef
    let requestId: String
    let title: String
    let detail: String
    var executionGeneration: Int64? = nil

    var systemImage: String {
        switch kind {
        case .approval: "checkmark.shield.fill"
        case .clarify: "questionmark.bubble.fill"
        case .sudo, .secret: "lock.shield.fill"
        }
    }

    var displayMessage: String {
        detail.isEmpty ? title : "\(title) — \(detail)"
    }
}

/// Semantic icon and severity for app-wide `lastNotice` banners.
enum AppNoticeStyle: Equatable, Sendable {
    enum Severity: Equatable, Sendable {
        case success
        case info
        case warning
    }

    static func classify(_ message: String) -> (systemImage: String, severity: Severity) {
        let lower = message.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        if lower.contains("already deleted")
            || lower.contains("already exited")
            || lower.contains("already finished")
            || lower.hasPrefix("nothing to ")
            || lower.contains("no longer takes")
            || lower.contains("does not reset")
            || lower.hasPrefix("create a bot first")
        {
            return ("info.circle.fill", .info)
        }
        return ("checkmark.circle.fill", .success)
    }
}

/// Prompt notifications for a request waiting on the user. The text and identifiers come from the
/// core (`core/src/notifications.rs`); this adds the session, the sound and the banner's kind.
enum AppNotificationFormatter {
    struct PreparedPrompt: Equatable, Sendable {
        let payload: UserNotificationPayload
        let banner: PromptBanner
        let executionGeneration: Int64?
    }

    static func notificationIdentifier(ref: SessionRef, requestId: String) -> String {
        promptNotificationIdentifier(gatewayId: ref.gatewayId, sessionId: ref.sessionId, requestId: requestId)
    }

    static func sessionThreadIdentifier(ref: SessionRef) -> String {
        sessionNotificationThreadIdentifier(gatewayId: ref.gatewayId, sessionId: ref.sessionId)
    }

    /// Extract notification details for a newly arrived waiting request. Replayed snapshot/reconnect
    /// prompts return `nil` so reconnects do not re-alert the user.
    static func prepare(
        event: SessionEvent,
        ref: SessionRef,
        sessionTitle: String?,
        gatewayName: String?,
        sound: Bool
    ) -> PreparedPrompt? {
        let kind: PromptBanner.Kind
        let executionGeneration: Int64?
        switch event {
        case .approvalRequested(let prompt):
            kind = .approval
            executionGeneration = prompt.executionGeneration
        case .clarifyRequested:
            kind = .clarify
            executionGeneration = nil
        case .sudoRequested:
            kind = .sudo
            executionGeneration = nil
        case .secretRequested:
            kind = .secret
            executionGeneration = nil
        default: return nil
        }
        guard let text = promptNotificationText(event: event, sessionTitle: sessionTitle, gatewayName: gatewayName) else {
            return nil
        }
        let id = notificationIdentifier(ref: ref, requestId: text.requestId)
        return PreparedPrompt(
            payload: UserNotificationPayload(
                identifier: id,
                threadIdentifier: sessionThreadIdentifier(ref: ref),
                ref: ref,
                requestId: text.requestId,
                title: text.title,
                subtitle: text.subtitle,
                body: text.body,
                sound: sound
            ),
            banner: PromptBanner(id: id, kind: kind, ref: ref, requestId: text.requestId,
                                 title: text.bannerTitle, detail: text.bannerDetail,
                                 executionGeneration: executionGeneration),
            executionGeneration: executionGeneration
        )
    }
}

/// Target carried by an iOS notification for tap activation and foreground presentation checks.
enum NotificationTarget: Equatable, Sendable {
    case chat(SessionRef)
    case kanban(KanbanTaskRoute, sceneSessionId: String? = nil)
}

/// A system notification representing a Kanban task waiting on the user (D8, D9).
struct KanbanNotificationPayload: Equatable, Sendable {
    let identifier: String; let route: KanbanTaskRoute
    let title: String; let subtitle: String?; let body: String; let sound: Bool
}

/// Platform delivery abstraction, keeping `Model/` free of `UIKit` / `UserNotifications` so
/// `scripts/test-swift-linux.sh` keeps building on Linux. iOS delivers through
/// `IOSNotificationDeliverer` (`Platform/`); elsewhere the no-op one below is used.
@MainActor
protocol NotificationDelivering: AnyObject {
    func setActivationHandler(_ handler: @escaping @MainActor (NotificationTarget) -> Void)
    func requestAuthorizationIfNeeded()
    func authorizationStatus() async -> NotificationAuthorizationStatus
    func deliver(_ payload: UserNotificationPayload)
    func deliverKanban(_ payload: KanbanNotificationPayload)
    func withdraw(identifiers: [String])
    func updateDock(pendingCount: Int, requestAttention: Bool)
}

extension NotificationDelivering {
    func deliverKanban(_ payload: KanbanNotificationPayload) {}
}

@MainActor
final class NoopNotificationDeliverer: NotificationDelivering {
    func setActivationHandler(_ handler: @escaping @MainActor (NotificationTarget) -> Void) {}
    func requestAuthorizationIfNeeded() {}
    func authorizationStatus() async -> NotificationAuthorizationStatus { .unbundled }
    func deliver(_ payload: UserNotificationPayload) {}
    func withdraw(identifiers: [String]) {}
    func updateDock(pendingCount: Int, requestAttention: Bool) {}
}

/// How a notice that comes while the app is in front shows (iOS asks each time), so it never
/// doubles what the app shows itself (`HermesAppModel.noticePresentation`).
enum NoticePresentation: Equatable, Sendable {
    /// Not at all: its chat is on screen and shows the request.
    case hidden
    /// In Notification Center, with its sound, but no banner: the in-app banner shows it.
    case listed
    /// A banner too, as when the app is away.
    case banner
}

/// A deliverer whose platform asks the app how a notice that comes while it is in front should
/// show. The model answers (`HermesAppModel.init`).
@MainActor
protocol NoticePresentationAsking: AnyObject {
    func setPresentationHandler(_ handler: @escaping @MainActor (NotificationTarget, String) -> NoticePresentation)
}

enum NotificationDeliverers {
    @MainActor
    static func platform() -> any NotificationDelivering {
        #if canImport(UIKit) && canImport(UserNotifications)
        IOSNotificationDeliverer.shared
        #else
        NoopNotificationDeliverer()
        #endif
    }
}
