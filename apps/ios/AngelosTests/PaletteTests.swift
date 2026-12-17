import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// I6 (`HermesAppModel+Palette.swift`): the phone's command palette and gateway switcher, the
/// hardware-keyboard shortcuts, and the slash actions that open the palette or make a chat. A chat a
/// row makes or opens is left in `chatToShow` for the navigation to push.
@MainActor
final class PaletteTests: XCTestCase {
    private var configDir: URL!
    private var suite: String!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-palette-tests-\(UUID().uuidString)"
        fake = FakeGatewayClient()
        model = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.path), client: fake,
                               defaults: UserDefaults(suiteName: suite)!)
    }

    override func tearDown() async throws {
        model.shutdown()
        UserDefaults(suiteName: suite)?.removePersistentDomain(forName: suite)
        try? FileManager.default.removeItem(at: configDir)
    }

    // MARK: - Rows

    /// The Mac's rows (`testPaletteOffersSessionsGatewaysAndActions`), less what the phone has no
    /// screen for, in the phone's words.
    func testThePhoneOffersTheRowsItHasAScreenForInItsOwnWords() async throws {
        fake.sidebarRows["g1"] = [ProfileSessions(profile: FakeGatewayClient.profile("default"),
                                                  sessions: [FakeGatewayClient.summary("s1", title: "S1")], error: nil)]
        try await connect("g1")
        try await connect("g2")
        let s1 = try await open("s1")
        let s2 = try await open("s2")
        model.showingChats([s1, s2], onScreen: s1)

        let all = model.paletteItems().map(\.id)
        let phone = model.phonePaletteItems()
        let ids = phone.map(\.id)
        for id in ["split", "capabilities",
                   "commandCenter", "quickEntry", "hud"] {
            XCTAssertTrue(all.contains(id), "the model still offers \(id)")
            XCTAssertFalse(ids.contains(id), "the phone has no screen for \(id) yet")
        }
        // The Settings panes' rows are offered now that Settings routes each to its pane (review P3).
        for id in ["new", "switch", "focus-g2", "reconnect-g1", "reconnect-g2", "open-g1-s1", "rename", "branch",
                   "compress", "undo", "archive", "delete", "new-project", "settings", "hermes-bots.new-agent",
                   "settings.profiles", "settings.cronManage", "settings.memory", "settings.delegation",
                   "settings.messaging", "settings.webhooks", "settings.vault", "settings.billing"] {
            XCTAssertTrue(ids.contains(id), "the phone offers \(id)")
        }
        XCTAssertFalse(ids.contains("focus-g1"), "g1 is focused already")
        XCTAssertEqual(phone.first { $0.id == "new" }?.title, "New Chat")
        XCTAssertEqual(phone.first { $0.id == "delete" }?.title, "Delete Chat…")
        XCTAssertEqual(phone.first { $0.id == "delete" }?.subtitle, "“S1”")
        XCTAssertEqual(phone.last?.action, .openSettings)
        XCTAssertEqual(PaletteItem.filter(phone, query: "s1 G1 default").map(\.id), ["open-g1-s1"])
    }

    func testWithNoGatewayThereIsNoNewChatAndNoSwitcher() async {
        let ids = model.phonePaletteItems().map(\.id)
        XCTAssertFalse(ids.contains("new"), "a new chat would have nowhere to go")
        XCTAssertTrue(ids.contains("switch"), "Switch Gateway… still leads to Manage Gateways…")
        XCTAssertFalse(model.canRunShortcut(.newChat))
        XCTAssertNil(model.runShortcut(.newChat))
        XCTAssertTrue(model.tabs.isEmpty)
        XCTAssertFalse(model.canRunShortcut(.gatewaySwitcher))
        model.presentGatewaySwitcher()
        XCTAssertFalse(model.isGatewaySwitcherPresented)
        XCTAssertTrue(model.canRunShortcut(.commandPalette))
    }

    func testRowsThatMakeOrOpenAChatLeaveItForTheNavigation() async throws {
        try await connect("g1")
        model.showingChats([])
        model.presentCommandPalette()
        XCTAssertTrue(model.isCommandPalettePresented)

        XCTAssertNil(model.runPaletteItem(.openSession(ref("s1"), profile: "default", title: "S1")))
        XCTAssertFalse(model.isCommandPalettePresented, "a row closes the palette")
        let opened = try XCTUnwrap(model.chatToShow, "the navigation is asked to push the chat")
        XCTAssertEqual(model.tab(opened)?.ref, ref("s1"))

        model.chatToShow = nil
        model.runPaletteItem(.newSession(gatewayId: nil))
        let fresh = try XCTUnwrap(model.chatToShow)
        XCTAssertEqual(model.tab(fresh)?.gatewayId, "g1", "on the focused gateway")
        XCTAssertNil(model.tab(fresh)?.sessionId, "a draft until its first message")
        XCTAssertEqual(model.composerFocusRequest, fresh)

        model.chatToShow = nil
        model.runShortcut(.newChat)
        let another = try XCTUnwrap(model.chatToShow, "⌘N too")
        XCTAssertNotEqual(another, fresh)
    }

    func testACommandGoesToTheChatOnScreenOrStartsOne() async throws {
        try await connect("g1")
        model.showingChats([])
        model.runPaletteItem(.insertCommand("/usage"))
        let started = try XCTUnwrap(model.chatToShow, "a list has no message box: the command starts a chat")
        XCTAssertEqual(model.tab(started)?.gatewayId, "g1")
        XCTAssertEqual(model.draft(for: started), "/usage ")

        let s1 = try await open("s1")
        model.showingChats([started, s1], onScreen: s1)
        model.chatToShow = nil
        let count = model.tabs.count
        model.runPaletteItem(.insertCommand("/status"))
        XCTAssertEqual(model.draft(for: s1), "/status ", "in a chat it goes in that chat's message box")
        XCTAssertEqual(model.tabs.count, count)
        XCTAssertNil(model.chatToShow)
    }

    /// `testDestructiveActionsWaitForConfirmation` and `testReturnConfirmsOnlyNonDestructiveActions`,
    /// through the phone's rows.
    func testSessionActionsActOnTheChatOnScreenAndDestructiveOnesAsk() async throws {
        try await connect("g1")
        let s1 = try await open("s1")
        model.showingChats([s1], onScreen: s1)
        model.presentCommandPalette()
        model.runPaletteItem(.deleteSession)
        XCTAssertFalse(model.isCommandPalettePresented)
        let asked = try XCTUnwrap(model.pendingConfirmation)
        XCTAssertTrue(asked.isDestructive)
        XCTAssertFalse(asked.returnConfirms, "Return never confirms a delete")
        XCTAssertEqual(asked.heading, "Delete “S1”?")
        XCTAssertTrue(fake.calls("deleteSession").isEmpty, "nothing is deleted before the owner confirms")
        model.pendingConfirmation = nil
        model.runPaletteItem(.undoTurn)
        XCTAssertEqual(model.pendingConfirmation?.returnConfirms, false)
        XCTAssertTrue(fake.calls("undoTurns").isEmpty)
        model.pendingConfirmation = nil

        model.runPaletteItem(.branchSession)
        await eventually("the branch shown") { self.model.chatToShow.flatMap { self.model.tab($0)?.ref } == self.ref("branch-1") }
        XCTAssertEqual(fake.calls("branchSession"), ["branchSession s1 through=-"])
    }

    func testSettingsComesBackForTheNavigationToShow() async throws {
        try await connect("g1")
        XCTAssertEqual(model.runPaletteItem(.openSettings), .showSettings)
        model.presentGatewaySwitcher()
        XCTAssertEqual(model.runShortcut(.settings), .showSettings, "⌘, and Manage Gateways…")
        XCTAssertFalse(model.isGatewaySwitcherPresented)
    }

    /// A Settings pane's palette row brings the Settings tab forward and leaves the pane in
    /// `settings.paneDeepLink` for the list to push (review P3).
    func testASettingsPaneRowRoutesToItsPane() async throws {
        try await connect("g1")
        XCTAssertTrue(HermesAppModel.phoneOffers(.openSettingsPane(.vault)))
        XCTAssertEqual(model.runPaletteItem(.openSettingsPane(.vault)), .showSettings)
        XCTAssertEqual(model.settings.selectedPane, .vault)
        XCTAssertEqual(model.settings.paneDeepLink, .vault)
        // The destination clears the deep link as it closes.
        model.settings.paneDeepLink = nil
        XCTAssertNil(model.settings.paneDeepLink)
    }

    // MARK: - Gateway switcher

    func testTheSwitcherFindsAndFocusesAGateway() async throws {
        try await connect("g1")
        try await connect("g2", operatorName: "night shift")
        model.runShortcut(.gatewaySwitcher)
        XCTAssertTrue(model.isGatewaySwitcherPresented)
        XCTAssertEqual(model.switcherGateways(matching: "").map(\.id), ["g1", "g2"])
        XCTAssertEqual(model.switcherGateways(matching: " G2 ").map(\.id), ["g2"], "by name")
        XCTAssertEqual(model.switcherGateways(matching: "night").map(\.id), ["g2"], "by operator")
        XCTAssertEqual(model.switcherGateways(matching: "wss://gw").count, 2, "by address")
        XCTAssertTrue(model.switcherGateways(matching: "nowhere").isEmpty)
        XCTAssertEqual(HermesAppModel.ConnectionState.connected.shortLabel, "Connected")
        XCTAssertEqual(HermesAppModel.ConnectionState.reconnecting(attempt: 2, message: "dropped").shortLabel, "Reconnecting…")
        XCTAssertEqual(HermesAppModel.ConnectionState.failed(message: "refused").shortLabel, "Failed")

        model.focusGateway("g2")
        XCTAssertEqual(model.activeGateway?.id, "g2")
        XCTAssertFalse(model.isGatewaySwitcherPresented)
        XCTAssertEqual(model.lastNotice, "Focused “G2”. New chats start there.")
        model.runShortcut(.newChat)
        XCTAssertEqual(model.chatToShow.flatMap { model.tab($0) }?.gatewayId, "g2", "new chats go there")

        model.lastNotice = nil
        model.focusGateway("g2")
        XCTAssertNil(model.lastNotice, "focusing the focused gateway says nothing")
        XCTAssertTrue(fake.calls("closeSession").isEmpty)
    }

    /// The Mac's row reconnects quietly, as a redial in the background does; the phone's was
    /// chosen on screen, so an SSH gateway may ask its questions.
    func testAReconnectFromThePaletteMayAskTheSSHQuestions() async throws {
        var box = GatewayConfig(
            id: "box", name: "Box", endpoint: "", authToken: nil, operatorName: "ops", isActive: true,
            mode: "ssh", sshHost: "gpu-box", sshUser: "me", sshPort: 2222, sshKeyPath: nil, sshRemotePort: nil,
            credentialKind: "session_token"
        )
        box.sshKeyId = "key-1"
        try model.addGateway(box)
        await eventually("connected") { self.model.isConnected("box") }
        let unknown = SshConnectOutcome.hostKeyUnknown(algorithm: "ssh-ed25519", fingerprintSha256: "SHA256:abc")

        fake.sshOutcomes = [unknown]
        model.perform(.reconnect("box"))
        await eventually("the quiet redial failed") {
            if case .failed = self.model.state(for: "box") { true } else { false }
        }
        XCTAssertNil(model.sshPrompts["box"])

        fake.sshOutcomes = [unknown]
        model.runPaletteItem(.reconnect("box"))
        await eventually("asked") { self.model.sshPrompts["box"] != nil }
        XCTAssertEqual(model.sshPrompts["box"], .hostKeyUnknown(algorithm: "ssh-ed25519", fingerprint: "SHA256:abc"))
    }

    // MARK: - Keyboard

    func testCloseShutsThePaletteFirstThenTheChat() async throws {
        try await connect("g1")
        let s1 = try await open("s1")
        model.showingChats([s1], onScreen: s1)
        model.presentCommandPalette()
        XCTAssertNil(model.runShortcut(.close))
        XCTAssertFalse(model.isCommandPalettePresented, "⌘W closes the palette first")
        model.presentGatewaySwitcher()
        XCTAssertNil(model.runShortcut(.close))
        XCTAssertFalse(model.isGatewaySwitcherPresented, "or the switcher")
        XCTAssertTrue(model.canRunShortcut(.close))
        XCTAssertEqual(model.runShortcut(.close), .closeChat, "then the chat on screen")

        model.showingChats([s1])
        XCTAssertFalse(model.canRunShortcut(.close), "on a list ⌘W is left to iOS")
        XCTAssertNil(model.runShortcut(.close))
    }

    func testThePaletteWaitsForAQuestionOrAPromptOnScreen() async throws {
        try await connect("g1")
        let s1 = try await open("s1")
        model.showingChats([s1], onScreen: s1)
        model.requestConfirmation(.deleteSession(try XCTUnwrap(model.focusedTarget)))
        XCTAssertFalse(model.canPresentPalette)
        model.presentCommandPalette()
        XCTAssertFalse(model.isCommandPalettePresented, "not under a question")
        model.pendingConfirmation = nil
        XCTAssertTrue(model.canPresentPalette)

        model.apply(.session(ref("s1"), .sudoRequested(prompt: SudoPrompt(requestId: "r1", command: "sudo ls", replayed: false))))
        XCTAssertNotNil(model.presentedSecureInput)
        XCTAssertFalse(model.canRunShortcut(.commandPalette))
        model.runShortcut(.gatewaySwitcher)
        XCTAssertFalse(model.isGatewaySwitcherPresented, "nor over a sudo prompt")
    }

    /// Android's `shortcutsDispatchToTheSameActionsAsTheMenus`, less the split and the rail.
    func testShortcutsRunTheSameActionsAsTheMenus() async throws {
        XCTAssertEqual(Set(HardwareShortcut.allCases.map(\.title)).count, HardwareShortcut.allCases.count,
                       "iPadOS lists each by its own name")
        try await connect("g1")
        let s1 = try await open("s1")
        model.showingChats([s1], onScreen: s1)

        model.runShortcut(.commandPalette)
        XCTAssertTrue(model.isCommandPalettePresented)
        model.runShortcut(.gatewaySwitcher)
        XCTAssertTrue(model.isGatewaySwitcherPresented)
        XCTAssertFalse(model.isCommandPalettePresented, "one at a time")
        model.runShortcut(.commandPalette)
        XCTAssertFalse(model.isGatewaySwitcherPresented)
        model.dismissPalette()

        XCTAssertFalse(model.canRunShortcut(.stop), "nothing runs")
        model.apply(.session(ref("s1"), .messageStart(turnId: "t1")))
        XCTAssertTrue(model.canRunShortcut(.stop))
        model.runShortcut(.stop)
        await eventually("stopped") { self.fake.calls.contains("interrupt g1 s1") }

        let reads = fake.calls("sidebar g1").count
        model.runShortcut(.refresh)
        await eventually("refreshed") { self.fake.calls("sidebar g1").count > reads }

        let dials = fake.calls.filter { $0 == "connect g1" }.count
        model.runShortcut(.reconnect)
        await eventually("reconnected") { self.fake.calls.filter { $0 == "connect g1" }.count > dials }
    }

    func testTheHighlightStaysOnTheRows() async {
        let ids = ["a", "b", "c"]
        XCTAssertEqual(PaletteHighlight.resolved(ids, nil), "a")
        XCTAssertEqual(PaletteHighlight.resolved(ids, "b"), "b")
        XCTAssertEqual(PaletteHighlight.resolved(ids, "gone"), "a", "a row that left gives way to the first")
        XCTAssertNil(PaletteHighlight.resolved([], "a"))
        XCTAssertEqual(PaletteHighlight.moved(ids, from: "a", by: 1), "b")
        XCTAssertEqual(PaletteHighlight.moved(ids, from: "c", by: 1), "c", "held at the end")
        XCTAssertEqual(PaletteHighlight.moved(ids, from: "a", by: -1), "a", "held at the start")
        XCTAssertEqual(PaletteHighlight.moved(ids, from: nil, by: 1), "a")
        XCTAssertEqual(PaletteHighlight.moved(ids, from: nil, by: -1), "c")
        XCTAssertEqual(PaletteHighlight.moved([], from: "x", by: 1), "x")
    }

    // MARK: - Slash actions

    func testSlashCommandsOpenThePaletteAndShowTheChatsTheyMake() async throws {
        try await connect("g1")
        let s1 = try await open("s1")
        model.showingChats([s1], onScreen: s1)

        await model.submit("/palette", in: s1)
        XCTAssertTrue(model.isCommandPalettePresented)
        model.dismissPalette()
        await model.submit("/resume", in: s1)
        XCTAssertTrue(model.isCommandPalettePresented, "/resume is the session picker: the palette")
        model.dismissPalette()

        await model.submit("/new", in: s1)
        let fresh = try XCTUnwrap(model.chatToShow, "the new chat is shown over this one")
        XCTAssertEqual(model.tab(fresh)?.gatewayId, "g1")
        XCTAssertNil(model.tab(fresh)?.sessionId)
        await model.submit("/help", in: fresh)
        XCTAssertTrue(model.isCommandPalettePresented, "a new chat has no transcript to hold the list")
        model.dismissPalette()

        model.chatToShow = nil
        await model.submit("/branch", in: s1)
        XCTAssertEqual(model.chatToShow.flatMap { model.tab($0)?.ref }, ref("branch-1"))
        XCTAssertEqual(fake.calls("slashExec"), [], "none of these reached slash.exec")
    }

    func testProfileAndHistorySayWhatThePhoneDoes() async throws {
        try await connect("g1")
        let s1 = try await open("s1")
        await model.submit("/profile", in: s1)
        XCTAssertEqual(notices(ref("s1")).last, "This chat stays in the “default” profile. Start a new chat to choose another.")
        await model.submit("/history", in: s1)
        XCTAssertEqual(notices(ref("s1")).last, "This chat shows the conversation's history.")

        let fresh = try XCTUnwrap(model.startChat(gatewayId: "g1"))
        await model.submit("/profile", in: fresh)
        XCTAssertEqual(model.lastNotice, "Switch profiles from the profile menu in the composer.", "a new chat has the profile pill")
    }

    // MARK: Helpers

    private func connect(_ id: String, operatorName: String = "ops") async throws {
        try model.addGateway(GatewayConfig(
            id: id, name: id.uppercased(), endpoint: "wss://gw.example/api/ws", authToken: nil, operatorName: operatorName,
            isActive: false, mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil,
            credentialKind: "session_token"
        ))
        await eventually("\(id) connected") { self.model.isConnected(id) }
        await eventually("\(id) sidebar") { self.model.sidebar[id] != nil }
    }

    private func open(_ sessionId: String) async throws -> HermesAppModel.ChatTab.ID {
        let id = try XCTUnwrap(model.openChat(ref(sessionId), profile: "default", title: sessionId.uppercased()))
        await eventually("\(sessionId) loaded") { self.model.sessions[self.ref(sessionId)]?.historyLoaded == true }
        return id
    }

    private func ref(_ sessionId: String) -> SessionRef {
        SessionRef(gatewayId: "g1", sessionId: sessionId)
    }

    private func notices(_ ref: SessionRef) -> [String] {
        model.sessions[ref]?.entries.compactMap { entry -> String? in if case .notice(let n) = entry { n.text } else { nil } } ?? []
    }

    private func eventually(_ what: String, _ condition: () -> Bool) async {
        for _ in 0..<400 {
            if condition() { return }
            try? await Task.sleep(for: .milliseconds(5))
        }
        XCTFail("timed out waiting for \(what); calls: \(fake.calls)")
    }
}
