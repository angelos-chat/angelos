import Foundation
import HermesCore
import XCTest
@testable import Angelos

@MainActor
final class BotRowTests: XCTestCase {
    private var configDir: URL!
    private var defaults: UserDefaults!
    private var suite: String!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-bot-row-tests-\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suite)
        fake = FakeGatewayClient()
        model = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.path), client: fake, defaults: defaults)
    }

    override func tearDown() async throws {
        model.shutdown()
        defaults.removePersistentDomain(forName: suite)
        try? FileManager.default.removeItem(at: configDir)
    }

    // MARK: - Navigation & Restoration

    func testRootTabRecoveryMapsBotsAndUnknownToChats() async {
        XCTAssertEqual(RootTabKind.recover(persistedRawValue: "chats"), .chats)
        XCTAssertEqual(RootTabKind.recover(persistedRawValue: "projects"), .projects)
        XCTAssertEqual(RootTabKind.recover(persistedRawValue: "telegram"), .telegram)
        XCTAssertEqual(RootTabKind.recover(persistedRawValue: "kanban"), .kanban)
        XCTAssertEqual(RootTabKind.recover(persistedRawValue: "settings"), .settings)
        XCTAssertEqual(RootTabKind.recover(persistedRawValue: "bots"), .chats)
        XCTAssertEqual(RootTabKind.recover(persistedRawValue: "Bots"), .chats)
        XCTAssertEqual(RootTabKind.recover(persistedRawValue: "unknown"), .chats)
        XCTAssertEqual(RootTabKind.recover(persistedRawValue: nil), .chats)
        XCTAssertEqual(RootTabKind.recover(persistedRawValue: ""), .chats)

        XCTAssertFalse(RootTabKind.allCases.map(\.rawValue).contains("bots"))
        XCTAssertEqual(RootTabKind.tabAfterKanbanVisibilityChange(selected: .kanban, kanbanShown: false), .chats)
        XCTAssertEqual(RootTabKind.tabAfterKanbanVisibilityChange(selected: .kanban, kanbanShown: true), .kanban)
        XCTAssertEqual(RootTabKind.tabAfterKanbanVisibilityChange(selected: .projects, kanbanShown: false), .projects)

        XCTAssertEqual(RootTabKind.targetStackForChatPush(from: .projects).stack, "projects")
        XCTAssertEqual(RootTabKind.targetStackForChatPush(from: .settings).tab, .chats)
        XCTAssertEqual(RootTabKind.targetStackForChatPush(from: .settings).stack, RootTabKind.chatsStack)
    }

    // MARK: - Row Projection & Ordering

    func testRowVisibilityRespectsCustomAndDefaultRules() async {
        let stockDefault = makeBot(gatewayId: "g1", name: "default", custom: false, lastActive: 100)
        XCTAssertFalse(BotRowProjection.shouldShowRow(visibleBots: []))
        XCTAssertFalse(BotRowProjection.shouldShowRow(visibleBots: [stockDefault]))

        let customDefault = makeBot(gatewayId: "g1", name: "default", custom: true, lastActive: 100)
        XCTAssertTrue(BotRowProjection.shouldShowRow(visibleBots: [customDefault]))

        let atlas = makeBot(gatewayId: "g1", name: "Atlas", custom: false, lastActive: 200)
        XCTAssertTrue(BotRowProjection.shouldShowRow(visibleBots: [stockDefault, atlas]))
    }

    func testHiddenFilteredGatewayScopedAndStatusNeverReorders() async {
        let bots = [
            makeBot(gatewayId: "g1", name: "default", pinned: false, hidden: false, custom: false, lastActive: 100),
            makeBot(gatewayId: "g1", name: "Atlas", pinned: true, hidden: false, custom: false, lastActive: 50),
            makeBot(gatewayId: "g1", name: "HiddenBot", pinned: true, hidden: true, custom: false, lastActive: 999),
            makeBot(gatewayId: "g1", name: "Musa", pinned: false, hidden: false, custom: false, lastActive: 300),
            makeBot(gatewayId: "g2", name: "Writer", pinned: true, hidden: false, custom: false, lastActive: 500),
        ]

        let items = BotRowProjection.buildItems(
            roster: bots,
            listedGatewayIds: ["g1"],
            activeGatewayId: "g1",
            statusFor: { bot in
                bot.name == "default"
                    ? BotRowStatus(open: false, working: true, unread: true, needsYou: false)
                    : BotRowStatus()
            }
        )

        XCTAssertEqual(items.map(\.bot.name), ["Atlas", "Musa", "default"])
        XCTAssertEqual(items.map(\.id), ["g1::Atlas", "g1::Musa", "g1::default"])
        // The ring and the highlight come with the items, worked out with the status.
        XCTAssertEqual(items.map(\.ringKind), [.none, .none, .none])
        XCTAssertEqual(items.map(\.isHot), [false, false, true])
    }

    /// The old Bots pane's filter, kept by the row (the core's `visibleBotRowBots`): a bot a
    /// disconnected gateway still lists gives way to a reachable bot of the same name; its other
    /// bots stay, in order.
    func testRowPrefersReachableBotsOverUnreachableTwins() async {
        let roster = [
            makeBot(gatewayId: "lan", name: "default", lastActive: 900, reachable: false),
            makeBot(gatewayId: "lan", name: "atlas", lastActive: 800, reachable: false),
            makeBot(gatewayId: "lan", name: "solo", lastActive: 700, reachable: false),
            makeBot(gatewayId: "p2p", name: "default", lastActive: 100),
            makeBot(gatewayId: "p2p", name: "atlas", lastActive: 50),
        ]
        XCTAssertEqual(
            BotRowProjection.visibleBots(from: roster, listedGatewayIds: ["lan", "p2p"]).map(\.id),
            ["lan::solo", "p2p::default", "p2p::atlas"]
        )
        XCTAssertEqual(BotRowProjection.visibleBots(from: roster, listedGatewayIds: ["lan"]).map(\.id), ["lan::solo"])
    }

    // MARK: - Status Combinations

    func testStatusCombinationsPreserveNonColorSignals() async {
        let idle = BotRowStatus()
        XCTAssertEqual(idle.ringKind, .none)
        XCTAssertFalse(idle.isHot)
        XCTAssertNil(idle.accessibilitySummary)

        let openOnly = BotRowStatus(open: true)
        XCTAssertEqual(openOnly.ringKind, .none)
        XCTAssertFalse(openOnly.isHot)
        XCTAssertEqual(openOnly.accessibilitySummary, "Selected")

        let waiting = BotRowStatus(needsYou: true)
        XCTAssertEqual(waiting.ringKind, .none)
        XCTAssertTrue(waiting.isHot)
        XCTAssertEqual(waiting.accessibilitySummary, "Needs your attention")

        let combined = BotRowStatus(open: true, working: true, unread: true, needsYou: true)
        XCTAssertEqual(combined.ringKind, .none)
        XCTAssertTrue(combined.isHot)
        XCTAssertTrue(combined.unread)
        XCTAssertTrue(combined.needsYou)
        XCTAssertEqual(combined.accessibilitySummary, "Working, Needs your attention, Unread, Selected")
    }

    // MARK: - Bot Mark Palette & Normalization

    func testStockDefaultAndPickedFaceColours() async {
        let stock = makeBot(gatewayId: "g1", name: "default")
        let palette = BotMarkPalette.resolve(appearance: BotRules.appearance(stock), isStockDefault: BotRowProjection.isStockDefault(stock))
        XCTAssertTrue(palette.themed)
        XCTAssertEqual(palette.shape, "circle")
        XCTAssertEqual(palette.gaze, 0)
        for unknown in ["sigil-3", "blobatar:abc"] {
            XCTAssertEqual(normalizedBotShape(shape: unknown), "circle")
        }
        XCTAssertEqual(normalizedBotShape(shape: "drop"), "droplet")
        XCTAssertEqual(normalizedBotShape(shape: "pill"), "capsule")
        XCTAssertEqual(normalizedBotShape(shape: "cloud"), "cloud")
        let cases: [(String, UInt32)] = [("#9b7bff", 0xffffff), ("#f6f0e4", 0x141416)]
        for (hex, eye) in cases {
            let bot = makeBot(gatewayId: "g1", name: "Atlas", color: hex)
            XCTAssertEqual(BotMarkPalette.resolve(appearance: BotRules.appearance(bot), isStockDefault: false).eye, eye)
        }
    }

    func testHeaderPlusOpensFreshDraftAndKeepsProfileAndGateway() async {
        let id = model.startChat(gatewayId: "g1", profile: "ops")
        let current = model.selectedTab
        XCTAssertEqual(current?.profile, "ops")
        XCTAssertEqual(current?.gatewayId, "g1")
        XCTAssertNil(current?.sessionId)
        let second = model.startChat(gatewayId: "g1", profile: "ops", from: current)
        XCTAssertNotEqual(second, id)
        XCTAssertEqual(model.selectedTab?.profile, "ops")
        XCTAssertNil(model.selectedTab?.sessionId)
    }

    func testFaceNameVectors() async {
        let cases: [(String, String, UInt8, UInt32)] = [
            ("Angelos", "hexagon", 2, 0xc5e84a),
            ("Atlas", "capsule", 3, 0x3b82f6),
            ("Musa", "cloud", 2, 0x66d1ff),
            ("Ledger", "pebble", 3, 0x3b82f6),
            ("Nimbus SEO", "capsule", 5, 0x4de0c0),
            ("Lumi", "hexagon", 0, 0xff8fb1),
            ("Reviewer", "hexagon", 4, 0x4de0c0),
            ("default", "pebble", 4, 0xc5e84a),
            ("", "circle", 0, 0x66d1ff),
            ("é", "pebble", 5, 0x4de0c0),
            ("🐴", "hexagon", 1, 0xc5e84a),
            ("research", "capsule", 5, 0x3b82f6),
            ("coder", "hexagon", 2, 0xff5f6d),
            ("writer", "capsule", 0, 0xc5e84a),
        ]
        for (name, shape, gaze, body) in cases {
            let bot = makeBot(gatewayId: "g1", name: name, custom: true)
            let palette = BotMarkPalette.resolve(appearance: BotRules.appearance(bot), isStockDefault: BotRowProjection.isStockDefault(bot))
            XCTAssertEqual(botAutoColor(name: name), String(format: "#%06x", body))
            XCTAssertEqual(botDefaultShape(name: name), shape)
            XCTAssertEqual(palette.themed, name == "default")
            XCTAssertEqual(palette.shape, name == "default" ? "circle" : shape, name)
            XCTAssertEqual(palette.gaze, name == "default" ? 0 : gaze, name)
            XCTAssertEqual(palette.body, body, name)
        }
    }

    func testOwnerAndFullWidthTurnPreviews() async {
        let owner = model.chatOwner(gatewayId: "offline", profile: nil)
        XCTAssertEqual(model.botDisplayName(owner), "Hermes")
        XCTAssertTrue(BotRules.appearance(owner).themed)
        XCTAssertEqual(ChatThreadLayout.assistantIndent, 0)
        XCTAssertEqual(turnPhase(running: true, waiting: true, hasContent: true), .waiting)
        XCTAssertEqual(turnPhase(running: true, waiting: false, hasContent: false), .loading)
        XCTAssertEqual(mediaPreviewRatio(width: 824, height: 1830), 0.8)
        XCTAssertEqual(mediaPreviewRatio(width: 2000, height: 500), 2.4)
        let widePair = mediaPairRatio(firstW: 1335, firstH: 835, secondW: 1335, secondH: 610)
        XCTAssertGreaterThan(widePair, 1.5)
        XCTAssertNotEqual(widePair, 0.8)
        XCTAssertEqual(mediaPairRatio(firstW: 824, firstH: 1830, secondW: 900, secondH: 1950), 0.8)
        let mixedPair = mediaPairRatio(firstW: 824, firstH: 1830, secondW: 1335, secondH: 610)
        XCTAssertGreaterThan(mixedPair, 0.8)
        XCTAssertLessThan(mixedPair, 2.4)
        XCTAssertTrue(mediaPreviewUsesContain(width: 4000, height: 500, slotRatio: 2.4))
        XCTAssertTrue(mediaPreviewUsesContain(width: 1335, height: 610, slotRatio: mixedPair))
        XCTAssertFalse(mediaPreviewUsesContain(width: 1335, height: 835, slotRatio: mediaPreviewRatio(width: 1335, height: 835)))
    }

    func testFaceExpressionPriority() async {
        let waiting = BotRowStatus(working: true, needsYou: true)
        XCTAssertEqual(waiting.faceExpression(done: false), "confused")
        XCTAssertEqual(BotRowStatus(working: true).faceExpression(done: false), "attentive")
        XCTAssertEqual(BotRowStatus(error: true).faceExpression(done: true), "sad")
        XCTAssertEqual(BotRowStatus(unread: true).faceExpression(done: true), "happy")
        XCTAssertEqual(BotRowStatus(unread: true).faceExpression(done: false), "excited")
        XCTAssertEqual(BotRowStatus().faceExpression(done: false), "neutral")
    }

    /// An idle bot keeps looking at you however long it has been idle: never sleepy.
    func testABotIdleForHoursStillLooksAtYou() async {
        let hoursAgo = Int64(Date().addingTimeInterval(-6 * 3600).timeIntervalSince1970 * 1000)
        XCTAssertEqual(BotRowStatus(activityMs: hoursAgo).faceExpression(done: false), "neutral")
        XCTAssertEqual(BotRowStatus(activityMs: 1).faceExpression(done: false), "neutral")
    }

    // MARK: - Model Integration

    func testModelBotRowIntegrationTracksScopeAndLiveStates() async throws {
        try await connect("g1", roster: [
            FakeGatewayClient.botProfile("default", lastActive: 100, canonical: "c-default"),
            FakeGatewayClient.botProfile("atlas", pinned: true, lastActive: 300, canonical: "c-atlas"),
        ])
        try await connect("g2", roster: [
            FakeGatewayClient.botProfile("default", lastActive: 50),
            FakeGatewayClient.botProfile("musa", lastActive: 200, canonical: "c-musa"),
        ])

        XCTAssertTrue(model.shouldShowChatsBotRow)
        XCTAssertEqual(model.chatBotRowItems().map(\.id), ["g1::atlas", "g1::default"])

        model.setSidebarShowsAllGateways(true)
        XCTAssertEqual(model.chatBotRowItems().map(\.id), ["g1::atlas", "g2::musa", "g1::default", "g2::default"])

        model.selectGateway(id: "g2")
        model.setSidebarShowsAllGateways(false)
        XCTAssertEqual(model.chatBotRowItems().map(\.id), ["g2::musa", "g2::default"])

        model.bots.busy.insert("g2::musa")
        model.bots.unread.insert("g2::musa")
        let musaItem = try XCTUnwrap(model.chatBotRowItems().first { $0.id == "g2::musa" })
        XCTAssertTrue(musaItem.status.working)
        XCTAssertTrue(musaItem.status.unread)
        XCTAssertFalse(musaItem.status.needsYou)
        XCTAssertEqual(musaItem.status.ringKind, BotRingKind.none)
        XCTAssertEqual(musaItem.ringKind, BotRingKind.none)
        XCTAssertTrue(musaItem.isHot)
    }

    // MARK: - Helpers

    private func makeBot(
        gatewayId: String,
        name: String,
        pinned: Bool = false,
        hidden: Bool = false,
        custom: Bool = false,
        color: String? = nil,
        lastActive: Double? = nil,
        reachable: Bool = true
    ) -> RosterBot {
        // The shared sorter reads canonical-session activity, not the last-session preview.
        let canonical = lastActive.map { _ in "canonical-\(name)" }
        var profile = FakeGatewayClient.botProfile(name, hidden: hidden, pinned: pinned, lastActive: lastActive, canonical: canonical)
        var meta = profile.botMeta ?? BotMeta()
        meta.custom = custom
        meta.color = color
        profile.botMeta = meta
        return RosterBot(gatewayId: gatewayId, gatewayName: gatewayId.uppercased(), profile: profile, hermesHandleTaken: false, reachable: reachable)
    }

    private func connect(_ id: String, roster: [ProfileSummary]) async throws {
        fake.botRosters[id] = BotRoster(profiles: roster, botModeProtocol: true)
        try model.addGateway(GatewayConfig(
            id: id, name: id.uppercased(), endpoint: "wss://gw.example/api/ws", authToken: nil, operatorName: "ops", isActive: false,
            mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil, credentialKind: "session_token"
        ))
        await eventually("\(id) connected") { model.isConnected(id) }
        await eventually("bot roster for \(id)") { model.bots.rosters[id]?.value != nil }
    }

    private func eventually(_ what: String, timeout: TimeInterval = 2, check: () -> Bool) async {
        let deadline = Date().addingTimeInterval(timeout)
        while !check(), Date() < deadline {
            try? await Task.sleep(for: .milliseconds(20))
        }
        XCTAssertTrue(check(), "timed out waiting for \(what)")
    }
}
