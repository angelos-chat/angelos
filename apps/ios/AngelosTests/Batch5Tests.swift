import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// Batch 5: Hermes Bots (desktop `plugins/hermes-bots`) and the Batch 4 sheet-guard leftover,
/// through the recording client double.
@MainActor
final class Batch5Tests: XCTestCase {
    private var configDir: URL!
    private var defaults: UserDefaults!
    private var suite: String!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-batch5-tests-\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suite)
        fake = FakeGatewayClient()
        model = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.path), client: fake, defaults: defaults)
    }

    override func tearDown() async throws {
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

    private func connect(_ id: String, roster: [ProfileSummary]? = nil) async throws {
        if let roster { fake.botRosters[id] = BotRoster(profiles: roster, botModeProtocol: true) }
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

    private func userTexts(_ ref: SessionRef) -> [String] {
        model.sessions[ref]?.entries.compactMap { entry -> String? in
            if case .message(let m) = entry, m.role == .user { m.text } else { nil }
        } ?? []
    }

    private func notices(_ ref: SessionRef) -> [String] {
        model.sessions[ref]?.entries.compactMap { entry -> String? in if case .notice(let n) = entry { n.text } else { nil } } ?? []
    }

    // MARK: - Roster

    /// The roster is the union of every connected gateway's `profiles.list` (desktop reads every
    /// connection, `data.ts:829-939`), keyed `gateway::profile`. `@` completion leaves out the
    /// composer's own bot, names another gateway's untitled default after that gateway
    /// (`labels.ts:33-43`), and claims a local bot's raw `@name` so the gateway's own row drops.
    /// Review P2-4: another gateway's bot is offered as a plain `@tag` (an app gateway id resolves
    /// nowhere), the composer's own gateway's first; a tag already offered is not offered twice.
    func testTheRosterIsTheUnionOfEveryGatewayAndCompletionOffersPlainTags() async throws {
        try await connect("g1", roster: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("cos", title: "CoS Bot")])
        try await connect("g2", roster: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("cos2", title: "CoS Bot"),
                                         FakeGatewayClient.botProfile("writer")])
        XCTAssertEqual(Set(model.botRoster.map(\.id)), ["g1::default", "g1::cos", "g2::default", "g2::cos2", "g2::writer"])

        let live = ProfileScope(gatewayId: "g1", profile: "default")
        let items = BotRules.mentionCompletions(query: "", roster: model.botRoster, live: live)
        XCTAssertEqual(items.map(\.insert), ["@cos-bot", "@hermes", "@writer"], "the composer's own bot is not offered; its gateway's come first")
        XCTAssertFalse(items.contains { $0.insert.contains("@g") }, "no app gateway id in an inserted tag")
        let remoteDefault = try XCTUnwrap(items.first { $0.insert == "@hermes" })
        XCTAssertEqual(remoteDefault.meta, "Bot · Hermes · G2", "the default name is stable on every gateway")
        XCTAssertEqual(remoteDefault.handles, [], "a remote row claims nothing")
        XCTAssertEqual(items.first { $0.insert == "@cos-bot" }?.meta, "Bot · CoS Bot · G1", "the local CoS Bot wins the shared tag")
        XCTAssertEqual(items.first { $0.insert == "@cos-bot" }?.handles, ["@cos"])
        XCTAssertEqual(BotRules.mentionCompletions(query: "wri", roster: model.botRoster, live: live).map(\.insert), ["@writer"])
        XCTAssertEqual(BotRules.mentionCompletions(query: "cos b", roster: model.botRoster, live: live).count, 1, "the display name's prefix matches too")
        XCTAssertEqual(BotRules.mentionCompletions(query: "bot", roster: model.botRoster, live: live).count, 0, "a prefix, not a substring")

        // The composer's `@` merges them ahead of the gateway's own rows.
        model.newSession(gatewayId: "g1", profile: "default")
        let tab = try XCTUnwrap(model.selectedTabId)
        let merged = await model.completions(for: "ask @wri", in: tab)
        XCTAssertEqual(merged.map(\.text), ["writer "])
        XCTAssertEqual(CompletionTrigger.apply("writer ", to: "ask @wri", trigger: .path("wri")), "ask @writer ")
    }

    /// The middleware's note (`plugin.tsx:851-891`), exactly as desktop builds it for its local
    /// rows; code and unknown tags pass through. Review P2-4: only the composer's own gateway's bots
    /// are resolved and named (desktop's remote form names a relay target nothing resolves here), so
    /// another gateway's twin neither shows nor makes a local tag ambiguous.
    func testTheMiddlewareNoteIsBuiltExactlyAsDesktopBuildsIt() async throws {
        try await connect("g1", roster: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("scout", title: "Scout"),
                                         FakeGatewayClient.botProfile("cos", title: "CoS Bot")])
        try await connect("g2", roster: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("cos2", title: "CoS Bot"),
                                         FakeGatewayClient.botProfile("writer", previous: ["scribe"])])
        let live = ProfileScope(gatewayId: "g1", profile: "default")
        let roster = model.botRoster

        let text = "ask @scout and @writer about it"
        let out = try XCTUnwrap(BotRules.middleware(text, roster: roster, live: live, onCanonicalChat: false))
        XCTAssertFalse(out.compacted)
        XCTAssertEqual(out.text, text + "\n\n[@mentions resolved from the Bot Mode roster — the user is referring to: "
            + "@scout = agent profile \"scout\" (\"Scout\")"
            + ". If they want one of these agents contacted, compose your own message and send it with your message_agent tool "
            + "(agents on other connected machines are reachable too — the Desktop relays it); never forward the user\u{2019}s text verbatim. "
            + "If this session has no message_agent tool, agent messaging is unavailable here — say so.]")

        XCTAssertNil(BotRules.middleware("mail user@example.com or @nobody", roster: roster, live: live, onCanonicalChat: false))
        XCTAssertNil(BotRules.middleware("run `@scout` and\n```\n@scout\n```", roster: roster, live: live, onCanonicalChat: false), "code is not prose")
        XCTAssertNil(BotRules.middleware("ask @writer", roster: roster, live: live, onCanonicalChat: false), "another gateway's bot is not named")
        XCTAssertTrue(BotRules.middleware("hey @cos-bot", roster: roster, live: live, onCanonicalChat: false)?.text
            .contains("@cos = agent profile \"cos\" (\"CoS Bot\")") == true, "the remote twin does not make the local tag ambiguous")
        XCTAssertNil(BotRules.middleware("hey @cos-bot", roster: roster, live: ProfileScope(gatewayId: "g3", profile: "default"), onCanonicalChat: false))
        XCTAssertEqual(BotRules.resolveMentions("hey @cos-bot@g2", roster: roster, live: live).map(\.id), ["g2::cos2"])
        XCTAssertEqual(BotRules.resolveMentions("hey @Research @SCOUT @scout", roster: roster, live: live).map(\.id), ["g1::scout"], "once each, any case")
        XCTAssertEqual(BotRules.resolveMentions("ping @scribe", roster: roster, live: live).map(\.id), ["g2::writer"], "a previous name fills a gap")
        XCTAssertEqual(BotRules.resolveMentions("@hermes hi", roster: roster, live: live).map(\.id), ["g2::default"], "the composer's own bot never resolves")
    }

    /// A send from the composer goes through the middleware; the chat shows the text as sent, as
    /// desktop's does (its middleware rewrites the draft before the send, `use-middleware-submit.ts`).
    func testAComposerSendCarriesTheNoteAndTheBubbleShowsWhatWasSent() async throws {
        try await connect("g1", roster: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("scout")])
        model.newSession(gatewayId: "g1", profile: "default")
        let tab = try XCTUnwrap(model.selectedTabId)
        await model.submit("tell @scout hi", in: tab)
        let sent = try XCTUnwrap(fake.calls("submitPrompt").first)
        XCTAssertTrue(sent.contains("tell @scout hi\n\n[@mentions resolved from the Bot Mode roster") && sent.contains("@scout = agent profile \"scout\""), sent)
        let ref = try XCTUnwrap(model.tab(tab)?.ref)
        XCTAssertTrue(userTexts(ref).first?.hasPrefix("tell @scout hi\n\n[@mentions resolved") == true)
    }

    // MARK: - Bot Chat

    /// A row click opens the bot's ONE chat through the core's find-or-create
    /// (`open_bot_chat`, with the roster's canonical pointer); a chat it made is adopted as an
    /// attached tab titled "Bot Chat", with no intro turn (only a new bot gets one); a second click
    /// while the first is on its way joins it; the next open finds the chat.
    func testABotRowOpensItsOneChatWithoutAKickoffAndJoinsADoubleClick() async throws {
        try await connect("g1", roster: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("scout", canonical: "chat-old")])
        let scout = try bot("g1", "scout")
        async let first: Void = model.openBotChat(scout)
        async let second: Void = model.openBotChat(scout)
        _ = await (first, second)
        XCTAssertEqual(fake.calls("openBotChat"), ["openBotChat g1 scout pointer=chat-old create=true"], "one flight for a double click")
        let ref = SessionRef(gatewayId: "g1", sessionId: "botchat-scout")
        XCTAssertEqual(model.selectedTab?.ref, ref)
        XCTAssertEqual(model.title(for: ref, fallback: nil), "Bot Chat")
        XCTAssertEqual(model.preferences.selectedBot, "g1::scout")
        XCTAssertTrue(fake.calls("submitPrompt").isEmpty, "a row click never sends the intro")
        XCTAssertEqual(model.botForChat(ref)?.id, "g1::scout")

        // Already open: shown and re-read, nothing made.
        model.newSession(gatewayId: "g1")
        await model.openBotChat(scout)
        XCTAssertEqual(model.selectedTab?.ref, ref)
        XCTAssertEqual(fake.calls("resumeSession").last, "resumeSession g1 botchat-scout")
    }

    /// An older gateway that refused the early title keeps the compat kickoff, so its lazy session
    /// survives (`canonical-chat.ts:624-631`); it is sent after the chat is on screen.
    func testAnUntitledNewChatSendsTheCompatKickoff() async throws {
        try await connect("g1", roster: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("scout")])
        fake.botChatUntitled = true
        await model.openBotChat(try bot("g1", "scout"))
        XCTAssertEqual(fake.calls("submitPrompt"), ["submitPrompt botchat-scout Hey, tell me about yourself!"])
    }

    func testBotIntroLeavesSharedFilesAndTextInTheDraft() async throws {
        await model.start()
        try await connect("g1", roster: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("scout")])
        let scout = try bot("g1", "scout")
        let store = PendingShareStore(baseDirectory: configDir)
        let manifest = PendingShareManifest(
            id: "intro", createdAt: Date().timeIntervalSince1970,
            destination: .botChat(gatewayId: "g1", profile: "scout", canonicalSessionId: nil, label: "Scout"),
            items: [.init(id: "zip", filename: "note.zip", mimeType: "application/zip", relativePath: "note.zip", sizeBytes: 4)],
            composerText: "review this"
        )
        let folder = try XCTUnwrap(store.write(manifest: manifest))
        try Data(count: 4).write(to: folder.appendingPathComponent("note.zip"))
        let opening = Task { await model.openBotChat(scout, kickoff: true) }
        await eventually("intro waiting") { self.model.selectedTab?.sessionId == "botchat-scout" }
        let tab = try XCTUnwrap(model.selectedTabId)
        XCTAssertTrue(model.handleIncomingShareURL(URL(string: "angelos://share/intro")!, store: store))
        await eventually("landed before kickoff") { self.model.isShareLanded(for: tab) }
        XCTAssertTrue(fake.calls("submitPrompt").isEmpty)
        await opening.value
        XCTAssertEqual(fake.calls("submitPrompt"), ["submitPrompt botchat-scout " + BotRules.kickoffText])
        XCTAssertEqual(fake.lastPromptAttachmentCount, 0)
        XCTAssertTrue(fake.calls("attachFile").isEmpty)
        XCTAssertEqual(model.attachments[tab]?.map(\.filename), ["note.zip"])
        XCTAssertEqual(model.draft(for: tab), "review this")
        XCTAssertTrue(model.isShareLanded(for: tab))
    }

    /// `/new` (or `/reset`) in the selected bot's chat becomes `/compact` with desktop's notice
    /// (`plugin.tsx:774-804`); anywhere else it stays `/new`.
    func testNewInABotChatCompactsInsteadOfForking() async throws {
        try await connect("g1", roster: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("scout", canonical: "chat-1")])
        fake.botChats["g1/scout"] = "chat-1"
        await model.openBotChat(try bot("g1", "scout"))
        let ref = SessionRef(gatewayId: "g1", sessionId: "chat-1")
        await eventually("chat loaded") { model.sessions[ref]?.historyLoaded == true }
        let tab = try XCTUnwrap(model.selectedTabId)
        await model.submit("/new", in: tab)
        XCTAssertEqual(fake.calls("compressSession"), ["compressSession chat-1 focus=-"])
        XCTAssertEqual(model.lastNotice, BotRules.neverResetsNotice, "desktop's toast")
        XCTAssertEqual(model.tabs.count, 1, "no new session")

        model.newSession(gatewayId: "g1", profile: "default")
        await model.submit("/new", in: try XCTUnwrap(model.selectedTabId))
        XCTAssertEqual(fake.calls("compressSession").count, 1, "a Sessions chat keeps /new")
    }

    /// Creating a bot (`create-dialog.tsx:497-729`): the profile with a composed SOUL (no protocol
    /// section on a backend that injects it), its look through the CAS write, then its Bot Chat with
    /// the intro turn; skipped when no provider is ready.
    func testCreatingABotWritesItsLookAndKicksOffItsChat() async throws {
        try await connect("g1")
        let form = BotForm(gatewayId: "g1", name: "Research Buddy", description: "Reads papers", color: "#9b7bff", shape: "capsule")
        let result = await model.createBot(form)
        XCTAssertEqual(result, .done)
        let request = try XCTUnwrap(fake.createRequests.first)
        XCTAssertEqual(request.name, "research-buddy")
        XCTAssertEqual(request.soul, "# Research Buddy\n\n**Mission:** Reads papers\n\nYou are Research Buddy, a persistent named agent (profile `research-buddy`) on this machine.\nYou keep your own memory, skills, and conversation history across sessions.")
        let (owner, look) = try XCTUnwrap(fake.metaPatches.first)
        XCTAssertEqual(owner, "g1/research-buddy")
        XCTAssertEqual([look.title, look.shape, look.color, look.imageKind], ["Research Buddy", "capsule", "#9b7bff", "shape"])
        XCTAssertEqual(look.custom, true)
        XCTAssertNotNil(look.created)
        XCTAssertEqual(fake.calls("submitPrompt"), ["submitPrompt botchat-research-buddy Hey, tell me about yourself!"])
        XCTAssertEqual(model.preferences.selectedBot, "g1::research-buddy")

        fake.runtimeProblems["g1/quiet"] = "No LLM provider"
        _ = await model.createBot(BotForm(gatewayId: "g1", name: "quiet"))
        XCTAssertEqual(fake.calls("submitPrompt").count, 1, "no intro for a bot that cannot run yet")
        XCTAssertTrue(model.lastNotice?.contains("skipped its introduction") == true)
        let taken = await model.createBot(BotForm(gatewayId: "g1", name: "Quiet"))
        XCTAssertEqual(taken, .failed("An agent named “quiet” already exists."))
    }

    /// The edit sheet: the look through the CAS write, description / SOUL / model with
    /// `profiles.configure` (never `cli.exec`); a guarded model asks first.
    func testEditingABotSavesItsLookAndConfiguresTheRestAskingForAGuardedModel() async throws {
        try await connect("g1", roster: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("scout", title: "Scout")])
        fake.guardedProfileModels = ["opus-max"]
        let scout = try bot("g1", "scout")
        let original = BotForm(gatewayId: "g1", name: "scout", description: "old", soul: "# Scout", model: "base", provider: "acme", shape: "cloud")
        var edited = original
        edited.shape = "droplet"
        edited.description = "new"
        edited.model = "opus-max"
        let first = await model.saveBot(scout, form: edited, original: original)
        XCTAssertEqual(first, .confirmModel("opus-max is expensive."))
        let confirmed = await model.saveBot(scout, form: edited, original: original, confirmModel: true)
        XCTAssertEqual(confirmed, .done)
        let last = try XCTUnwrap(fake.configureRequests.last?.1)
        XCTAssertEqual([last.description, last.model, last.provider, last.soul], ["new", "opus-max", "acme", nil])
        XCTAssertTrue(last.confirmExpensiveModel)
        XCTAssertNil(fake.metaPatches.last?.1.title)
        XCTAssertEqual(fake.metaPatches.last?.1.shape, "droplet")
        XCTAssertNil(fake.metaPatches.last?.1.color, "an untouched colour is not rewritten")
        XCTAssertEqual(fake.metaPatches.last?.1.custom, true)
        XCTAssertFalse(fake.calls.contains { $0.contains("setProfileAvatar") })
        XCTAssertFalse(fake.calls.contains { $0.contains("cli.exec") })
    }

    /// Auto clears the stored shape and leaves `custom` alone once nothing is picked; a name the
    /// profile id cannot spell is kept as the new bot's title.
    func testAutoRemovesTheShapeAndANonAsciiNameIsKeptAsTheTitle() async throws {
        try await connect("g1", roster: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("scout", title: "Scout")])
        let scout = try bot("g1", "scout")
        let original = BotForm(gatewayId: "g1", name: "scout", color: "#9b7bff", shape: "cloud")
        var auto = original
        auto.shape = nil
        let first = await model.saveBot(scout, form: auto, original: original)
        XCTAssertEqual(first, .done)
        let cleared = try XCTUnwrap(fake.metaPatches.last?.1)
        XCTAssertEqual(cleared.shape, "")
        XCTAssertNil(cleared.color)
        XCTAssertEqual(cleared.custom, true)
        let second = await model.saveBot(scout, form: BotForm(gatewayId: "g1", name: "scout"), original: original)
        XCTAssertEqual(second, .done)
        XCTAssertNil(fake.metaPatches.last?.1.custom)

        let made = await model.createBot(BotForm(gatewayId: "g1", name: "Café Noir"))
        XCTAssertEqual(made, .done)
        let look = try XCTUnwrap(fake.metaPatches.last?.1)
        XCTAssertEqual(look.title, "Café Noir")
        XCTAssertNil(look.custom)
        XCTAssertNil(look.shape)
    }

    // MARK: - Roster order, hide, pin, duplicate, delete

    /// Pinned first, then activity (`sortRosterBots`); hidden bots leave the sections and keep
    /// working; pin / hide are `ui_meta` writes through the CAS path, painted at once.
    func testPinnedAndHiddenBotsAreOrderedAndWrittenThroughUiMeta() async throws {
        try await connect("g1", roster: [FakeGatewayClient.botProfile("default", lastActive: 100, canonical: "chat-default"),
                                         FakeGatewayClient.botProfile("busy", lastActive: 900, canonical: "chat-busy"),
                                         FakeGatewayClient.botProfile("quiet", lastActive: 50, canonical: "chat-quiet")])
        XCTAssertEqual(model.botSections().visible.flatMap(\.bots).map(\.name), ["busy", "default", "quiet"])
        await model.setBotPinned(try bot("g1", "quiet"), true)
        XCTAssertEqual(model.botSections().visible.flatMap(\.bots).map(\.name), ["quiet", "busy", "default"])
        await model.setBotHidden(try bot("g1", "busy"), true)
        XCTAssertEqual(model.botSections().visible.flatMap(\.bots).map(\.name), ["quiet", "default"])
        XCTAssertEqual(model.botSections().hidden.map(\.name), ["busy"])
        XCTAssertEqual(fake.metaPatches.map(\.0), ["g1/quiet", "g1/busy"])
        XCTAssertEqual([fake.metaPatches[0].1.pinned, fake.metaPatches[1].1.hidden], [true, true])

        // A write the gateway did not take is put back.
        fake.metaOutcome = .failed
        await model.setBotPinned(try bot("g1", "default"), true)
        XCTAssertFalse(try bot("g1", "default").isPinned)
        XCTAssertNotNil(model.lastError)
    }

    /// Two gateways: one section each, in gateway order (`rosterGatewaySections`).
    func testTwoGatewaysGetOneSectionEach() async throws {
        try await connect("g1", roster: [FakeGatewayClient.profile("default")])
        try await connect("g2", roster: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("scout")])
        // The sidebar shows the active gateway's bots unless it is set to show every gateway.
        let scoped = model.botSections().visible
        XCTAssertEqual(scoped.count, 1)
        XCTAssertEqual(scoped.first?.bots.map(\.gatewayId).allSatisfy { $0 == model.activeGateway?.id }, true)
        model.setSidebarShowsAllGateways(true)
        let sections = model.botSections().visible
        XCTAssertEqual(sections.map(\.title), ["G1", "G2"])
        XCTAssertEqual(sections.last?.bots.map(\.name).sorted(), ["default", "scout"])
    }

    /// Duplicate (`profile-ops.ts:346-415`): `clone_from` under the first free `<name>-N`, and the
    /// look with a "(copy)" title.
    func testDuplicatingABotClonesItsProfileAndLook() async throws {
        try await connect("g1", roster: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("scout", title: "Scout"),
                                         FakeGatewayClient.botProfile("scout-2")])
        await model.duplicateBot(try bot("g1", "scout"))
        XCTAssertEqual(fake.calls("createProfile"), ["createProfile g1 scout-3 clone=scout"])
        XCTAssertEqual(fake.createRequests.first?.description, "about scout", "the description its backend holds now")
        XCTAssertEqual(fake.metaPatches.last?.0, "g1/scout-3")
        XCTAssertEqual(fake.metaPatches.last?.1.title, "Scout (copy)")
    }

    /// Delete asks first, goes over REST (`DELETE /api/profiles/{name}`), closes the bot's tabs and
    /// moves a selection of it to the gateway's default.
    func testDeletingABotAsksFirstThenClosesItsChat() async throws {
        try await connect("g1", roster: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("scout")])
        let scout = try bot("g1", "scout")
        await model.openBotChat(scout)
        model.requestDeleteBot(scout)
        XCTAssertTrue(fake.calls("deleteProfile").isEmpty, "nothing before the yes")
        let confirmation = try XCTUnwrap(model.pendingConfirmation)
        XCTAssertEqual(confirmation.heading, "Delete the bot “Scout”?")
        await model.confirm(confirmation)
        XCTAssertEqual(fake.calls("deleteProfile"), ["deleteProfile g1 scout"])
        XCTAssertFalse(model.tabs.contains { $0.profile == "scout" })
        XCTAssertEqual(model.preferences.selectedBot, "g1::default")
        XCTAssertNil(model.bot("g1::scout"))
    }

    /// A bot whose activity moved past its watermark is unread, unless it is the selected one; a
    /// gateway's first read only seeds (`roster-actions.ts:55-123`).
    func testNewActivityMarksOtherBotsUnreadAfterTheFirstRead() async throws {
        try await connect("g1", roster: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("a", lastActive: 10, canonical: "chat-a"),
                                         FakeGatewayClient.botProfile("b", lastActive: 10, canonical: "chat-b")])
        XCTAssertTrue(model.bots.unread.isEmpty, "old history is never unread")
        model.selectBot(try bot("g1", "a"))
        fake.botRosters["g1"] = BotRoster(profiles: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("a", lastActive: 20, canonical: "chat-a"),
                                                     FakeGatewayClient.botProfile("b", lastActive: 20, canonical: "chat-b")], botModeProtocol: true)
        await model.refreshBotRoster(gatewayId: "g1")
        XCTAssertEqual(model.bots.unread, ["g1::b"])
        model.selectBot(try bot("g1", "b"))
        XCTAssertTrue(model.bots.unread.isEmpty)
    }

    // MARK: - Mode, Routines, palette

    /// Sessions / Bots is a remembered layout choice, with the last selected bot; Routines is a rail
    /// pane only in Bots mode (`plugin.tsx:501-612`), and leaving Bots takes it off.
    func testTheModeAndSelectedBotPersistAndRoutinesShowOnlyInBotsMode() async throws {
        try await connect("g1", roster: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("scout")])
        XCTAssertFalse(model.railPanes.contains(.routines))
        model.setSidebarMode(.bots)
        XCTAssertTrue(model.railPanes.contains(.routines))
        model.selectBot(try bot("g1", "scout"))
        model.showRail(.routines)
        XCTAssertEqual(model.railPane, .routines)
        let reopened = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.path), client: FakeGatewayClient(), defaults: defaults)
        XCTAssertEqual(reopened.preferences, WorkspacePreferences(inspectorVisible: true, railPane: .routines, sidebarMode: .bots, selectedBot: "g1::scout"))
        reopened.shutdown()
        model.setSidebarMode(.sessions)
        XCTAssertEqual(model.railPane, .details)
        XCTAssertFalse(model.railPanes.contains(.routines))
    }

    /// The Routines pane follows the bot (`cron.manage list`, scoped), toggles with pause / resume,
    /// and removes only after the confirmation sheet.
    func testRoutinesLoadForTheBotAndDeleteAsksFirst() async throws {
        try await connect("g1", roster: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("scout")])
        fake.storedRoutines["g1/scout"] = [RoutineJob(jobId: "j1", name: "Digest", schedule: "every day", enabled: true, state: "scheduled",
                                                      nextRunAt: nil, lastRunAt: nil, lastStatus: nil, promptPreview: "x", deliver: nil, model: nil,
                                                      workdir: nil, repeat: nil, pausedReason: nil, lastFireError: nil, lastDeliveryError: nil)]
        model.setSidebarMode(.bots)
        let scout = try bot("g1", "scout")
        model.selectBot(scout)
        XCTAssertEqual(model.routinesOwner?.id, "g1::scout")
        await model.loadRailPane(.routines)
        XCTAssertEqual(model.bots.routines["g1::scout"]?.value?.map(\.jobId), ["j1"])
        await model.routineAction(scout.scope, jobId: "j1", action: .pause)
        XCTAssertEqual(model.bots.routines["g1::scout"]?.value?.first?.enabled, false)
        model.requestDeleteRoutine(scout, job: try XCTUnwrap(model.bots.routines["g1::scout"]?.value?.first))
        XCTAssertTrue(fake.calls("botRoutineAction").allSatisfy { !$0.hasSuffix("remove") }, "nothing before the yes")
        await model.confirm(try XCTUnwrap(model.pendingConfirmation))
        XCTAssertEqual(fake.calls("botRoutineAction").last, "botRoutineAction g1 scout j1 remove")
        XCTAssertEqual(model.bots.routines["g1::scout"]?.value?.count, 0)
    }

    /// The palette's "New bot…" (`plugin.tsx:738-752`).
    func testThePaletteOffersNewBot() async throws {
        try await connect("g1")
        let item = try XCTUnwrap(model.paletteItems().first { $0.id == "hermes-bots.new-agent" })
        XCTAssertEqual(item.title, "New bot…")
        model.perform(item.action)
        XCTAssertEqual(model.sidebarMode, .bots)
        XCTAssertEqual(model.lastNotice, BotRules.createFirstHint)
    }

    // MARK: - Look

    /// The avatar look kept in `ui_meta` (`avatar.tsx:107-115,1136-1163`, `profile-color.ts`).
    func testTheAvatarLookFollowsDesktopsRules() async {
        let named = RosterBot(gatewayId: "g", gatewayName: "G", profile: FakeGatewayClient.botProfile("scout"))
        XCTAssertTrue(botAvatarShapes().contains(BotRules.appearance(named).shape))
        XCTAssertEqual(BotRules.appearance(named).shape, BotRules.defaultShape(for: "scout"))
        let primary = RosterBot(gatewayId: "g", gatewayName: "G", profile: FakeGatewayClient.profile("default"))
        XCTAssertEqual(BotRules.appearance(primary).shape, "circle", "the primary uses a circle")
        XCTAssertNil(BotRules.profileHue("default"))
        // `hashString("ab")` = 97 * 31 + 98 = 3105 → hue 225.
        XCTAssertEqual(BotRules.profileHue("ab"), 225)
        XCTAssertEqual(BotRules.titleCase("research buddy 2x"), "Research Buddy 2x")
        XCTAssertEqual(BotRules.mentionNameForms("Research Buddy!"), ["research-buddy", "researchbuddy"])
        XCTAssertEqual(BotRules.mentionNameForms("Hermes"), [], "reserved")
    }

    // MARK: - Batch 4 leftover: every sheet waits for a sudo / secret prompt

    /// The project editor, the project folders sheet, the file viewer and the bot editor go through
    /// `opensSheetsNow` like every other sheet, so none covers a waiting sudo / secret prompt.
    func testProjectFileAndBotSheetsWaitWhileASecurePromptShows() async throws {
        try await connect("g1")
        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: nil)
        await eventually("s1 loaded") { model.sessions[ref]?.historyLoaded == true }
        model.apply(.session(ref, .sudoRequested(prompt: SudoPrompt(requestId: "srq-1", command: "sudo ls", replayed: false))))
        XCTAssertNotNil(model.presentedSecureInput)
        let scope = ProfileScope(gatewayId: "g1", profile: "default")
        model.requestProjectEditor(.create(scope))
        model.requestProjectFolders(ProjectFoldersRequest(scope: scope, projectId: "p1", name: "P"))
        model.requestRenameProject(scope, projectId: "p1", name: "P")
        await model.openFile(SessionTarget(ref: ref, profile: "default", title: "t"), path: "/w/a.txt")
        model.requestBotEditor(.create(gatewayId: "g1"))
        XCTAssertNil(model.projectEditor)
        XCTAssertNil(model.projectFolders)
        XCTAssertNil(model.renameRequest)
        XCTAssertNil(model.rail.openFile)
        XCTAssertNil(model.bots.editor)
        await model.respondSecureInput(try XCTUnwrap(model.presentedSecureInput), value: "")
        model.requestProjectEditor(.create(scope))
        XCTAssertNotNil(model.projectEditor, "after the prompt is answered the sheet opens")
    }

    // MARK: - Batch 5 review fixes

    /// Review P2-1: "Create bot" opens the new chat through the one entry point, so a click on the
    /// new row while that open is on its way joins it: one find-or-create, one intro
    /// (`createCanonicalChat`'s in-flight map, `canonical-chat.ts:38-40,483-515`).
    func testAClickWhileANewBotsChatOpensJoinsThatOpen() async throws {
        try await connect("g1")
        fake.openBotChatDelay = .milliseconds(300)
        let creating = Task { await model.createBot(BotForm(gatewayId: "g1", name: "scout")) }
        await eventually("the create's open started") { fake.calls("openBotChat").count == 1 }
        await model.openBotChat(RosterBot(gatewayId: "g1", gatewayName: "G1", profile: FakeGatewayClient.botProfile("scout")))
        _ = await creating.value
        XCTAssertEqual(fake.calls("openBotChat").count, 1, "the click joined the create's open")
        XCTAssertEqual(fake.calls("submitPrompt"), ["submitPrompt botchat-scout Hey, tell me about yourself!"], "one intro")
    }

    /// Review P2-3: `/new` in any Bot Chat becomes `/compact`, not only in the selected bot's (split
    /// panes show two chats; desktop has one on screen, `plugin.tsx:774-803`).
    func testNewInABotChatThatIsNotTheSelectedBotsStillCompacts() async throws {
        try await connect("g1", roster: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("scout", canonical: "chat-s"),
                                         FakeGatewayClient.botProfile("writer", canonical: "chat-w")])
        fake.botChats = ["g1/scout": "chat-s", "g1/writer": "chat-w"]
        await model.openBotChat(try bot("g1", "scout"))
        let scoutTab = try XCTUnwrap(model.selectedTabId)
        await model.openBotChat(try bot("g1", "writer"))
        XCTAssertEqual(model.preferences.selectedBot, "g1::writer")
        await model.submit("/new", in: scoutTab)
        XCTAssertEqual(fake.calls("compressSession"), ["compressSession chat-s focus=-"])
        XCTAssertEqual(model.tabs.count, 2, "no new session")
    }

    /// Review P3-3: one model-owned poller for every Bots pane (one per window), reading nothing
    /// while the app is inactive and stopping with the last pane.
    func testTheRosterPollIsSharedAndWaitsWhileTheAppIsInactive() async throws {
        try await connect("g1")
        model.botsPaneShown(true)
        model.botsPaneShown(true)
        XCTAssertTrue(model.isPollingBotRosters)
        model.setAppActive(false)
        let before = fake.calls("botRoster").count
        await model.botPollTick()
        XCTAssertEqual(fake.calls("botRoster").count, before, "nothing read while inactive")
        model.setAppActive(true)
        await eventually("read on becoming active") { fake.calls("botRoster").count > before }
        model.botsPaneShown(false)
        XCTAssertTrue(model.isPollingBotRosters, "another pane is still shown")
        model.botsPaneShown(false)
        XCTAssertFalse(model.isPollingBotRosters)
        let after = fake.calls("botRoster").count
        await model.botPollTick()
        XCTAssertEqual(fake.calls("botRoster").count, after, "no pane shown, nothing read")
    }

    /// Review P3-4: with every roster read failing, a send with an `@word` waits for one roster read
    /// at most once per window, not on every send.
    func testAColdRosterIsReadAtMostOnceForSeveralSends() async throws {
        fake.fail["botRoster"] = .Unavailable(message: "profiles.list timed out")
        try model.addGateway(GatewayConfig(
            id: "g1", name: "G1", endpoint: "wss://gw.example/api/ws", authToken: nil, operatorName: "ops", isActive: false,
            mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil, credentialKind: "session_token"
        ))
        await eventually("roster failed") { model.bots.rosters["g1"]?.error != nil }
        let before = fake.calls("botRoster").count
        model.newSession(gatewayId: "g1", profile: "default")
        let tab = try XCTUnwrap(model.selectedTabId)
        await model.submit("look at @src/main.rs", in: tab)
        await model.submit("and @docs/readme.md", in: tab)
        XCTAssertEqual(fake.calls("botRoster").count - before, 1, "one cold read for both sends")
        XCTAssertEqual(fake.calls("submitPrompt").count, 2)
    }

    /// Review P3-5: the same backend added twice (one `install_id`) lists its bots once.
    func testTheSameBackendAddedTwiceListsItsBotsOnce() async throws {
        let profiles = [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("scout")]
        fake.botRosters["g2"] = BotRoster(profiles: profiles, botModeProtocol: true, installId: "inst-same")
        fake.botRosters["g1"] = BotRoster(profiles: profiles, botModeProtocol: true, installId: "inst-same")
        try await connect("g1")
        try await connect("g2")
        XCTAssertEqual(Set(model.botRoster.map(\.gatewayId)).count, 1, "\(model.botRoster.map(\.id))")
        XCTAssertEqual(model.botRoster.count, 2)
    }

    /// Review P3-10 (and P1-1's app half): `session.reclaimed` for an open Bot Chat whose lineage tip
    /// moved re-points the open tab at the new tip in place (`plugin.tsx:688-699`), without
    /// selecting anything else.
    func testAReclaimedBotChatFollowsItsNewTipInPlace() async throws {
        try await connect("g1", roster: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("scout", canonical: "chat-1")])
        fake.botChats["g1/scout"] = "chat-1"
        await model.openBotChat(try bot("g1", "scout"))
        let tabId = try XCTUnwrap(model.selectedTabId)
        await eventually("initial tip loaded") {
            model.sessions[SessionRef(gatewayId: "g1", sessionId: "chat-1")]?.historyLoaded == true
        }
        fake.botChats["g1/scout"] = "chat-2"
        model.apply(.gateway(gatewayId: "g1", type: "session.reclaimed", payloadJson: #"{"session_id":"rt-9","stored_session_id":"chat-1"}"#))
        await eventually("tab follows the tip") { model.tab(tabId)?.sessionId == "chat-2" }
        XCTAssertEqual(model.selectedTabId, tabId)
        XCTAssertEqual(fake.calls("openBotChat").last, "openBotChat g1 scout pointer=chat-1 create=false", "a background reopen never mints")
        await eventually("new tip attached") { fake.calls("resumeSession").last == "resumeSession g1 chat-2" }
        await eventually("old tip detached") { fake.calls("closeSession").contains("closeSession g1 chat-1") }
        XCTAssertEqual(model.botForChat(SessionRef(gatewayId: "g1", sessionId: "chat-2"))?.id, "g1::scout")
    }

    /// Directly exercises `retargetTabs`'s stale-resume fence when `session.reclaimed` lands while
    /// the old tip's `resumeSession` is still in flight.
    func testRetargetTabsFencesStaleInFlightResumeForOldTip() async throws {
        final class ResumeGate: @unchecked Sendable {
            private let lock = NSLock()
            private var continuation: CheckedContinuation<Void, Never>?
            private var hits = 0

            var isWaiting: Bool { lock.withLock { continuation != nil } }

            func waitFirstOnly() async {
                let first: Bool = lock.withLock {
                    hits += 1
                    return hits == 1
                }
                guard first else { return }
                await withCheckedContinuation { c in lock.withLock { continuation = c } }
            }

            func release() {
                let c: CheckedContinuation<Void, Never>? = lock.withLock {
                    let current = continuation
                    continuation = nil
                    return current
                }
                c?.resume()
            }
        }

        try await connect("g1", roster: [FakeGatewayClient.profile("default"), FakeGatewayClient.botProfile("scout", canonical: "chat-1")])
        fake.botChats["g1/scout"] = "chat-1"
        let gate = ResumeGate()
        fake.resumeSessionGate = { @Sendable in await gate.waitFirstOnly() }

        await model.openBotChat(try bot("g1", "scout"))
        let tabId = try XCTUnwrap(model.selectedTabId)
        await eventually("old tip resume held at gate") { gate.isWaiting }

        fake.botChats["g1/scout"] = "chat-2"
        model.apply(.gateway(gatewayId: "g1", type: "session.reclaimed", payloadJson: #"{"session_id":"rt-9","stored_session_id":"chat-1"}"#))
        await eventually("tab retargeted to new tip while old resume still in flight") {
            model.tab(tabId)?.sessionId == "chat-2"
                && model.sessions[SessionRef(gatewayId: "g1", sessionId: "chat-2")]?.historyLoaded == true
        }

        // Releasing the stale `chat-1` resume must not resurrect `sessions[chat-1]` or clobber `chat-2`.
        gate.release()
        try? await Task.sleep(for: .milliseconds(30))
        XCTAssertNil(model.sessions[SessionRef(gatewayId: "g1", sessionId: "chat-1")], "stale resume must not resurrect old tip")
        XCTAssertEqual(model.tab(tabId)?.sessionId, "chat-2")
        XCTAssertEqual(model.sessions[SessionRef(gatewayId: "g1", sessionId: "chat-2")]?.historyLoaded, true)
    }

    /// Review P3-7: an image that could not be drawn is refused, never sent as a PNG it is not; one
    /// over the owner's 2 MB is refused too.
    func testAnAvatarThatCannotBeDrawnOrIsTooLargeIsRefused() async {
        XCTAssertEqual(BotAvatarImage.pick(png: nil), .unreadable)
        XCTAssertEqual(BotAvatarImage.pick(png: Data("GIF89a".utf8)), .unreadable)
        let png = Data([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A])
        XCTAssertEqual(BotAvatarImage.pick(png: png + Data(count: BotAvatarImage.maxBytes)), .tooLarge)
        XCTAssertEqual(BotAvatarImage.pick(png: png), .image(dataUrl: "data:image/png;base64," + png.base64EncodedString()))
    }

    /// Unused bots (notably `@hermes` on the `default` profile) must ignore regular Sessions-mode
    /// conversations (`lastSession`) in their row subtitle, ordering, search, and unread state.
    func testUnusedBotIgnoresRegularLastSessionInBotsView() async throws {
        try await connect("g1", roster: [
            FakeGatewayClient.botProfile("default", lastSessionActive: 900, lastSessionPreview: "Latest normal session"),
            FakeGatewayClient.botProfile("scout", lastActive: 100, canonical: "chat-scout", preview: "Bot reply\n  second line",
                                         lastSessionActive: 950, lastSessionPreview: "Unrelated scout CLI")
        ])

        let hermes = try bot("g1", "default")
        let scout = try bot("g1", "scout")
        XCTAssertNil(hermes.activitySession)
        XCTAssertEqual(BotRules.subtitle(hermes), "@hermes")
        XCTAssertEqual(BotRules.subtitle(scout), "@scout · Bot reply second line")
        XCTAssertEqual(model.botSections().visible.flatMap(\.bots).map(\.name), ["scout", "default"])
        XCTAssertTrue(BotRules.filter([hermes, scout], query: "Latest normal", focusedGatewayId: "g1").isEmpty)
        XCTAssertTrue(BotRules.filter([hermes, scout], query: "CLI", focusedGatewayId: "g1").isEmpty)

        // Activity on `default`'s regular Session never marks `@hermes` unread in Bots view.
        fake.botRosters["g1"] = BotRoster(profiles: [
            FakeGatewayClient.botProfile("default", lastSessionActive: 1200, lastSessionPreview: "Newer normal session"),
            FakeGatewayClient.botProfile("scout", lastActive: 100, canonical: "chat-scout", preview: "Bot reply")
        ], botModeProtocol: true)
        await model.refreshBotRoster(gatewayId: "g1")
        XCTAssertTrue(model.bots.unread.isEmpty)
        XCTAssertEqual(BotRules.subtitle(try bot("g1", "default")), "@hermes")
    }
}
