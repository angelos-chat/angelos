import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// Batch 7: group chats the gateway runs, through the recording client double. The core's own
/// behaviour (cursors, the send journal, Stop ids, peers) is tested in `core/tests/groups.rs`.
@MainActor
final class Batch7GroupTests: XCTestCase {
    private var configDir: URL!
    private var defaults: UserDefaults!
    private var suite: String!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-batch7-tests-\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suite)
        fake = FakeGatewayClient()
        model = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.path), client: fake, defaults: defaults)
        model.groupTasks.pollInterval = 0.05
        model.groupTasks.backstopInterval = 60
    }

    override func tearDown() async throws {
        model.closeGroupRoom()
        model.shutdown()
        defaults.removePersistentDomain(forName: suite)
        try? FileManager.default.removeItem(at: configDir)
    }

    private func eventually(_ what: String, _ condition: () -> Bool) async {
        for _ in 0..<400 {
            if condition() { return }
            try? await Task.sleep(for: .milliseconds(5))
        }
        XCTFail("timed out waiting for \(what); calls: \(fake.calls)")
    }

    private func connect(_ id: String) async throws {
        try model.addGateway(GatewayConfig(
            id: id, name: id.uppercased(), endpoint: "wss://gw.example/api/ws", authToken: nil, operatorName: "ops", isActive: false,
            mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil, credentialKind: "session_token"
        ))
        await eventually("\(id) connected") { model.isConnected(id) }
        await eventually("\(id) rooms") { model.groups.rooms[id]?.value != nil }
    }

    private let ref = GroupRoomRef(gatewayId: "g1", roomId: "r1")

    private func read(_ events: [GroupEvent], replaced: Bool = false, working: Bool = false, changeEvents: Bool = false, actions: [GroupPendingAction] = []) -> GroupRoomRead {
        GroupRoomRead(state: FakeGatewayClient.groupState(FakeGatewayClient.groupRoom("r1"), working: working, changeEvents: changeEvents, actions: actions),
                      events: events, replaced: replaced)
    }

    /// A connected gateway's rooms are listed; opening one reads it from the start and keeps
    /// polling (a gateway without pushes polls every 2 s); a later read appends.
    func testOpeningARoomReadsItFreshThenAppends() async throws {
        fake.groupRoomList["g1"] = [FakeGatewayClient.groupRoom("r1")]
        fake.groupReads["r1"] = [read([FakeGatewayClient.groupEvent(seq: 1)], replaced: true), read([FakeGatewayClient.groupEvent(seq: 2)])]
        try await connect("g1")
        XCTAssertEqual(model.groupListings.map(\.room.name), ["Team"])

        await model.openGroupRoom(ref)
        XCTAssertEqual(fake.calls("groupRead").first, "groupRead r1 fresh=true")
        await eventually("the poll's read") { model.groupScreen(ref).events.count == 2 }
        XCTAssertEqual(model.groupScreen(ref).events.map(\.seq), [1, 2])
    }

    /// `groups.changed` naming the open room re-reads it; one naming another room does not, and a
    /// copy of a broadcast already seen is skipped.
    func testGroupsChangedReReadsTheOpenRoomOnce() async throws {
        fake.groupRoomList["g1"] = [FakeGatewayClient.groupRoom("r1")]
        fake.groupReads["r1"] = [read([], replaced: true, changeEvents: true)]
        try await connect("g1")
        await model.openGroupRoom(ref)
        let before = fake.calls("groupRead").count

        model.apply(.gateway(gatewayId: "g1", type: "groups.changed", payloadJson: #"{"room_ids":["other"],"broadcast_id":"b1"}"#))
        try? await Task.sleep(for: .milliseconds(80))
        XCTAssertEqual(fake.calls("groupRead").count, before, "another room moved")

        model.apply(.gateway(gatewayId: "g1", type: "groups.changed", payloadJson: #"{"room_ids":["r1"],"broadcast_id":"b2"}"#))
        await eventually("the re-read") { fake.calls("groupRead").count == before + 1 }
        model.apply(.gateway(gatewayId: "g1", type: "groups.changed", payloadJson: #"{"room_ids":["r1"],"broadcast_id":"b2"}"#))
        try? await Task.sleep(for: .milliseconds(80))
        XCTAssertEqual(fake.calls("groupRead").count, before + 1, "a copy of the same broadcast")

        model.apply(.gateway(gatewayId: "g1", type: "groups.changed", payloadJson: #"{"broadcast_id":"b3"}"#))
        await eventually("a process-wide change") { fake.calls("groupRead").count == before + 2 }
    }

    /// Sent clears the composer; handed back returns the words with the reason; kept locks the
    /// composer with Retry, which resends exactly that.
    func testSendOutcomesShapeTheComposer() async throws {
        fake.groupRoomList["g1"] = [FakeGatewayClient.groupRoom("r1")]
        fake.groupReads["r1"] = [read([], replaced: true)]
        try await connect("g1")
        await model.openGroupRoom(ref)

        model.setGroupDraft("hello team")
        await model.sendToGroup()
        XCTAssertEqual(model.groupScreen(ref).draft, "")
        XCTAssertEqual(fake.calls("groupSend").last, "groupSend r1 hello team thread=- files=0")

        let pending = GroupPendingSend(eventId: "e1", text: "maybe", threadId: "e1", attachments: [], attempts: 1, handedBack: false)
        fake.groupSendOutcomes = [.kept(message: "may already have been sent", pending: pending)]
        model.setGroupDraft("maybe")
        await model.sendToGroup()
        XCTAssertEqual(model.groupScreen(ref).pending?.eventId, "e1")
        XCTAssertTrue(model.groupScreen(ref).composerLocked)
        model.setGroupDraft("typed meanwhile")
        XCTAssertEqual(model.groupScreen(ref).draft, "maybe", "the composer is locked while a send is unconfirmed")

        var back = pending
        back.handedBack = true
        back.text = "too long"
        fake.groupSendOutcomes = [.handedBack(message: "The gateway refused this message. Edit it and send again.", pending: back)]
        await model.sendToGroup()
        XCTAssertNil(model.groupScreen(ref).pending)
        XCTAssertEqual(model.groupScreen(ref).draft, "too long")
        XCTAssertEqual(model.groupScreen(ref).sendHint, "The gateway refused this message. Edit it and send again.")
    }

    /// A kept send is restored on open and needs an explicit Retry.
    func testAnUnconfirmedSendIsRestoredOnOpen() async throws {
        fake.groupRoomList["g1"] = [FakeGatewayClient.groupRoom("r1")]
        fake.groupReads["r1"] = [read([], replaced: true)]
        fake.groupPending["r1"] = GroupPendingSend(eventId: "e9", text: "kept", threadId: "e9", attachments: [], attempts: 2, handedBack: false)
        try await connect("g1")
        await model.openGroupRoom(ref)
        let screen = model.groupScreen(ref)
        XCTAssertEqual(screen.draft, "kept")
        XCTAssertEqual(screen.pending?.eventId, "e9")
        XCTAssertTrue(screen.restoredPending)
        XCTAssertTrue(fake.calls("groupSend").isEmpty, "never sent by itself")
    }

    /// Stop pressed while a send is on the wire stops again, with a fresh id, once the send settles.
    func testStopCoversASendInFlight() async throws {
        fake.groupRoomList["g1"] = [FakeGatewayClient.groupRoom("r1")]
        fake.groupReads["r1"] = [read([], replaced: true, working: true)]
        fake.groupSendDelay = .milliseconds(150)
        try await connect("g1")
        await model.openGroupRoom(ref)
        model.setGroupDraft("go")
        let send = Task { await model.sendToGroup() }
        await eventually("the send leaves") { !fake.calls("groupSend").isEmpty }
        await model.stopGroup()
        await send.value
        XCTAssertEqual(fake.calls("groupStop"), ["groupStop r1 fresh=false", "groupStop r1 fresh=true"])
    }

    /// Selecting a tab takes the main area back and stops the room's poll.
    func testSelectingATabClosesTheRoom() async throws {
        fake.groupRoomList["g1"] = [FakeGatewayClient.groupRoom("r1")]
        fake.groupReads["r1"] = [read([], replaced: true)]
        try await connect("g1")
        await model.openGroupRoom(ref)
        XCTAssertEqual(model.groups.open, ref)
        model.select(nil)
        XCTAssertNil(model.groups.open)
        let reads = fake.calls("groupRead").count
        try? await Task.sleep(for: .milliseconds(150))
        XCTAssertEqual(fake.calls("groupRead").count, reads, "no poll after closing")
    }

    /// Create sends the picks (a peer from another gateway too), opens the room and shows who has
    /// not joined.
    func testCreateOpensTheRoomAndNamesUnjoinedPeers() async throws {
        fake.botRosters["g1"] = BotRoster(profiles: [FakeGatewayClient.profile("ada"), FakeGatewayClient.profile("linus")], botModeProtocol: true)
        fake.botRosters["g2"] = BotRoster(profiles: [FakeGatewayClient.profile("grace")], botModeProtocol: true)
        fake.groupReads["new-room"] = [read([], replaced: true)]
        fake.groupCreateOutcome = GroupCreateOutcome(
            room: FakeGatewayClient.groupRoom("new-room", name: "Ada, Grace", members: [FakeGatewayClient.groupMember("ada"), FakeGatewayClient.groupMember("grace", peer: true)]),
            unjoined: [GroupJoinProblem(memberId: "grace", message: "Grace has not joined: connect to the computer it runs on, then choose Retry.")]
        )
        try await connect("g1")
        try await connect("g2")
        await eventually("rosters") { model.bots.rosters["g1"]?.value != nil && model.bots.rosters["g2"]?.value != nil }
        let picks = try [XCTUnwrap(model.bot("g1::ada")), XCTUnwrap(model.bot("g2::grace"))]
        XCTAssertTrue(model.groupCandidates(hostId: "g1").contains { $0.id == "g2::grace" }, "a host that seats peers offers other gateways' bots")

        let error = await model.createGroup(hostId: "g1", name: "", bots: picks)
        XCTAssertNil(error)
        XCTAssertEqual(fake.calls("groupCreate").last, "groupCreate g1 Ada, Grace g1/ada,g2/grace")
        let opened = GroupRoomRef(gatewayId: "g1", roomId: "new-room")
        XCTAssertEqual(model.groups.open, opened)
        XCTAssertTrue(model.groupScreen(opened).detailsOpen)
        XCTAssertNotNil(model.groupScreen(opened).unjoined["grace"])

        fake.groupCaps["g1"] = FakeGatewayClient.groupCapabilities(seatsPeers: false)
        await model.refreshGroupRooms(gatewayId: "g1")
        XCTAssertFalse(model.groupCandidates(hostId: "g1").contains { $0.id == "g2::grace" })
    }

    /// Disband closes the room and takes it off the list; a refusal keeps both and says why.
    func testDisbandClosesAndForgets() async throws {
        fake.groupRoomList["g1"] = [FakeGatewayClient.groupRoom("r1")]
        fake.groupReads["r1"] = [read([], replaced: true)]
        try await connect("g1")
        await model.openGroupRoom(ref)
        fake.fail["groupDisband"] = .Unavailable(message: "The group chat has been kept. Try again.")
        let refused = await model.disbandGroup(ref)
        XCTAssertEqual(refused, "The group chat has been kept. Try again.")
        XCTAssertEqual(model.groups.open, ref)

        fake.fail["groupDisband"] = nil
        fake.groupRoomList["g1"] = []
        let ended = await model.disbandGroup(ref)
        XCTAssertNil(ended)
        XCTAssertNil(model.groups.open)
        XCTAssertTrue(model.groupListings.isEmpty)
    }

    /// Approvals and Continue go to the core with what the card shows.
    func testPendingActionsAndContinue() async throws {
        let approval = GroupPendingAction(kind: "approval", memberId: "ada", taskId: "t1", executionGeneration: 2, requestId: "q1",
                                          command: "ls", description: nil, choices: ["once", "deny"], reviewable: true)
        fake.groupRoomList["g1"] = [FakeGatewayClient.groupRoom("r1")]
        fake.groupReads["r1"] = [read([], replaced: true, actions: [approval])]
        try await connect("g1")
        await model.openGroupRoom(ref)
        await model.actOnGroup(approval, choice: "once")
        await model.continueGroup(discussionEventId: "d1")
        XCTAssertEqual(fake.calls("groupAct"), ["groupAct approval t1 once"])
        XCTAssertEqual(fake.calls("groupContinue"), ["groupContinue d1"])
    }

    /// The relay is off by default; the switch is stored and applied at the next launch.
    func testTheRelaySwitchIsStoredAndOffByDefault() async throws {
        await model.start()
        XCTAssertFalse(model.groups.relayEnabled)
        XCTAssertTrue(fake.calls("setBotRelay").isEmpty, "nothing is switched on at launch")
        model.setBotRelayEnabled(true)
        await eventually("the core told") { fake.calls("setBotRelay") == ["setBotRelay true"] }
        let next = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.path), client: fake, defaults: defaults)
        await next.start()
        XCTAssertTrue(next.groups.relayEnabled)
        XCTAssertEqual(fake.calls("setBotRelay").last, "setBotRelay true")
        next.shutdown()
    }
}
