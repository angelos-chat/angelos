import Foundation
import HermesCore
import XCTest
@testable import Angelos

@MainActor
final class GroupPhoneTests: XCTestCase {
    private var directory: URL!
    private var defaults: UserDefaults!
    private var suite: String!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!
    private let room = GroupRoomRef(gatewayId: "home", roomId: "r1")

    override func setUp() async throws {
        directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-group-phone-\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suite)
        fake = FakeGatewayClient()
        model = HermesAppModel(manager: try MultiGatewayManager(configDir: directory.path), client: fake, defaults: defaults)
        model.groupTasks.backstopInterval = 60
    }

    override func tearDown() async throws {
        model.closeGroupRoom()
        model.shutdown()
        defaults.removePersistentDomain(forName: suite)
        try? FileManager.default.removeItem(at: directory)
    }

    private func eventually(_ condition: () -> Bool) async {
        for _ in 0..<400 {
            if condition() { return }
            try? await Task.sleep(for: .milliseconds(5))
        }
        XCTFail("Timed out. Calls: \(fake.calls)")
    }

    private func connect(_ id: String) async throws {
        try model.addGateway(GatewayConfig(
            id: id, name: id.capitalized, endpoint: "wss://example.test/api/ws", authToken: nil,
            operatorName: "ops", isActive: false, mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil,
            sshKeyPath: nil, sshRemotePort: nil, credentialKind: "session_token"
        ))
        await eventually {
            model.isConnected(id) && model.groups.rooms[id]?.value != nil && model.bots.rosters[id]?.value != nil
        }
    }

    private func setRoom(_ roomId: String, members: [GroupMember] = [FakeGatewayClient.groupMember("first")],
                         peers: [GroupPeerStatus] = []) {
        let value = FakeGatewayClient.groupRoom(roomId, members: members)
        fake.groupReads[roomId] = [GroupRoomRead(
            state: FakeGatewayClient.groupState(value, changeEvents: true, peers: peers), events: [], replaced: true
        )]
    }

    func testCreatingReturnsARouteForThePhoneAndKeepsUnjoinedPeers() async throws {
        fake.botRosters["home"] = BotRoster(profiles: [FakeGatewayClient.profile("first")], botModeProtocol: true)
        fake.botRosters["remote"] = BotRoster(profiles: [FakeGatewayClient.profile("second")], botModeProtocol: true)
        try await connect("home")
        try await connect("remote")
        let first = try XCTUnwrap(model.bot("home::first"))
        let second = try XCTUnwrap(model.bot("remote::second"))
        let members = [FakeGatewayClient.groupMember("first"), FakeGatewayClient.groupMember("second", peer: true)]
        fake.groupCreateOutcome = GroupCreateOutcome(
            room: FakeGatewayClient.groupRoom(room.roomId, name: "Review Team", members: members),
            unjoined: [GroupJoinProblem(memberId: "second", message: "Reconnect and retry.")]
        )
        setRoom(room.roomId, members: members, peers: [GroupPeerStatus(memberId: "second", status: "missing")])

        fake.groupListDelay = .milliseconds(150)
        let lists = fake.calls("groupRooms home").count
        let staleList = Task { await model.refreshGroupRooms(gatewayId: "home") }
        await eventually { fake.calls("groupRooms home").count > lists }
        let created = try await model.createGroupRoom(hostId: "home", name: "Review Team", bots: [first, second])
        await staleList.value
        XCTAssertEqual(created, room)
        XCTAssertNil(model.groups.open)
        XCTAssertTrue(fake.calls("groupRead").isEmpty)
        XCTAssertEqual(fake.calls("groupCreate"), ["groupCreate home Review Team home/first,remote/second"])
        XCTAssertTrue(model.groupScreen(room).detailsOpen)
        XCTAssertEqual(model.groupListings(matching: " review ").map(\.ref), [room])
        XCTAssertTrue(model.groupListings(matching: "other").isEmpty)

        await model.openGroupRoom(created)
        XCTAssertEqual(model.groupScreen(room).unjoined["second"], "Reconnect and retry.")
        await model.rejoinGroupPeer("second")
        XCTAssertEqual(fake.calls("groupRejoinPeer"), ["groupRejoinPeer second"])
        XCTAssertNil(model.groupScreen(room).unjoined["second"])
        model.setGroupDetails(false, for: room)
        XCTAssertFalse(model.groupScreen(room).detailsOpen)
    }

    func testCreatingValidatesTheHostAndPicksBeforeCallingTheGateway() async throws {
        var caps = FakeGatewayClient.groupCapabilities(seatsPeers: false)
        caps.seatableProfiles = ["first"]
        caps.methods = ["groups.attachment.upload"]
        fake.groupCaps["home"] = caps
        fake.groupCaps["remote"] = FakeGatewayClient.groupCapabilities(mode: .legacy)
        fake.botRosters["home"] = BotRoster(profiles: [FakeGatewayClient.profile("first")], botModeProtocol: true)
        fake.botRosters["remote"] = BotRoster(profiles: [FakeGatewayClient.profile("second")], botModeProtocol: true)
        try await connect("home")
        try await connect("remote")
        let first = try XCTUnwrap(model.bot("home::first"))
        let second = try XCTUnwrap(model.bot("remote::second"))

        for (host, bots) in [("remote", [first, second]), ("home", [first, second]), ("home", [first, first]), ("home", [first])] {
            do {
                _ = try await model.createGroupRoom(hostId: host, name: "", bots: bots)
                XCTFail("Created a room with an unavailable host or invalid picks")
            } catch {
                XCTAssertFalse(model.groups.createBusy)
            }
        }
        XCTAssertTrue(fake.calls("groupCreate").isEmpty)
        XCTAssertTrue(model.groupSupports("groups.attachment.upload", on: "home"))
        XCTAssertFalse(model.groupSupports("groups.attachment.download", on: "home"))
        XCTAssertTrue(model.groupSupports("groups.attachment.download", on: "remote"))
    }

    func testLeavingDuringTheInitialReadDoesNotRestartPolling() async throws {
        try await connect("home")
        setRoom(room.roomId)
        fake.groupReadDelay = .milliseconds(120)
        let open = Task { await model.openGroupRoom(room) }
        await eventually { !fake.calls("groupRead").isEmpty }
        model.closeGroupRoom(room)
        await open.value
        XCTAssertNil(model.groups.open)
        XCTAssertNil(model.groupTasks.poll)

        let other = GroupRoomRef(gatewayId: room.gatewayId, roomId: "r2")
        setRoom(other.roomId)
        fake.groupReadDelay = nil
        await model.openGroupRoom(other)
        model.closeGroupRoom(room)
        XCTAssertEqual(model.groups.open, other)
        XCTAssertNotNil(model.groupTasks.poll)
        model.showingChats([])
        model.select(nil)
        XCTAssertEqual(model.groups.open, other, "the phone's room follows its navigation destination")

        fake.groupReadDelay = .milliseconds(120)
        let reads = fake.calls("groupRead r1").count
        let lateRead = Task { await model.readGroupRoom(room) }
        await eventually { fake.calls("groupRead r1").count > reads }
        let error = await model.disbandGroup(room)
        XCTAssertNil(error)
        await lateRead.value
        XCTAssertNil(model.groups.screens[room])
        XCTAssertEqual(model.groups.open, other)
    }

    func testReopeningPreservesEditsToAHandedBackDraft() async throws {
        try await connect("home")
        setRoom(room.roomId)
        fake.groupPending[room.roomId] = GroupPendingSend(
            eventId: "message", text: "original", threadId: "thread", attachments: [], attempts: 1, handedBack: true
        )
        await model.openGroupRoom(room)
        XCTAssertEqual(model.groupScreen(room).draft, "original")
        model.setGroupDraft("edited")
        model.closeGroupRoom(room)
        await model.openGroupRoom(room)
        XCTAssertEqual(model.groupScreen(room).draft, "edited")
        XCTAssertNil(model.groupScreen(room).pending)
    }

    func testEditingAHandedBackSendMakesTheCoreForgetIt() async throws {
        try await connect("home")
        setRoom(room.roomId)
        fake.groupPending[room.roomId] = GroupPendingSend(
            eventId: "message", text: "original", threadId: "thread", attachments: [], attempts: 1, handedBack: true
        )
        await model.openGroupRoom(room)
        model.setGroupDraft("original")
        XCTAssertTrue(fake.calls("groupDropSendIfMatching").isEmpty, "unchanged words keep the handed-back send")
        model.setGroupDraft("edited")
        model.setGroupDraft("edited again")
        XCTAssertEqual(
            fake.calls("groupDropSendIfMatching"),
            ["groupDropSendIfMatching r1 message"],
            "dropped once with matching event id, on the first edit"
        )
    }

    func testRemovingAGatewayForgetsItsRooms() async throws {
        fake.groupRoomList["home"] = [FakeGatewayClient.groupRoom("r1", members: [FakeGatewayClient.groupMember("first")])]
        try await connect("home")
        await eventually { model.groups.rooms["home"]?.value?.isEmpty == false }
        try model.removeGateway(id: "home")
        XCTAssertEqual(fake.calls("groupForget "), ["groupForget r1"])
        XCTAssertEqual(fake.calls("groupForgetGateway "), ["groupForgetGateway home"])
    }

    func testRestoredSendKeepsItsThreadAndLocksReplyControls() async throws {
        try await connect("home")
        setRoom(room.roomId)
        fake.groupPending[room.roomId] = GroupPendingSend(
            eventId: "message", text: "original", threadId: "original-thread", attachments: [], attempts: 1, handedBack: false
        )
        await model.openGroupRoom(room)
        let message = FakeGatewayClient.groupEvent(seq: 1, text: "Hello", member: "first")
        model.replyInGroup(to: message)
        model.cancelGroupReply()
        XCTAssertNil(model.groupScreen(room).reply)
        await model.sendToGroup()
        XCTAssertEqual(fake.calls("groupSend"), ["groupSend r1 original thread=original-thread files=0"])
        model.setGroupDraft("@firstish")
        model.replyInGroup(to: message)
        XCTAssertEqual(model.groupScreen(room).draft, "@first @firstish")
        XCTAssertEqual(model.groupScreen(room).reply?.thread, "t")
        model.cancelGroupReply()
        XCTAssertNil(model.groupScreen(room).reply)
    }

    func testPreviewAndSaveUseTheGroupAttachmentAndSafeName() async throws {
        try await connect("home")
        setRoom(room.roomId)
        await model.openGroupRoom(room)
        let saver = FakeFileSaver()
        model.fileSaver = saver
        let attachment = GroupAttachment(attachmentId: "a1", kind: "file", name: "../note.txt", mime: "text/plain", size: 4)
        let event = FakeGatewayClient.groupEvent(seq: 1)

        let url = try await model.previewGroupAttachment(attachment, event: event, in: room, previewRoot: directory)
        defer { try? FileManager.default.removeItem(at: url.deletingLastPathComponent()) }
        XCTAssertEqual(url.lastPathComponent, ".._note.txt")
        XCTAssertTrue(url.pathComponents.contains(GroupPhoneRules.previewFolder))
        XCTAssertEqual(try Data(contentsOf: url), Data("file".utf8))
        await model.saveGroupAttachment(attachment, of: event)
        XCTAssertEqual(saver.saved.first?.name, url.lastPathComponent)
        XCTAssertEqual(saver.saved.first?.type, "text/plain")
        XCTAssertEqual(fake.calls("groupDownload"), ["groupDownload e1 a1", "groupDownload e1 a1"])
        XCTAssertEqual(GroupPhoneRules.fileName(".."), "file")
    }

    func testUnsavedRoomDetailsSurviveReadsAndClosingAndCanBeDiscarded() async throws {
        try await connect("home")
        var state = FakeGatewayClient.groupState(FakeGatewayClient.groupRoom(room.roomId))
        state.context = GroupContext(purpose: "p0", notes: "n0", routing: "everyone", leadMemberId: nil)
        fake.groupReads[room.roomId] = [GroupRoomRead(state: state, events: [], replaced: true)]
        await model.openGroupRoom(room)

        XCTAssertEqual(model.groupDetailsDraft(room).purpose, "p0")
        XCTAssertFalse(model.groupDetailsEdited(room))
        model.editGroupDetails(room) { $0.purpose = "typed" }
        XCTAssertTrue(model.groupDetailsEdited(room))
        model.setGroupDetails(false, for: room)
        await model.readGroupRoom(room)
        XCTAssertEqual(model.groupDetailsDraft(room).purpose, "typed", "an unsaved draft survives a read and closing")

        model.discardGroupDetails(room)
        XCTAssertFalse(model.groupDetailsEdited(room))
        XCTAssertEqual(model.groupDetailsDraft(room).purpose, "p0")

        // A read replaces the draft only while nothing is being edited.
        var fresh = FakeGatewayClient.groupState(FakeGatewayClient.groupRoom(room.roomId))
        fresh.context = GroupContext(purpose: "p1", notes: "n1", routing: "auto", leadMemberId: nil)
        fake.groupReads[room.roomId] = [GroupRoomRead(state: fresh, events: [], replaced: true)]
        await model.readGroupRoom(room)
        XCTAssertEqual(model.groupDetailsDraft(room).purpose, "p1")
        XCTAssertEqual(model.groupDetailsDraft(room).routing, .automatic)

        // Saving clears the edited mark.
        model.editGroupDetails(room) { $0.purpose = "saved-purpose" }
        let ok = await model.saveGroupContext(purpose: "saved-purpose", notes: "n1", routing: "auto", leadMemberId: nil)
        XCTAssertTrue(ok)
        XCTAssertFalse(model.groupDetailsEdited(room))
        XCTAssertEqual(fake.calls("groupSetContext"), ["groupSetContext r1 auto -"])

        // An edit that lands while the save is on the wire keeps the draft marked.
        fake.groupReadDelay = .milliseconds(80)
        model.editGroupDetails(room) { $0.purpose = "mid-save" }
        let saving = Task { await model.saveGroupContext(purpose: "mid-save", notes: "n1", routing: "auto", leadMemberId: nil) }
        await eventually { fake.calls("groupSetContext").count == 2 }
        model.editGroupDetails(room) { $0.notes = "changed while saving" }
        _ = await saving.value
        XCTAssertTrue(model.groupDetailsEdited(room), "an edit while saving keeps the draft marked")
        fake.groupReadDelay = nil
    }

    func testRoomReadsSerialisePerRoom() async throws {
        try await connect("home")
        setRoom(room.roomId)
        await model.openGroupRoom(room)
        fake.groupReadDelay = .milliseconds(120)
        let reads = fake.calls("groupRead r1").count
        let first = Task { await model.readGroupRoom(room) }
        await eventually { fake.calls("groupRead r1").count == reads + 1 }
        let second = Task { await model.readGroupRoom(room) }
        try? await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(fake.calls("groupRead r1").count, reads + 1, "the second read waits for the first")
        await first.value
        await second.value
        XCTAssertEqual(fake.calls("groupRead r1").count, reads + 2)
        fake.groupReadDelay = nil
    }

    func testTheScreenCoverAndNewGroupSheetCountAsOpenSheetsAndYieldToAnSshPrompt() async throws {
        try await connect("home")
        let key = BotScreenKey(gatewayId: "home", profile: "first")
        XCTAssertFalse(model.hasOpenSheet)
        model.groups.screenCover = key
        XCTAssertTrue(model.hasOpenSheet, "the Screen cover counts as an open sheet")
        model.groups.screenCover = nil
        model.groups.creating = true
        XCTAssertTrue(model.hasOpenSheet, "the New Group sheet counts as an open sheet")
        model.groups.creating = false
        XCTAssertFalse(model.hasOpenSheet)

        // An SSH question presents on top of the visible Bot Screen cover (not at root),
        // without needing to dismiss the cover first.
        model.windowActivated("main")
        model.openScreenCover(key)
        let cover = try XCTUnwrap(model.presentedScreenCover())
        model.screenCoverDidAppear(cover)
        XCTAssertTrue(model.groups.screenCoverVisible)
        var box = GatewayConfig(
            id: "box", name: "Box", endpoint: "", authToken: nil, operatorName: "ops", isActive: false,
            mode: "ssh", sshHost: "gpu-box", sshUser: "me", sshPort: 2222, sshKeyPath: nil,
            sshRemotePort: nil, credentialKind: "session_token"
        )
        box.sshKeyId = "key-1"
        fake.sshOutcomes = [.passphraseRequired(keyId: "key-1")]
        try model.addGateway(box)
        await eventually { model.sshPrompts["box"] != nil }
        XCTAssertEqual(model.sshPrompts["box"], .passphraseRequired(keyId: "key-1", incorrect: false))
        XCTAssertEqual(model.groups.screenCover, key, "cover stays open while SSH prompt presents on top of it")
        XCTAssertEqual(model.activeModal(onCover: true), .sshPassphrase(gatewayId: "box"))
        XCTAssertNil(model.activeModal(onCover: false), "root sheet stays inactive while cover is visible")
        if let active = model.activeModal(onCover: true) { model.modalDidAppear(active) }
        model.cancelSshPrompt(gatewayId: "box")
        model.modalDidDismiss()

        // A notice or banner opening a chat brings it forward over the cover, dismissing the cover.
        model.chatToShow = UUID()
        XCTAssertNil(model.groups.screenCover, "the cover gives way to a chat a notice opened")
        model.screenCoverDidDismiss()
        model.chatToShow = nil
    }

    func testGroupPreviewFolderIsSwept() async {
        let root = directory.appendingPathComponent(GroupPhoneRules.previewFolder, isDirectory: true)
        let stale = root.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try? FileManager.default.createDirectory(at: stale, withIntermediateDirectories: true)
        XCTAssertTrue(FileManager.default.fileExists(atPath: stale.path))
        GroupPhoneRules.sweepGroupPreviews(in: directory)
        XCTAssertFalse(FileManager.default.fileExists(atPath: root.path))
    }

    func testRoomPresentationUsesCorePausesAndRouting() async {
        var screen = GroupRoomScreen()
        let member = FakeGatewayClient.groupMember("first")
        screen.state = FakeGatewayClient.groupState(FakeGatewayClient.groupRoom(room.roomId, members: [member]))
        let message = FakeGatewayClient.groupEvent(seq: 1, text: "Hi", member: "first", discussion: "discussion")
        let paused = FakeGatewayClient.groupEvent(seq: 2, kind: "room.activity", role: .paused, discussion: "discussion")
        screen.events = [message, paused]
        XCTAssertEqual(GroupPhoneRules.author(of: message, in: screen), "First")
        XCTAssertEqual(GroupPhoneRules.pauses(in: screen)[2], GroupPause(seq: 2, count: 1, actionable: true))
        var stop = FakeGatewayClient.groupEvent(seq: 3, kind: "room.stop_requested", text: "", member: nil, role: .notice)
        stop.actorKind = "user"
        stop.actorId = "desktop"
        screen.events.append(stop)
        XCTAssertEqual(GroupPhoneRules.pauses(in: screen)[2]?.actionable, false)
        XCTAssertEqual(GroupPhoneRules.notice(for: stop, in: screen), "Stop requested")
        let failed = FakeGatewayClient.groupEvent(seq: 4, kind: "turn.failed", text: "", member: "first", role: .notice)
        XCTAssertEqual(GroupPhoneRules.notice(for: failed, in: screen), "First · Turn failed")
        XCTAssertEqual(GroupPhoneRules.peerStatus("ready"), "Joined")
        XCTAssertEqual(GroupPhoneRules.peerStatus("needs_reauthorization"), "Access ended")
        XCTAssertEqual(GroupPhoneRules.peerStatus("unavailable"), "Not answering")
        XCTAssertEqual(GroupPhoneRules.peerStatus("missing"), "Not joined")
        XCTAssertEqual(GroupRouting(nil).method, "everyone")
        XCTAssertEqual(GroupRouting(GroupContext(purpose: "", notes: "", routing: "auto", leadMemberId: nil)).method, "auto")
        let route = GroupRouting(GroupContext(purpose: "", notes: "", routing: "lead", leadMemberId: member.memberId))
        XCTAssertEqual(route.method, "lead")
        XCTAssertEqual(route.leadMemberId, member.memberId)
        XCTAssertNil(GroupPhoneRules.contextError(purpose: "", notes: String(repeating: "é", count: 2048), routing: route, members: [member]))
        XCTAssertNotNil(GroupPhoneRules.contextError(purpose: "", notes: String(repeating: "é", count: 2049), routing: route, members: [member]))
        XCTAssertNotNil(GroupPhoneRules.contextError(purpose: String(repeating: "x", count: 501), notes: "", routing: route, members: [member]))
        XCTAssertNotNil(GroupPhoneRules.contextError(purpose: "", notes: "", routing: route, members: []))
    }

    func testRelaySwitchOrdersChangesAndReadsTheCoreStatus() async {
        await model.start()
        XCTAssertFalse(model.groups.relayEnabled)
        model.setBotRelayEnabled(true)
        model.setBotRelayEnabled(false)
        model.setBotRelayEnabled(true)
        await model.groupTasks.relayChange?.value
        XCTAssertEqual(fake.calls("setBotRelay"), ["setBotRelay true", "setBotRelay false", "setBotRelay true"])
        XCTAssertEqual(model.groups.relayStatus?.enabled, true)
        XCTAssertTrue(defaults.bool(forKey: HermesAppModel.botRelayDefaultsKey))
        let status = BotRelayStatus(enabled: true, routes: 1, gateways: 2, delivered: 3, waiting: 4, lastError: nil)
        XCTAssertEqual(GroupPhoneRules.relayStatusLine(status), "Watching 1 outbox on 2 gateways · 3 delivered · 4 waiting")
        model.setBotRelayEnabled(false)
        await model.groupTasks.relayChange?.value
        XCTAssertEqual(model.groups.relayStatus?.enabled, false)
        XCTAssertFalse(defaults.bool(forKey: HermesAppModel.botRelayDefaultsKey))
    }

    func testBotScreenClosesAnOvertakenAttachAndSharesTheCurrentStream() async throws {
        try await connect("home")
        let key = BotScreenKey(gatewayId: "home", profile: "first")
        fake.screenStatuses["home/first"] = FakeGatewayClient.displayStatus()
        fake.screenOpenDelay = .milliseconds(200)
        model.screenWindowOpened(key)
        await eventually { fake.screens.count == 1 }
        model.screenWindowClosed(key)
        fake.screenOpenDelay = nil
        model.screenWindowOpened(key)
        await eventually { fake.screens.count == 2 }
        let current = fake.screens[1].handle
        model.screenWindowOpened(key)
        model.screenWindowClosed(key)
        XCTAssertEqual(current.closes, 0)
        await eventually { fake.screens[0].handle.closes == 1 }
        XCTAssertEqual(current.closes, 0)
        XCTAssertEqual(fake.calls("openBotScreen").count, 2)
        await model.startScreen(key)
        XCTAssertTrue(fake.calls("displayStart").isEmpty)
        model.screenWindowClosed(key)
        XCTAssertEqual(current.closes, 1)
        XCTAssertNil(model.screens[key])
    }

    func testSafeFileNameBoundedFileReaderAndPreviewSweep() async throws {
        XCTAssertEqual(SafeFileName.sanitize("a/b\\c:d\u{0000}\n\u{202E}txt.pdf"), "a_b_c_dtxt.pdf")
        XCTAssertEqual(SafeFileName.sanitize("."), "file")
        XCTAssertEqual(SafeFileName.sanitize(".."), "file")
        XCTAssertEqual(SafeFileName.sanitize("   "), "file")
        XCTAssertEqual(SafeFileName.sanitize("../note.txt"), ".._note.txt")
        let longName = String(repeating: "a", count: 300) + ".pdf"
        let clamped = SafeFileName.sanitize(longName)
        XCTAssertLessThanOrEqual(clamped.utf8.count, SafeFileName.maxUtf8Bytes)
        XCTAssertTrue(clamped.hasSuffix(".pdf"))

        let tempBase = directory.appendingPathComponent("bounded-test", isDirectory: true)
        try FileManager.default.createDirectory(at: tempBase, withIntermediateDirectories: true)
        let okFile = tempBase.appendingPathComponent("ok.bin")
        let bigFile = tempBase.appendingPathComponent("big.bin")
        try Data(repeating: 1, count: 64).write(to: okFile)
        try Data(repeating: 2, count: 65).write(to: bigFile)
        XCTAssertEqual(try BoundedFileReader.read(url: okFile, maxBytes: 64).count, 64)
        XCTAssertThrowsError(try BoundedFileReader.read(url: bigFile, maxBytes: 64))

        // Sweep removes Hermes Files / Downloads / Exports inside the given root.
        for name in ["Hermes Files", "Hermes Downloads", "Hermes Exports"] {
            let folder = tempBase.appendingPathComponent(name, isDirectory: true)
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            try Data("x".utf8).write(to: folder.appendingPathComponent("temp.bin"))
        }
        HermesAppModel.sweepMessageFilePreviews(in: tempBase)
        for name in ["Hermes Files", "Hermes Downloads", "Hermes Exports"] {
            XCTAssertFalse(FileManager.default.fileExists(atPath: tempBase.appendingPathComponent(name).path))
        }
    }
}
