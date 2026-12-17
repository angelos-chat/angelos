import Foundation
import HermesCore
import Observation
import XCTest
@testable import Angelos

/// Records what the model hands the platform, and plays the platform's side: a tap on a notice,
/// and iOS asking how a notice that comes while the app is in front should show.
@MainActor
private final class NoticeRecorder: NotificationDelivering, NoticePresentationAsking {
    private(set) var delivered: [UserNotificationPayload] = []
    private(set) var withdrawn: [String] = []
    private(set) var badges: [Int] = []
    private var activationHandler: (@MainActor (NotificationTarget) -> Void)?
    private var presentationHandler: (@MainActor (NotificationTarget, String) -> NoticePresentation)?

    func setActivationHandler(_ handler: @escaping @MainActor (NotificationTarget) -> Void) {
        activationHandler = handler
    }

    func setPresentationHandler(_ handler: @escaping @MainActor (NotificationTarget, String) -> NoticePresentation) {
        presentationHandler = handler
    }

    func requestAuthorizationIfNeeded() {}

    func authorizationStatus() async -> NotificationAuthorizationStatus { .authorized }

    func deliver(_ payload: UserNotificationPayload) {
        delivered.append(payload)
    }

    func withdraw(identifiers: [String]) {
        withdrawn += identifiers
    }

    func updateDock(pendingCount: Int, requestAttention: Bool) {
        badges.append(pendingCount)
    }

    func tap(_ ref: SessionRef) {
        activationHandler?(.chat(ref))
    }

    func presentation(of ref: SessionRef, _ identifier: String) -> NoticePresentation? {
        presentationHandler?(.chat(ref), identifier)
    }
}

/// Raised by an observation's change (it may be called off the test's own context).
private final class Flag: @unchecked Sendable {
    var raised = false
}

/// I4 on the phone: on screen is what the navigation shows (`showingChats(_:onScreen:)`), a tapped
/// notice or banner leaves its chat for the navigation to push (`chatToShow`), a notice that comes
/// while the app is in front is never shown twice (`noticePresentation`), the badge, and the work
/// that keeps the app up a little after it leaves the screen (`hasBackgroundWork`).
@MainActor
final class PhoneNotificationsTests: XCTestCase {
    private var configDir: URL!
    private var suite: String!
    private var defaults: UserDefaults!
    private var fake: FakeGatewayClient!
    private var notices: NoticeRecorder!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-phone-notifications-tests-\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suite)
        fake = FakeGatewayClient()
        notices = NoticeRecorder()
        let manager = try MultiGatewayManager(configDir: configDir.path)
        fake.pauseManager = manager
        model = HermesAppModel(manager: manager, client: fake,
                               defaults: defaults, notifications: notices)
    }

    override func tearDown() async throws {
        model.shutdown()
        defaults.removePersistentDomain(forName: suite)
        try? FileManager.default.removeItem(at: configDir)
    }

    // MARK: - On screen

    func testARequestInTheChatOnScreenNeitherNotifiesNorShowsTheBanner() async throws {
        try await connect()
        let shown = try await open("shown")
        let other = try await open("other")
        model.showingChats([shown, other], onScreen: shown)
        XCTAssertEqual(model.selectedTabId, shown, "the chat on screen is the selected one")

        ask("shown", "p1")
        XCTAssertEqual(notices.delivered, [])
        XCTAssertNil(model.promptBanner)

        ask("other", "p2")
        XCTAssertEqual(notices.delivered.map(\.identifier), [noticeId("other", "p2")])
        XCTAssertEqual(model.promptBanner?.ref, ref("other"))
    }

    /// Two iPad windows: one going back to its list neither closes nor hides the chat the other
    /// shows, and that chat closes once no window holds it.
    func testAWindowGoingBackLeavesTheChatAnotherWindowShows() async throws {
        try await connect()
        let shown = try await open("shown")
        model.showingChats([shown], onScreen: shown, window: "one")
        model.showingChats([], onScreen: nil, window: "two")
        XCTAssertNotNil(model.tab(shown), "window one still holds it")

        ask("shown", "p1")
        XCTAssertEqual(notices.delivered, [], "on screen in window one")
        XCTAssertNil(model.promptBanner)

        model.windowClosed("one")
        XCTAssertNotNil(model.tab(shown), "a request waits in it")
    }

    func testGoingBackToTheListLeavesAnotherChatsNoticeAndBanner() async throws {
        try await connect()
        let waiting = try await open("waiting")
        let shown = try await open("shown")
        ask("waiting", "p1")
        model.showingChats([shown], onScreen: shown)
        XCTAssertNotNil(model.tab(waiting), "a chat a request waits in stays open")
        XCTAssertEqual(notices.delivered.map(\.identifier), [noticeId("waiting", "p1")])
        XCTAssertEqual(model.promptBanner?.ref, ref("waiting"))

        // Back on the list the idle chat closes. Closing the selected tab would select another;
        // that must not read the waiting chat, nor take its notice and banner away.
        model.showingChats([], onScreen: nil)
        XCTAssertNil(model.tab(shown))
        XCTAssertNotNil(model.tab(waiting))
        XCTAssertNil(model.selectedTabId)
        XCTAssertFalse(notices.withdrawn.contains(noticeId("waiting", "p1")))
        XCTAssertEqual(model.promptBanner?.ref, ref("waiting"))
        XCTAssertEqual(model.sessions[ref("waiting")]?.unread, true)

        // Nothing is on screen: the next request there notifies too.
        ask("waiting", "p2")
        XCTAssertEqual(notices.delivered.map(\.identifier), [noticeId("waiting", "p1"), noticeId("waiting", "p2")])
    }

    func testShowingAChatClearsItsNoticeAndBannerButNotTheBadge() async throws {
        try await connect()
        let first = try await open("first")
        let second = try await open("second")
        model.showingChats([first, second], onScreen: first)
        ask("second", "p1")
        XCTAssertEqual(model.promptBanner?.ref, ref("second"))
        XCTAssertEqual(notices.badges.last, 1)

        // Its view appears (and selects it) before the navigation says it is on screen: not yet.
        model.select(second)
        XCTAssertFalse(notices.withdrawn.contains(noticeId("second", "p1")))
        XCTAssertNotNil(model.promptBanner)

        model.showingChats([first, second], onScreen: second)
        XCTAssertTrue(model.isOnScreen(ref("second")))
        XCTAssertFalse(model.isOnScreen(ref("first")))
        XCTAssertTrue(notices.withdrawn.contains(noticeId("second", "p1")))
        XCTAssertNil(model.promptBanner)
        XCTAssertEqual(model.totalPendingNotificationCount, 1, "the badge waits for the answer")
        XCTAssertEqual(notices.badges.last, 1)
    }

    func testComingBackClearsTheNoticesOfTheChatOnScreenOnly() async throws {
        try await connect()
        let shown = try await open("shown")
        let other = try await open("other")
        model.showingChats([shown, other], onScreen: shown)

        model.setAppActive(false)
        ask("shown", "p1")
        ask("other", "p2")
        XCTAssertEqual(Set(notices.delivered.map(\.identifier)), [noticeId("shown", "p1"), noticeId("other", "p2")],
                       "away from the app, the chat on screen notifies too")
        XCTAssertEqual(model.promptBanner?.ref, ref("other"), "never a banner for the chat on screen")

        model.setAppActive(true)
        XCTAssertTrue(notices.withdrawn.contains(noticeId("shown", "p1")))
        XCTAssertFalse(notices.withdrawn.contains(noticeId("other", "p2")))
    }

    // MARK: - Opening from a notice or the banner

    func testATappedNoticeOrBannerLeavesItsChatForTheNavigationToShow() async throws {
        try await connect()
        notices.tap(ref("asked"))
        let asked = try XCTUnwrap(model.chatToShow, "the navigation is asked to push the chat")
        XCTAssertEqual(model.tab(asked)?.ref, ref("asked"))
        await eventually("asked loaded") { self.model.sessions[self.ref("asked")]?.historyLoaded == true }

        // The navigation pushes it and clears the request; it is on screen once the navigation says so.
        model.chatToShow = nil
        model.showingChats([asked], onScreen: asked)
        XCTAssertTrue(model.isOnScreen(ref("asked")))

        // A request in a chat held under it shows the banner; opening the banner asks for that chat.
        let other = try await open("other")
        model.showingChats([asked, other], onScreen: asked)
        ask("other", "p1")
        let banner = try XCTUnwrap(model.promptBanner)
        model.openPromptBanner(banner)
        XCTAssertEqual(model.chatToShow, other, "an open chat is shown again, not opened twice")
        XCTAssertEqual(model.tabs.filter { $0.ref == self.ref("other") }.count, 1)
        XCTAssertNil(model.promptBanner)
        XCTAssertTrue(notices.withdrawn.contains(noticeId("other", "p1")))

        // A notice outliving its gateway opens nothing.
        model.chatToShow = nil
        notices.tap(SessionRef(gatewayId: "gone", sessionId: "x"))
        XCTAssertNil(model.chatToShow)
        XCTAssertFalse(model.tabs.contains { $0.gatewayId == "gone" })
    }

    func testANoticeTappedBeforeItsGatewayConnectsOpensAChatThatLoadsOnceItDoes() async throws {
        // As on a launch from a notice: the tap comes before the first connect is through.
        fake.fail["connect"] = HermesError.NotConnected
        try model.addGateway(gatewayConfig())
        await eventually("connect failed") {
            if case .failed = self.model.state(for: "g1") { true } else { false }
        }
        fake.fail["resumeSession"] = HermesError.NotConnected

        notices.tap(ref("asked"))
        let asked = try XCTUnwrap(model.chatToShow)
        await eventually("open tried") { self.model.sessions[self.ref("asked")]?.needsResync == true }
        XCTAssertNotEqual(model.sessions[ref("asked")]?.historyLoaded, true)
        XCTAssertFalse(hasErrorNotice("asked"), "the chat's connection bar says why; no error in the chat")

        fake.fail = [:]
        await model.connect(gatewayId: "g1")
        await eventually("loaded once connected") { self.model.sessions[self.ref("asked")]?.historyLoaded == true }
        XCTAssertEqual(model.tab(asked)?.ref, ref("asked"))
        XCTAssertFalse(hasErrorNotice("asked"))
    }

    // MARK: - A notice while the app is in front

    func testANoticeWhileTheAppIsInFrontIsNeverShownTwice() async throws {
        try await connect()
        let shown = try await open("shown")
        let other = try await open("other")
        model.showingChats([shown, other], onScreen: shown)

        XCTAssertEqual(notices.presentation(of: ref("shown"), noticeId("shown", "p0")), .hidden,
                       "the chat on screen shows the request itself")

        ask("other", "p1")
        XCTAssertEqual(notices.presentation(of: ref("other"), noticeId("other", "p1")), .listed,
                       "the in-app banner shows it: no second banner")
        model.dismissPromptBanner()
        XCTAssertEqual(notices.presentation(of: ref("other"), noticeId("other", "p1")), .banner)

        model.setAppActive(false)
        XCTAssertEqual(notices.presentation(of: ref("shown"), noticeId("shown", "p0")), .banner,
                       "not active (Control Center, the app switcher): every notice shows")
    }

    func testQueuedNoticeIsHiddenAtPresentationAfterPause() async throws {
        try await connect()
        let shown = try await open("shown")
        let other = try await open("other")
        model.showingChats([shown, other], onScreen: shown)
        ask("other", "p1")
        let identifier = noticeId("other", "p1")
        XCTAssertTrue(notices.delivered.contains { $0.identifier == identifier })

        _ = try model.setGatewayPaused(id: "g1", paused: true)
        XCTAssertTrue(model.isGatewayPaused("g1"))
        XCTAssertTrue(notices.withdrawn.contains(identifier))
        XCTAssertEqual(notices.presentation(of: ref("other"), identifier), .hidden,
                       "a queued OS presentation must be suppressed after pause")

        model.setAppActive(false)
        XCTAssertEqual(notices.presentation(of: ref("other"), identifier), .hidden,
                       "a queued OS presentation must stay hidden after pause even when inactive")
    }

    // MARK: - Badge

    func testTheBadgeCountsEveryWaitingRequestOnScreenOrNot() async throws {
        try await connect()
        let shown = try await open("shown")
        let other = try await open("other")
        model.showingChats([shown, other], onScreen: shown)

        ask("shown", "p1")
        ask("other", "p2")
        XCTAssertEqual(notices.delivered.count, 1, "only the chat off screen notifies")
        XCTAssertEqual(notices.badges.last, 2, "both are counted")

        model.respondApproval(try XCTUnwrap(approval("other", "p2")), choice: "once")
        await eventually("answered") { self.notices.badges.last == 1 }
        XCTAssertTrue(notices.withdrawn.contains(noticeId("other", "p2")))

        model.setDockBadgeEnabled(false)
        XCTAssertEqual(notices.badges.last, 0)
        model.setDockBadgeEnabled(true)
        XCTAssertEqual(notices.badges.last, 1)

        model.apply(.session(ref("shown"), .promptSettled(promptId: "p1")))
        XCTAssertEqual(notices.badges.last, 0)
    }

    // MARK: - Leaving the screen

    func testTheAppHoldsOnWhileATurnRunsOrARequestWaits() async throws {
        try await connect()
        _ = try await open("chat")
        XCTAssertFalse(model.hasBackgroundWork)

        let flag = Flag()
        withObservationTracking { _ = model.hasBackgroundWork } onChange: { flag.raised = true }
        model.apply(.session(ref("chat"), .messageStart(turnId: "t1")))
        XCTAssertTrue(model.hasBackgroundWork, "a turn runs")
        XCTAssertTrue(flag.raised, "the platform's hold hears of the change (`BackgroundWorkHold`)")

        ask("chat", "p1")
        model.apply(.session(ref("chat"), .messageComplete(text: "done", status: nil, reasoning: nil, error: nil)))
        XCTAssertTrue(model.hasBackgroundWork, "the turn is over, but a request waits")

        model.apply(.session(ref("chat"), .promptSettled(promptId: "p1")))
        XCTAssertFalse(model.hasBackgroundWork)
    }

    // MARK: - Helpers

    private func gatewayConfig() -> GatewayConfig {
        GatewayConfig(
            id: "g1", name: "Work", endpoint: "wss://gw.example/api/ws", authToken: nil, operatorName: "ops", isActive: true,
            mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil, credentialKind: "session_token"
        )
    }

    private func connect() async throws {
        try model.addGateway(gatewayConfig())
        await eventually("connected") { self.model.isConnected("g1") }
    }

    /// Open a chat and wait for its history, which would otherwise replace requests applied first.
    private func open(_ sessionId: String) async throws -> HermesAppModel.ChatTab.ID {
        let id = try XCTUnwrap(model.openChat(ref(sessionId), profile: "default", title: sessionId.capitalized))
        await eventually("\(sessionId) loaded") { self.model.sessions[self.ref(sessionId)]?.historyLoaded == true }
        return id
    }

    private func ref(_ sessionId: String) -> SessionRef {
        SessionRef(gatewayId: "g1", sessionId: sessionId)
    }

    private func ask(_ sessionId: String, _ promptId: String) {
        model.apply(.session(ref(sessionId), .approvalRequested(prompt: ApprovalPrompt(
            promptId: promptId, executionGeneration: 1, command: "make deploy", description: "Deploy",
            choices: ["once", "deny"], replayed: false))))
    }

    private func noticeId(_ sessionId: String, _ promptId: String) -> String {
        AppNotificationFormatter.notificationIdentifier(ref: ref(sessionId), requestId: promptId)
    }

    private func approval(_ sessionId: String, _ promptId: String) -> ApprovalRequest? {
        model.sessions[ref(sessionId)]?.entries.lazy.compactMap { entry -> ApprovalRequest? in
            if case .approval(let request) = entry, request.promptId == promptId { request } else { nil }
        }.first
    }

    private func hasErrorNotice(_ sessionId: String) -> Bool {
        model.sessions[ref(sessionId)]?.entries.contains { entry in
            if case .notice(let notice) = entry { notice.kind == .error } else { false }
        } ?? false
    }

    private func eventually(_ what: String, _ condition: () -> Bool) async {
        for _ in 0..<400 {
            if condition() { return }
            try? await Task.sleep(for: .milliseconds(5))
        }
        XCTFail("timed out waiting for \(what); calls: \(fake.calls)")
    }
}
