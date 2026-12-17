#if canImport(UIKit) && canImport(UserNotifications)
import Foundation
import UIKit
@preconcurrency import UserNotifications

/// The keys a notice carries to find its chat again when it is tapped.
private enum NoticeInfo {
    static let gatewayId = "gatewayId"
    static let sessionId = "sessionId"
    static let requestId = "requestId"
    static let board = "board"
    static let taskId = "taskId"
    /// The category every request notice belongs to: its lock-screen wording.
    static let category = "hermes.request"
}

/// The model's notices (`NotificationDelivering`) as iOS notifications: one per request waiting
/// on the owner, grouped by chat, with the app icon's badge counting them. A tap opens the chat. A
/// notice that comes while the app is in front shows as the model says (`noticePresentation`): not
/// at all for the chat on screen, and without a second banner over the in-app one.
///
/// They are local notifications the app posts while it runs: the gateway sends no pushes, so
/// nothing comes once iOS has suspended the app (`BackgroundWorkHold` keeps it up a little after it
/// leaves the screen). No push entitlement or background mode is involved.
@MainActor
final class IOSNotificationDeliverer: NSObject, NotificationDelivering, NoticePresentationAsking {
    /// One for the app: iOS has a single notification delegate, and it must be set before the app
    /// finishes launching for a tap that launches it to arrive (`AngelosApp.init` makes this).
    static let shared = IOSNotificationDeliverer()

    private var activationHandler: (@MainActor (NotificationTarget) -> Void)?
    /// A tap that came before anything could open it.
    private var pendingActivation: NotificationTarget?
    private var presentationHandler: (@MainActor (NotificationTarget, String) -> NoticePresentation)?
    private var askingForAuthorization = false
    /// The notices delivered and not withdrawn, posted again if the owner allows notifications
    /// after they came (iOS drops one posted before).
    private var delivered: [String: UserNotificationPayload] = [:]
    private var badgeCount = 0

    private override init() {
        super.init()
        let center = UNUserNotificationCenter.current()
        center.delegate = self
        // With previews hidden (on the lock screen, by default) a notice shows its title and this.
        center.setNotificationCategories([
            UNNotificationCategory(identifier: NoticeInfo.category, actions: [], intentIdentifiers: [],
                                   hiddenPreviewsBodyPlaceholder: "Hermes is waiting for you",
                                   options: [.hiddenPreviewsShowTitle]),
        ])
        // An earlier run's notices and count are stale: this run does not know their requests, so
        // nothing would ever take them away. A request that still waits notifies again once its
        // chat is attached and the gateway reports it.
        center.removeAllDeliveredNotifications()
        center.setBadgeCount(0, withCompletionHandler: nil)
    }

    func setActivationHandler(_ handler: @escaping @MainActor (NotificationTarget) -> Void) {
        activationHandler = handler
        if let pending = pendingActivation {
            pendingActivation = nil
            handler(pending)
        }
    }

    func setPresentationHandler(_ handler: @escaping @MainActor (NotificationTarget, String) -> NoticePresentation) {
        presentationHandler = handler
    }

    /// Ask iOS once it is needed: the model asks as it starts and when the owner turns notices on,
    /// only while they are on; a delivery asks too. iOS shows its question only while the
    /// permission is undecided.
    func requestAuthorizationIfNeeded() {
        guard !askingForAuthorization else { return }
        askingForAuthorization = true
        Task {
            defer { askingForAuthorization = false }
            let center = UNUserNotificationCenter.current()
            guard await center.notificationSettings().authorizationStatus == .notDetermined else { return }
            let granted = (try? await center.requestAuthorization(options: [.alert, .sound, .badge])) ?? false
            if granted { postAgain() }
        }
    }

    func authorizationStatus() async -> NotificationAuthorizationStatus {
        let settings = await UNUserNotificationCenter.current().notificationSettings()
        switch settings.authorizationStatus {
        case .notDetermined:
            return .notDetermined
        case .denied:
            return .denied
        case .authorized, .provisional, .ephemeral:
            return .authorized
        @unknown default:
            return .authorized
        }
    }

    func deliver(_ payload: UserNotificationPayload) {
        delivered[payload.identifier] = payload
        post(payload)
        requestAuthorizationIfNeeded()
    }

    func deliverKanban(_ payload: KanbanNotificationPayload) {
        let board = payload.route.board ?? ""
        post(id: payload.identifier, thread: "kanban::\(payload.route.gatewayId)::\(board)", title: payload.title, subtitle: payload.subtitle,
             body: payload.body, sound: payload.sound, userInfo: [NoticeInfo.gatewayId: payload.route.gatewayId, NoticeInfo.board: board, NoticeInfo.taskId: payload.route.taskId])
        requestAuthorizationIfNeeded()
    }

    func withdraw(identifiers: [String]) {
        guard !identifiers.isEmpty else { return }
        for id in identifiers {
            delivered[id] = nil
        }
        let center = UNUserNotificationCenter.current()
        center.removePendingNotificationRequests(withIdentifiers: identifiers)
        center.removeDeliveredNotifications(withIdentifiers: identifiers)
    }

    /// The app icon's badge (the Mac's Dock badge). iOS has no "request attention" for an app.
    func updateDock(pendingCount: Int, requestAttention: Bool) {
        badgeCount = max(0, pendingCount)
        UNUserNotificationCenter.current().setBadgeCount(badgeCount, withCompletionHandler: nil)
    }

    private func post(_ payload: UserNotificationPayload) {
        post(id: payload.identifier, thread: payload.threadIdentifier, title: payload.title, subtitle: payload.subtitle, body: payload.body,
             sound: payload.sound, userInfo: [NoticeInfo.gatewayId: payload.ref.gatewayId, NoticeInfo.sessionId: payload.ref.sessionId, NoticeInfo.requestId: payload.requestId])
    }

    private func post(id: String, thread: String, title: String, subtitle: String?, body: String, sound: Bool, userInfo: [AnyHashable: Any]) {
        let content = UNMutableNotificationContent()
        content.title = title
        if let subtitle, !subtitle.isEmpty { content.subtitle = subtitle }
        content.body = body
        content.threadIdentifier = thread
        content.categoryIdentifier = NoticeInfo.category
        content.userInfo = userInfo
        if sound { content.sound = .default }
        UNUserNotificationCenter.current().add(UNNotificationRequest(identifier: id, content: content, trigger: nil))
    }

    /// The owner just allowed notifications: what came while iOS was asking shows now.
    private func postAgain() {
        for payload in delivered.values { post(payload) }
        UNUserNotificationCenter.current().setBadgeCount(badgeCount, withCompletionHandler: nil)
    }

    private func activate(_ target: NotificationTarget) {
        if let activationHandler { activationHandler(target) } else { pendingActivation = target }
    }

    private func presentationOptions(target: NotificationTarget?, identifier: String, sound: Bool) -> UNNotificationPresentationOptions {
        let presentation = target.flatMap { presentationHandler?($0, identifier) } ?? .banner
        switch presentation {
        case .hidden:
            return []
        case .listed:
            return sound ? [.list, .sound] : [.list]
        case .banner:
            return sound ? [.banner, .list, .sound] : [.banner, .list]
        }
    }

    private nonisolated static func target(in userInfo: [AnyHashable: Any]) -> NotificationTarget? {
        guard let gatewayId = userInfo[NoticeInfo.gatewayId] as? String, !gatewayId.isEmpty else { return nil }
        if let board = userInfo[NoticeInfo.board] as? String, !board.isEmpty,
           let taskId = userInfo[NoticeInfo.taskId] as? String, !taskId.isEmpty {
            return .kanban(KanbanTaskRoute(gatewayId: gatewayId, board: board, taskId: taskId))
        }
        if let sessionId = userInfo[NoticeInfo.sessionId] as? String {
            return .chat(SessionRef(gatewayId: gatewayId, sessionId: sessionId))
        }
        return nil
    }
}

extension IOSNotificationDeliverer: UNUserNotificationCenterDelegate {
    /// A notice arriving while the app is in front: shown as the model says.
    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        willPresent notification: UNNotification,
        withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void
    ) {
        let request = notification.request
        let target = Self.target(in: request.content.userInfo)
        let identifier = request.identifier
        let sound = request.content.sound != nil
        Task { @MainActor in
            completionHandler(self.presentationOptions(target: target, identifier: identifier, sound: sound))
        }
    }

    /// A tap on a notice, also one that launched the app: open its chat or Kanban task.
    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        didReceive response: UNNotificationResponse,
        withCompletionHandler completionHandler: @escaping () -> Void
    ) {
        let tapped = response.actionIdentifier == UNNotificationDefaultActionIdentifier
        let target = Self.target(in: response.notification.request.content.userInfo)
        Task { @MainActor in
            if tapped, let target {
                if case .kanban(let route, _) = target {
                    self.activate(.kanban(route, sceneSessionId: response.targetScene?.session.persistentIdentifier))
                } else {
                    self.activate(target)
                }
            }
            completionHandler()
        }
    }
}
#endif
