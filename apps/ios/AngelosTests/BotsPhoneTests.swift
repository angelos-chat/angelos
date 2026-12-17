import Foundation
import HermesCore
import XCTest
#if canImport(UIKit)
import UIKit
#endif
@testable import Angelos

/// Hermes Bots on the phone (`HermesAppModel+BotsPhone.swift`): the Bots tab's rows, a bot's chat
/// opened for the tab to push, the create / edit sheet, the routines sheet, and the avatar
/// picture glue, through the recording client double.
@MainActor
final class BotsPhoneTests: XCTestCase {
    private var configDir: URL!
    private var defaults: UserDefaults!
    private var suite: String!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-bots-phone-tests-\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suite)
        fake = FakeGatewayClient()
        model = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.path), client: fake, defaults: defaults)
    }

    override func tearDown() async throws {
        model.shutdown()
        defaults.removePersistentDomain(forName: suite)
        try? FileManager.default.removeItem(at: configDir)
    }

    // MARK: - The Bots tab

    /// The tab lists the gateway the switch picked, as the phone's other tabs do; with All
    /// Gateways every gateway gets a group, in the app's order. A group keeps the roster's order,
    /// pinned first, and hidden bots fold away apart.
    func testTheTabListsTheChosenGatewayOrEveryOneWithItsBotsInRosterOrder() async throws {
        try await connect("g1", roster: [FakeGatewayClient.botProfile("default", lastActive: 100, canonical: "chat-default"),
                                         FakeGatewayClient.botProfile("busy", lastActive: 900, canonical: "chat-busy"),
                                         FakeGatewayClient.botProfile("quiet", lastActive: 50, canonical: "chat-quiet")])
        try await connect("g2", roster: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("writer")])
        XCTAssertEqual(model.botRosterGroups().groups.map(\.gatewayId), ["g1"], "the focused gateway alone")
        model.selectGateway(id: "g2")
        XCTAssertEqual(model.botRosterGroups().groups.map(\.gatewayId), ["g2"])
        model.selectGateway(id: "g1")
        XCTAssertEqual(model.botSections().visible.count, 1, "the Mac's pane: the focused gateway alone")

        model.setSidebarShowsAllGateways(true)
        let groups = model.botRosterGroups().groups
        XCTAssertEqual(groups.map(\.gatewayId), ["g1", "g2"])
        XCTAssertEqual(groups.map(\.title), ["G1", "G2"])
        XCTAssertEqual(groups[0].bots.map(\.name), ["busy", "default", "quiet"])
        XCTAssertEqual(groups[1].bots.map(\.name), ["default", "writer"])

        await model.setBotPinned(try bot("g1", "quiet"), true)
        await model.setBotHidden(try bot("g1", "busy"), true)
        let after = model.botRosterGroups()
        XCTAssertEqual(after.groups[0].bots.map(\.name), ["quiet", "default"])
        XCTAssertEqual(after.hidden.map(\.id), ["g1::busy"])
        XCTAssertNil(after.groups[0].note)
    }

    /// The search narrows every gateway and the hidden bots, and never re-ranks; while it does, an
    /// empty gateway says nothing.
    func testTheSearchNarrowsEveryGatewayAndTheHiddenOnes() async throws {
        try await connect("g1", roster: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("scout", title: "Scout")])
        try await connect("g2", roster: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("writer"),
                                         FakeGatewayClient.botProfile("archivist", hidden: true)])
        model.bots.query = "archiv"
        XCTAssertTrue(model.botRosterGroups().hidden.isEmpty, "another gateway's hidden bots stay out")
        model.setSidebarShowsAllGateways(true)
        model.bots.query = "wri"
        var layout = model.botRosterGroups()
        XCTAssertEqual(layout.groups.map { $0.bots.map(\.id) }, [[], ["g2::writer"]])
        XCTAssertTrue(layout.groups.allSatisfy { $0.note == nil })
        XCTAssertTrue(layout.hidden.isEmpty)
        model.bots.query = "@scout"
        XCTAssertEqual(model.botRosterGroups().groups.flatMap(\.bots).map(\.id), ["g1::scout"])
        model.bots.query = "archiv"
        layout = model.botRosterGroups()
        XCTAssertTrue(layout.groups.allSatisfy { $0.bots.isEmpty })
        XCTAssertEqual(layout.hidden.map(\.id), ["g2::archivist"], "the search reaches hidden bots too")
    }

    /// A connected gateway with no bots to show says why: the same Hermes added twice lists its bots
    /// under the first, and a gateway can hide every bot.
    func testAGatewayWithNoBotsToShowSaysWhy() async throws {
        let profiles = [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("scout")]
        try await connect("g1", roster: profiles, installId: "inst-same")
        try await connect("g2", roster: profiles, installId: "inst-same")
        try await connect("g3", roster: [FakeGatewayClient.botProfile("default", hidden: true)])
        model.setSidebarShowsAllGateways(true)
        let groups = model.botRosterGroups().groups
        XCTAssertEqual(groups.map(\.bots.count), [2, 0, 0])
        XCTAssertNil(groups[0].note)
        XCTAssertEqual(groups[1].note, "The same Hermes as G1: its bots are listed there.")
        XCTAssertEqual(groups[2].note, "Every bot here is hidden.")
    }

    /// A gateway that went down keeps its last bots, unreachable (its state row says why); one of
    /// them cannot open its chat, and nothing is asked of the gateway.
    func testAGatewayThatIsDownKeepsItsLastBotsWhichCannotOpen() async throws {
        try await connect("g1", roster: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("scout")])
        model.disconnect(gatewayId: "g1")
        let group = try XCTUnwrap(model.botRosterGroups().groups.first)
        XCTAssertEqual(Set(group.bots.map(\.name)), ["default", "scout"])
        XCTAssertTrue(group.bots.allSatisfy { !$0.reachable })
        XCTAssertNil(group.note)
        let opened = await model.openBotChatTab(try bot("g1", "scout"))
        // §3o.B round 2: its chat is given all the same, and says why it can't open, with Retry.
        let tab = try XCTUnwrap(opened.flatMap { model.tab($0) })
        XCTAssertTrue(tab.isBotPlaceholder)
        XCTAssertFalse(model.historyReady(for: tab))
        XCTAssertNotNil(model.historyView(for: tab).failure)
        XCTAssertTrue(fake.calls("openBotChat").isEmpty)
    }

    // MARK: - Bot Chat

    /// A tap opens the bot's one chat and gives its tab for the Bots tab to push; a double tap opens
    /// it once. Back on the list the idle chat closes, and the next tap finds the same chat.
    func testABotOpensItsChatForTheTabToPushAndADoubleTapOpensItOnce() async throws {
        try await connect("g1", roster: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("scout", canonical: "chat-old")])
        let scout = try bot("g1", "scout")
        async let first = model.openBotChatTab(scout)
        async let second = model.openBotChatTab(scout)
        let (a, b) = await (first, second)
        let tabId = try XCTUnwrap(a)
        XCTAssertEqual(b, tabId)
        let chat = SessionRef(gatewayId: "g1", sessionId: "botchat-scout")
        // §3o.B: the tab is given at once on the roster's chat, and follows the one the open names.
        await eventually("the open is done") { model.botTasks.chatOpens.isEmpty }
        XCTAssertEqual(fake.calls("openBotChat"), ["openBotChat g1 scout pointer=chat-old create=true"])
        XCTAssertEqual(model.tab(tabId)?.ref, chat)

        model.showingChats([])
        XCTAssertNil(model.tab(tabId), "left idle on the list, it closed")
        let reopened = await model.openBotChatTab(scout)
        let again = try XCTUnwrap(reopened)
        await eventually("the open is done") { model.botTasks.chatOpens.isEmpty }
        XCTAssertEqual(model.tab(again)?.ref, chat)
        XCTAssertEqual(fake.calls("openBotChat").count, 2)
    }

    /// A bot's chat opened some other way (a notice, a search hit) is found by the roster's
    /// canonical id.
    func testABotsChatOpenedElsewhereIsFoundByItsCanonicalId() async throws {
        try await connect("g1", roster: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("scout", canonical: "chat-1")])
        let tabId = try XCTUnwrap(model.openChat(SessionRef(gatewayId: "g1", sessionId: "chat-1"), profile: "scout", title: "Bot Chat"))
        XCTAssertEqual(model.botChatTabId(botId: "g1::scout"), tabId)
        XCTAssertNil(model.botChatTabId(botId: "g1::default"))
    }

    /// The phone keeps no bot selected on the list: the bot whose chat was open last gets its
    /// unread dot for new activity once the list shows (desktop's selected bot is on screen).
    func testBackOnTheListTheLastOpenedBotGetsItsUnreadDot() async throws {
        try await connect("g1", roster: [FakeGatewayClient.profile("default"),
                                         FakeGatewayClient.botProfile("a", lastActive: 10, canonical: "chat-a"),
                                         FakeGatewayClient.botProfile("b", lastActive: 10, canonical: "chat-b")])
        await model.openBotChat(try bot("g1", "a"))
        XCTAssertEqual(model.preferences.selectedBot, "g1::a")
        model.botsListAppeared()
        XCTAssertNil(model.preferences.selectedBot)
        fake.botRosters["g1"] = BotRoster(profiles: [FakeGatewayClient.profile("default"),
                                                     FakeGatewayClient.botProfile("a", lastActive: 20, canonical: "chat-a"),
                                                     FakeGatewayClient.botProfile("b", lastActive: 10, canonical: "chat-b")], botModeProtocol: true)
        await model.refreshBotRoster(gatewayId: "g1")
        XCTAssertEqual(model.bots.unread, ["g1::a"])
    }

    // MARK: - The create / edit sheet

    /// New Bot (the tab's button, the palette's "New bot…") opens the create sheet for the focused
    /// gateway when it is connected, else the first connected one; with none it says so.
    func testNewBotGoesToTheFocusedConnectedGatewayOrSaysWhyNot() async throws {
        model.requestNewBot()
        XCTAssertNil(model.bots.editor)
        XCTAssertNotNil(model.lastError, "no gateway is connected")
        model.lastError = nil

        try await connect("g1")
        try await connect("g2")
        model.selectGateway(id: "g2")
        model.requestNewBot()
        XCTAssertEqual(model.bots.editor, BotEditorRequest.create(gatewayId: "g2"))
        model.dismissBotEditor()
        XCTAssertNil(model.bots.editor)

        model.disconnect(gatewayId: "g2")
        XCTAssertEqual(model.newBotGatewayId, "g1")
        model.requestNewBot(gatewayId: "g2")
        XCTAssertNil(model.bots.editor, "not on a gateway that is down")
        XCTAssertNotNil(model.lastError)
        model.lastError = nil
        model.requestNewBot()
        XCTAssertEqual(model.bots.editor, BotEditorRequest.create(gatewayId: "g1"))
    }

    /// The palette offers "New bot…" on the phone, and its row opens the Bots tab's create sheet.
    func testThePalettesNewBotOpensTheCreateSheet() async throws {
        XCTAssertTrue(HermesAppModel.phoneOffers(.newBot))
        try await connect("g1")
        model.runPaletteItem(.newBot)
        XCTAssertEqual(model.bots.editor, BotEditorRequest.create(gatewayId: "g1"))
    }

    /// Like every sheet, the create sheet waits while a sudo or secret prompt shows in the chat on
    /// screen; back on a list it opens.
    func testNewBotWaitsWhileASecurePromptShows() async throws {
        try await connect("g1")
        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: nil)
        await eventually("s1 loaded") { model.sessions[ref]?.historyLoaded == true }
        model.apply(.session(ref, .sudoRequested(prompt: SudoPrompt(requestId: "srq-1", command: "sudo ls", replayed: false))))
        model.requestNewBot()
        XCTAssertNil(model.bots.editor, "the prompt comes first")
        model.showingChats([])
        model.requestNewBot()
        XCTAssertEqual(model.bots.editor, BotEditorRequest.create(gatewayId: "g1"))
    }

    /// The edit sheet starts from the roster, then reads the SOUL, role, model and picks; a failed read is the sheet's to show.
    /// A new bot's picks are the default profile's.
    func testTheEditSheetStartsFromTheRosterThenReadsTheRest() async throws {
        var profile = FakeGatewayClient.botProfile("scout", title: "Scout")
        profile.description = "Finds things"
        profile.model = "base"
        profile.provider = "acme"
        profile.botMeta?.shape = "hexagon"
        profile.botMeta?.color = "#ff0000"
        try await connect("g1", roster: [FakeGatewayClient.profile("default"), profile])
        let scout = try bot("g1", "scout")
        model.bots.avatars[scout.id] = "data:image/png;base64,iVBORw0KGgo="
        let form = model.botEditorForm(.edit(scout))
        XCTAssertEqual([form.gatewayId, form.name, form.description, form.model, form.provider],
                       ["g1", "Scout", "Finds things", "base", "acme"])
        XCTAssertEqual(scout.meta?.shape, "hexagon")
        XCTAssertEqual(BotRules.appearance(form.previewBot(scout, original: form)).shape, "hexagon")
        XCTAssertEqual(form.shape, "hexagon")
        XCTAssertEqual(form.color, botPresetColor(value: "#ff0000"))
        XCTAssertTrue(Set(Mirror(reflecting: form).children.compactMap(\.label)).isDisjoint(with: ["image", "title", "imageChanged"]))
        XCTAssertNil(form.capabilities)
        let primary = model.botEditorForm(.edit(try bot("g1", "default")))
        XCTAssertEqual(primary.shownName, "Hermes")
        XCTAssertEqual(BotRules.appearance(try bot("g1", "default")).shape, "circle")

        fake.describedProfiles["g1/scout"] = ProfileDetails(name: "scout", description: "Reads papers", soul: "# Scout\n\nBe brief.",
                                                             modelProvider: "", model: "", skills: [CapabilityPick(name: "arxiv", enabled: true)])
        guard case .loaded(let loaded) = await model.loadBotEditorForm(.edit(scout), form: form) else { return XCTFail("not loaded") }
        XCTAssertEqual(loaded.soul, "# Scout\n\nBe brief.")
        XCTAssertEqual(loaded.description, "Reads papers")
        XCTAssertEqual([loaded.model, loaded.provider], ["base", "acme"], "an empty answer keeps the roster's model")
        XCTAssertEqual(loaded.capabilities?.skills.map(\.name), ["arxiv"])
        XCTAssertEqual(loaded.shape, "hexagon")
        XCTAssertEqual(model.botDisplayName(scout), "Scout")

        fake.fail["describeProfile"] = .Unavailable(message: "profiles.describe timed out")
        let failed = await model.loadBotEditorForm(.edit(scout), form: form)
        XCTAssertTrue(failed.error?.contains("profiles.describe timed out") == true, "\(failed)")
        XCTAssertNil(model.lastError)

        fake.fail["describeProfile"] = nil
        guard case .loaded(let fresh) = await model.loadBotEditorForm(.create(gatewayId: "g1"), form: BotForm(gatewayId: "g1")) else {
            return XCTFail("not loaded")
        }
        XCTAssertNotNil(fresh.capabilities)
        XCTAssertEqual(fake.calls("describeProfile").last, "describeProfile g1 default")
    }

    /// Create from the sheet: done closes it, and the new bot's chat (with its intro) is the tab
    /// the Bots tab pushes.
    func testCreatingFromTheSheetClosesItAndFindsTheNewBotsChat() async throws {
        try await connect("g1")
        model.requestNewBot()
        let request = try XCTUnwrap(model.bots.editor)
        let form = BotForm(gatewayId: "g1", name: "Scout")
        let result = await model.saveBotEditor(request, form: form, original: BotForm(gatewayId: "g1"))
        XCTAssertEqual(result, .done)
        XCTAssertNil(model.bots.editor)
        XCTAssertEqual(form.botId, "g1::scout")
        let tabId = try XCTUnwrap(model.botChatTabId(botId: form.botId))
        XCTAssertEqual(model.tab(tabId)?.ref, SessionRef(gatewayId: "g1", sessionId: "botchat-scout"))
        XCTAssertEqual(fake.calls("submitPrompt"), ["submitPrompt botchat-scout Hey, tell me about yourself!"])
    }

    /// A guarded model asks before it is saved, and a failure is shown: both leave the sheet open.
    func testAGuardedModelOrAFailureLeavesTheSheetOpen() async throws {
        try await connect("g1", roster: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("scout", title: "Scout")])
        fake.guardedProfileModels = ["opus-max"]
        let request = BotEditorRequest.edit(try bot("g1", "scout"))
        model.requestBotEditor(request)
        let original = BotForm(gatewayId: "g1", name: "scout", soul: "# Scout", model: "base", provider: "acme")
        var edited = original
        edited.model = "opus-max"
        let asked = await model.saveBotEditor(request, form: edited, original: original)
        XCTAssertEqual(asked, .confirmModel("opus-max is expensive."))
        XCTAssertEqual(model.bots.editor, request)
        let confirmed = await model.saveBotEditor(request, form: edited, original: original, confirmModel: true)
        XCTAssertEqual(confirmed, .done)
        XCTAssertNil(model.bots.editor)

        model.requestBotEditor(request)
        fake.fail["configureProfile"] = .Unavailable(message: "profiles.configure failed")
        var described = original
        described.description = "A new role"
        let failed = await model.saveBotEditor(request, form: described, original: original)
        guard case .failed(let message) = failed else { return XCTFail("\(failed)") }
        XCTAssertTrue(message.contains("profiles.configure failed"), message)
        XCTAssertEqual(model.bots.editor, request)
    }

    /// A new bot's form: the profile id its name becomes, the name it will show, and its look as
    /// the preview draws it (the primary bot keeps its themed circle until its look changes).
    func testANewBotsFormNamesItAndDrawsItsLook() async {
        var form = BotForm(gatewayId: "g1", name: "Research Buddy")
        XCTAssertEqual(form.slug, "research-buddy")
        XCTAssertEqual(form.botId, "g1::research-buddy")
        XCTAssertEqual(form.shownName, "Research Buddy")
        form.description = " Researcher "
        XCTAssertEqual(form.shownName, "Research Buddy")
        XCTAssertEqual(BotForm(gatewayId: "g1", name: "Ἑρμῆς").shownName, "Ἑρμῆς", "a name that is not plain ASCII stays as typed")
        XCTAssertEqual(BotForm(gatewayId: "g1").shownName, "")

        let blank = BotForm(gatewayId: "g1", name: "scout")
        XCTAssertEqual(BotRules.appearance(blank.previewBot(nil, original: blank)).shape, BotRules.defaultShape(for: "scout"))
        var picked = blank
        picked.color = "#9b7bff"
        picked.shape = "capsule"
        let look = BotRules.appearance(picked.previewBot(nil, original: blank))
        XCTAssertEqual(look.shape, "capsule")
        XCTAssertEqual(look.r, 155.0 / 255, accuracy: 0.01)
        XCTAssertEqual(look.g, 123.0 / 255, accuracy: 0.01)

        let primary = RosterBot(gatewayId: "g1", gatewayName: "G1", profile: FakeGatewayClient.profile("default"))
        let own = BotForm(gatewayId: "g1", name: "default")
        var recoloured = own
        recoloured.color = "#c5e84a"
        XCTAssertEqual(BotRules.appearance(own.previewBot(primary, original: own)), BotRules.appearance(primary))
        let green = BotRules.appearance(recoloured.previewBot(primary, original: own))
        XCTAssertEqual(green.shape, "circle")
        XCTAssertEqual(green.g, 232.0 / 255, accuracy: 0.01)

        XCTAssertEqual(BotMarkPaths.presets.map(\.a), BotRules.swatches)
        XCTAssertEqual(BotRules.swatches.count, 12)
        XCTAssertTrue(BotRules.swatches.allSatisfy { $0.count == 7 && $0.hasPrefix("#") })
    }

    /// The sheet reads the model list itself: a failure is returned for it to show, never put in the
    /// app's alert, which cannot show over a sheet.
    func testTheSheetsModelListFailsWithoutTheAppsAlert() async throws {
        try await connect("g1")
        let loaded = await model.botModelOptions(gatewayId: "g1", profile: "default")
        XCTAssertNotNil(loaded.value)
        fake.fail["modelOptions"] = .Unavailable(message: "model.options timed out")
        let failed = await model.botModelOptions(gatewayId: "g1", profile: "default")
        XCTAssertTrue(failed.error?.contains("model.options timed out") == true, "\(failed)")
        XCTAssertNil(model.lastError)
    }

    // MARK: - Routines

    /// The routines sheet asks before a delete in its own alert (the app's cannot show over it),
    /// with the app's wording; yes removes the routine.
    func testARoutineIsDeletedFromItsSheetAfterItsOwnQuestion() async throws {
        try await connect("g1", roster: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("scout")])
        let job = routine("j1", name: "Digest")
        fake.storedRoutines["g1/scout"] = [job]
        let scout = try bot("g1", "scout")
        await model.loadRoutines(scout)
        let question = model.routineDeletion(scout, job: job)
        XCTAssertEqual(question.heading, "Delete the routine “Digest”?")
        XCTAssertEqual(question.confirmLabel, "Delete")
        XCTAssertTrue(question.isDestructive)
        XCTAssertNil(model.pendingConfirmation)
        XCTAssertTrue(fake.calls("botRoutineAction").isEmpty, "nothing before the yes")
        await model.confirm(question)
        XCTAssertEqual(fake.calls("botRoutineAction"), ["botRoutineAction g1 scout j1 remove"])
        XCTAssertEqual(model.bots.routines["g1::scout"]?.value?.count, 0)
    }

    /// When a routine runs next, worded as the cron jobs are; nothing for one that is off.
    func testWhenARoutineRunsNextIsWordedLikeACronJob() async throws {
        let iso = "2026-12-03T12:00:00+00:00"
        let at = try XCTUnwrap(CronSchedule.date(iso))
        let job = routine("j1", name: "Digest", nextRunAt: iso)
        XCTAssertEqual(BotRules.routineNext(job, now: at.addingTimeInterval(-7200)), "in 2h")
        XCTAssertEqual(BotRules.routineNext(job, now: at.addingTimeInterval(-1800)), "in 30m")
        XCTAssertEqual(BotRules.routineNext(job, now: at.addingTimeInterval(-3 * 86_400)), "in 3d")
        XCTAssertEqual(BotRules.routineNext(job, now: at), "now")
        XCTAssertEqual(BotRules.routineNext(job, now: at.addingTimeInterval(3600)), "overdue")
        XCTAssertNil(BotRules.routineNext(routine("j2", name: "Off", enabled: false, nextRunAt: iso), now: at))
        XCTAssertNil(BotRules.routineNext(routine("j3", name: "Paused", state: "paused", nextRunAt: iso), now: at))
        XCTAssertNil(BotRules.routineNext(routine("j4", name: "Unscheduled"), now: at))
    }

    // MARK: - Helpers

    private func eventually(_ what: String, _ condition: () -> Bool) async {
        for _ in 0..<400 {
            if condition() { return }
            try? await Task.sleep(for: .milliseconds(5))
        }
        XCTFail("timed out waiting for \(what); calls: \(fake.calls)")
    }

    private func connect(_ id: String, roster: [ProfileSummary]? = nil, installId: String? = nil) async throws {
        if let roster { fake.botRosters[id] = BotRoster(profiles: roster, botModeProtocol: true, installId: installId) }
        try model.addGateway(GatewayConfig(
            id: id, name: id.uppercased(), endpoint: "wss://gw.example/api/ws", authToken: nil, operatorName: "ops", isActive: false,
            mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil, credentialKind: "session_token"
        ))
        await eventually("\(id) connected") { model.isConnected(id) }
        await eventually("\(id) roster") { model.bots.rosters[id]?.value != nil }
    }

    private func bot(_ gateway: String, _ name: String) throws -> RosterBot {
        try XCTUnwrap(model.bot("\(gateway)::\(name)"))
    }

    private func routine(_ id: String, name: String, enabled: Bool = true, state: String? = "scheduled", nextRunAt: String? = nil) -> RoutineJob {
        RoutineJob(jobId: id, name: name, schedule: "every day", enabled: enabled, state: state, nextRunAt: nextRunAt, lastRunAt: nil,
                   lastStatus: nil, promptPreview: "x", deliver: nil, model: nil, workdir: nil, repeat: nil, pausedReason: nil,
                   lastFireError: nil, lastDeliveryError: nil)
    }
}
