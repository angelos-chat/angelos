import Foundation
import HermesCore
import XCTest
@testable import Angelos

@MainActor
final class DraftChatTests: XCTestCase {
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!
    private var tempDir: URL!
    private var defaults: UserDefaults!
    private var suite: String!

    override func setUp() async throws {
        tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("angelos-draft-tests-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
        suite = "hermes-draft-tests-\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suite)
        fake = FakeGatewayClient()
        model = HermesAppModel(
            manager: try MultiGatewayManager(configDir: tempDir.appendingPathComponent("config").path),
            client: fake, defaults: defaults
        )
        model.localDraftStore = LocalDraftStore(directory: tempDir)
        try model.addGateway(GatewayConfig(
            id: "g1", name: "G1", endpoint: "wss://gw.example/api/ws", authToken: nil, operatorName: "ops", isActive: false,
            mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil, credentialKind: "session_token"
        ))
        for _ in 0..<400 where !model.isConnected("g1") { try? await Task.sleep(for: .milliseconds(5)) }
        XCTAssertTrue(model.isConnected("g1"))
    }

    override func tearDown() async throws {
        model.shutdown()
        defaults.removePersistentDomain(forName: suite)
        if let tempDir {
            try? FileManager.default.removeItem(at: tempDir)
        }
    }

    func testNewSessionOpensDraftWithoutCreateAndFirstSendCreatesWithProject() async throws {
        let project = ProjectNode(
            id: "proj-1", label: "Nimbus", path: "/srv/nimbus", color: nil, icon: nil,
            isAuto: false, isNoProject: false, sessionCount: 0, lastActive: 500, sessionIds: []
        )
        model.newSession(in: project, scope: ProfileScope(gatewayId: "g1", profile: "marketing"))
        let tabId = try XCTUnwrap(model.selectedTabId)
        XCTAssertNil(model.tab(tabId)?.sessionId)
        XCTAssertEqual(model.tab(tabId)?.projectId, "proj-1")
        XCTAssertEqual(model.tab(tabId)?.projectLabel, "Nimbus")
        XCTAssertTrue(fake.calls.filter { $0.hasPrefix("createSession") }.isEmpty)

        model.setDraft("Ship landing page", for: tabId)
        let ok = await model.submit("Ship landing page", in: tabId)
        XCTAssertTrue(ok)
        XCTAssertEqual(fake.calls.filter { $0.hasPrefix("createSession") }.count, 1)
        XCTAssertNotNil(model.tab(tabId)?.sessionId)
        XCTAssertTrue(model.draftJustPromoted.contains(tabId))
    }

    func testSubmitFailureKeepsTextAndRetryDoesNotCreateTwice() async throws {
        model.newSession(gatewayId: "g1", profile: "default")
        let tabId = try XCTUnwrap(model.selectedTabId)
        model.setDraft("Keep this text", for: tabId)

        fake.fail["submitPrompt"] = .Rpc(code: 500, message: "boom")
        let firstAttempt = await model.submit("Keep this text", in: tabId)
        XCTAssertFalse(firstAttempt)
        XCTAssertEqual(model.draft(for: tabId), "Keep this text")
        XCTAssertEqual(fake.calls.filter { $0.hasPrefix("createSession") }.count, 1)
        if case .failed(let step, let sid, _) = model.draftPhases[tabId] {
            XCTAssertEqual(step, .submit)
            XCTAssertNotNil(sid)
        } else {
            XCTFail("Expected failed DraftPhase with retained sessionId")
        }

        // Retry after submit recovers: must NOT call createSession a second time.
        fake.fail["submitPrompt"] = nil
        let retryAttempt = await model.submit("Keep this text", in: tabId)
        XCTAssertTrue(retryAttempt)
        XCTAssertEqual(fake.calls.filter { $0.hasPrefix("createSession") }.count, 1)
        XCTAssertEqual(model.draft(for: tabId), "")
    }

    /// A first message whose receipt was lost: "maybe sent", on a chat that is still a draft.
    private func sendLosingTheReceipt(_ text: String) async throws -> HermesAppModel.ChatTab.ID {
        model.newSession(gatewayId: "g1", profile: "default")
        let tabId = try XCTUnwrap(model.selectedTabId)
        model.setDraft(text, for: tabId)
        fake.fail["submitPrompt"] = .Connection(message: "connection closed")
        let sent = await model.submit(text, in: tabId)
        XCTAssertFalse(sent)
        XCTAssertEqual(model.draft(for: tabId), text, "the text stays for another try")
        XCTAssertTrue(model.lastError?.contains("may have already been sent") == true, model.lastError ?? "no error")
        fake.fail["submitPrompt"] = nil
        return tabId
    }

    func testRetryDoesNotSendAgainWhenTheGatewayHasTheFirstMessage() async throws {
        let tabId = try await sendLosingTheReceipt("Ship it")
        fake.resumeText = "Ship it"

        let retry = await model.submit("Ship it", in: tabId)
        XCTAssertTrue(retry)
        XCTAssertEqual(fake.calls("submitPrompt").count, 1, "only the first try went out")
        XCTAssertNil(model.draftPhases[tabId], "the draft is the live chat it started")
        XCTAssertEqual(model.draft(for: tabId), "")
        XCTAssertTrue(model.draftRows(for: "g1").isEmpty)
        let ref = try XCTUnwrap(model.tab(tabId)?.ref)
        XCTAssertEqual(userTexts(ref), ["Ship it"])
    }

    func testRetrySendsWhenTheGatewayNeverGotTheFirstMessage() async throws {
        let tabId = try await sendLosingTheReceipt("Ship it")
        fake.resumeEmpty = true

        let retry = await model.submit("Ship it", in: tabId)
        XCTAssertTrue(retry)
        XCTAssertEqual(fake.calls("submitPrompt").count, 2)
        XCTAssertEqual(fake.calls("createSession").count, 1)
    }

    private func started(_ text: String) -> PendingSubmission {
        PendingSubmission(admissionId: "a1", status: "started", text: text, inputId: nil, controls: [])
    }

    func testRetryFindsTheFirstMessageAmongStartedPromptsButNotAnEditedOne() async throws {
        let running = try await sendLosingTheReceipt("Ship it")
        fake.resumeEmpty = true
        fake.resumePending = [started("Ship it")]
        let retry = await model.submit("Ship it", in: running)
        XCTAssertTrue(retry)
        XCTAssertEqual(fake.calls("submitPrompt").count, 1)
        XCTAssertEqual(userTexts(try XCTUnwrap(model.tab(running)?.ref)), ["Ship it"], "shown although the transcript has no row yet")

        let edited = try await sendLosingTheReceipt("Ship that")
        fake.resumePending = [started("Ship that")]
        model.setDraft("Ship that tomorrow", for: edited)
        let other = await model.submit("Ship that tomorrow", in: edited)
        XCTAssertTrue(other)
        XCTAssertEqual(fake.calls("submitPrompt").last?.hasSuffix("Ship that tomorrow"), true, "another message is sent")
        XCTAssertEqual(fake.calls("submitPrompt").count, 3)
    }

    /// Two receipts lost in one turn: the turn that runs is the first text's, not the second's.
    func testARunningTurnOfAnEarlierTextIsNotTheEditedMessage() async throws {
        let tabId = try await sendLosingTheReceipt("A")
        fake.resumeEmpty = true
        fake.resumePending = [started("A")]
        model.setDraft("B", for: tabId)
        fake.fail["submitPrompt"] = .Connection(message: "connection closed")
        let second = await model.submit("B", in: tabId)
        XCTAssertFalse(second)
        fake.fail["submitPrompt"] = nil

        let third = await model.submit("B", in: tabId)
        XCTAssertTrue(third)
        XCTAssertEqual(fake.calls("submitPrompt").count, 3, "the gateway never had B")
    }

    func testRetryKnowsAMessageWithAPictureByItsStoredForm() async throws {
        model.newSession(gatewayId: "g1", profile: "default")
        let tabId = try XCTUnwrap(model.selectedTabId)
        model.addAttachment(ComposerAttachment(filename: "shot.png", data: Data([1, 2, 3]), mime: "image/png"), to: tabId)
        fake.fail["submitPrompt"] = .Connection(message: "connection closed")
        let sent = await model.submit("Summarise this", in: tabId)
        XCTAssertFalse(sent)
        fake.fail["submitPrompt"] = nil
        fake.resumeText = "Summarise this\n\n[Image attached at: /srv/uploads/shot.png]\n[screenshot]"

        let retry = await model.submit("Summarise this", in: tabId)
        XCTAssertTrue(retry)
        XCTAssertEqual(fake.calls("submitPrompt").count, 1)
        XCTAssertEqual(fake.calls("attachImage").count, 1)
        XCTAssertNil(model.attachments[tabId])
        XCTAssertEqual(userTexts(try XCTUnwrap(model.tab(tabId)?.ref)).count, 1)
    }

    /// A picture added after the lost receipt was in no earlier try: it must go out.
    func testAPictureAddedAfterTheLostReceiptIsSent() async throws {
        let tabId = try await sendLosingTheReceipt("Look at this")
        fake.resumeText = "Look at this"
        model.addAttachment(ComposerAttachment(filename: "late.png", data: Data([1, 2, 3]), mime: "image/png"), to: tabId)

        let retry = await model.submit("Look at this", in: tabId)
        XCTAssertTrue(retry)
        XCTAssertEqual(fake.attachedImages.map(\.filename), ["late.png"])
        XCTAssertEqual(fake.calls("submitPrompt").count, 2)
    }

    /// The picture's own first try fails after its upload. The earlier text is in the chat, but
    /// without the picture: the third try must send it, whether the second was refused or lost.
    func testAPictureAddedAfterTheLostReceiptIsSentAlsoWhenItsOwnFirstTryFails() async throws {
        for failure in [HermesError.Rpc(code: 500, message: "boom"), .Connection(message: "connection closed")] {
            fake.attachedImages = []
            let tabId = try await sendLosingTheReceipt("Look at this")
            fake.resumeText = "Look at this"
            model.addAttachment(ComposerAttachment(filename: "late.png", data: Data([1, 2, 3]), mime: "image/png"), to: tabId)
            fake.fail["submitPrompt"] = failure
            let second = await model.submit("Look at this", in: tabId)
            XCTAssertFalse(second)
            XCTAssertEqual(model.attachments[tabId]?.count, 1)
            fake.fail["submitPrompt"] = nil
            let before = fake.calls("submitPrompt").count

            let third = await model.submit("Look at this", in: tabId)
            XCTAssertTrue(third)
            XCTAssertEqual(fake.calls("submitPrompt").count, before + 1, "\(failure)")
            XCTAssertEqual(fake.attachedImages.map(\.filename), ["late.png"], "uploaded once, kept for the retry")
        }
    }

    /// A corrected file can have the name and the size of the one that went out.
    func testAReplacedFileOfTheSameNameAndSizeIsSent() async throws {
        model.newSession(gatewayId: "g1", profile: "default")
        let tabId = try XCTUnwrap(model.selectedTabId)
        model.addAttachment(ComposerAttachment(filename: "port.png", data: Data("8080".utf8), mime: "image/png"), to: tabId)
        fake.fail["submitPrompt"] = .Connection(message: "connection closed")
        let first = await model.submit("Use this", in: tabId)
        XCTAssertFalse(first)
        fake.fail["submitPrompt"] = nil
        fake.resumeText = "Use this\n\n[Image attached at: /srv/port.png]"
        model.removeAttachment(try XCTUnwrap(model.attachments[tabId]?.first?.id), from: tabId)
        model.addAttachment(ComposerAttachment(filename: "port.png", data: Data("8081".utf8), mime: "image/png"), to: tabId)

        let second = await model.submit("Use this", in: tabId)
        XCTAssertTrue(second)
        XCTAssertEqual(fake.attachedImages.last?.contentBase64, Data("8081".utf8).base64EncodedString())
        XCTAssertEqual(fake.calls("submitPrompt").count, 2)
    }

    func testAPromptIsCountedOnceWhileItsTurnRunsOrIsRecovered() async {
        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        func copies(_ rows: [String], _ status: String) -> Int {
            var state = SessionState(ref: ref, profile: "default")
            for row in rows { state.appendUserMessage(row, operatorName: nil, attachments: []) }
            state.pending = [PendingSubmission(admissionId: "a1", status: status, text: "Look", inputId: nil, controls: [])]
            let found = state.copies(of: "Look")
            return found.written + found.waiting
        }
        XCTAssertEqual(copies([], "started"), 1)
        XCTAssertEqual(copies(["Look"], "started"), 1)
        XCTAssertEqual(copies(["Look"], "unknown"), 1, "recovered after the gateway's restart")
        XCTAssertEqual(copies(["Look", "[System: Your previous response was truncated]"], "started"), 1)
        XCTAssertEqual(copies(["Look"], "queued"), 2)
        XCTAssertEqual(copies(["Look"], "terminal"), 1)
    }

    func testARestartStillKnowsTheTryWhoseReceiptWasLost() async throws {
        let tabId = try await sendLosingTheReceipt("Survive the restart")
        XCTAssertEqual(model.persistedDrafts.values.first?.lastTry, DraftTry(text: "Survive the restart", files: [], copiesBefore: 0))
        let recordId = try XCTUnwrap(model.draftRows(for: "g1").first?.id)
        model.closeTab(tabId)
        XCTAssertNil(model.draftTries[tabId])

        fake.resumeText = "Survive the restart"
        let reopened = try XCTUnwrap(model.reopenDraft(id: recordId))
        let retry = await model.submit("Survive the restart", in: reopened)
        XCTAssertTrue(retry)
        XCTAssertEqual(fake.calls("submitPrompt").count, 1)
        XCTAssertTrue(model.draftRows(for: "g1").isEmpty)
    }

    /// A slash command makes the session before the first message: a retry must look there too.
    func testRetryLooksForTheMessageInASessionASlashCommandMade() async throws {
        model.newSession(gatewayId: "g1", profile: "default")
        let tabId = try XCTUnwrap(model.selectedTabId)
        _ = await model.submit("/usage", in: tabId)
        XCTAssertNotNil(model.tab(tabId)?.sessionId)
        XCTAssertEqual(model.draftPhases[tabId], .draft)

        model.setDraft("Hello there", for: tabId)
        fake.fail["submitPrompt"] = .Connection(message: "connection closed")
        let sent = await model.submit("Hello there", in: tabId)
        XCTAssertFalse(sent)
        fake.fail["submitPrompt"] = nil
        fake.resumeText = "Hello there"
        let retry = await model.submit("Hello there", in: tabId)
        XCTAssertTrue(retry)
        XCTAssertEqual(fake.calls("submitPrompt").count, 1)
        XCTAssertEqual(fake.calls("createSession").count, 1)
    }

    func testStoredFormsOfAMessage() async {
        XCTAssertTrue(SessionState.carries("Summarise", "Summarise "))
        XCTAssertTrue(SessionState.carries("@file:a.pdf\n\nSummarise\n\n--- Attached Context ---\n\nlong", "Summarise"))
        XCTAssertFalse(SessionState.carries("Do not summarise", "summarise"))
        XCTAssertFalse(SessionState.carries("ok then", "ok"))
    }

    func testRetryThatCannotReadTheChatSendsNothing() async throws {
        let tabId = try await sendLosingTheReceipt("Ship it")
        fake.fail["resumeSession"] = .Rpc(code: 500, message: "boom")

        let retry = await model.submit("Ship it", in: tabId)
        XCTAssertFalse(retry)
        XCTAssertEqual(fake.calls("submitPrompt").count, 1)
        XCTAssertEqual(model.draft(for: tabId), "Ship it")
        guard case .failed(.submit, _, _) = model.draftPhases[tabId] else { return XCTFail("still a draft to retry") }
    }

    private func userTexts(_ ref: SessionRef) -> [String] {
        (model.sessions[ref]?.entries ?? []).compactMap { entry in
            guard case .message(let message) = entry, message.role == .user else { return nil }
            return message.text
        }
    }

    func testLeavingEmptyDraftDoesNotReadNeighbour() async throws {
        model.openSession(gatewayId: "g1", sessionId: "target", profile: "default", title: nil)
        let target = try XCTUnwrap(model.selectedTabId)
        model.openSession(gatewayId: "g1", sessionId: "other", profile: "default", title: nil)
        let other = try XCTUnwrap(model.selectedTab?.ref)
        model.newSession(gatewayId: "g1")
        let empty = try XCTUnwrap(model.selectedTabId)
        model.apply(.session(other, .messageComplete(text: "reply", status: "complete", reasoning: nil, error: nil)))
        XCTAssertEqual(model.sessions[other]?.unread, true)

        model.select(target)
        XCTAssertEqual(model.selectedTabId, target)
        XCTAssertNil(model.tab(empty))
        XCTAssertEqual(model.sessions[other]?.unread, true)
    }

    func testEmptyDraftVanishesOnLeaveWhileNonEmptyPersistsAndExpires() async throws {
        let now = Date(timeIntervalSince1970: 1_700_000_000)
        model.newSession(gatewayId: "g1", profile: "default")
        let emptyId = try XCTUnwrap(model.selectedTabId)
        model.leaveDraft(emptyId, now: now)
        XCTAssertNil(model.tab(emptyId))
        XCTAssertTrue(model.draftRows(for: "g1", now: now).isEmpty)

        model.newSession(gatewayId: "g1", profile: "ops", projectId: "p1", projectLabel: "Nimbus")
        let nonEmptyId = try XCTUnwrap(model.selectedTabId)
        model.setDraft("Audit alerts", for: nonEmptyId)
        model.leaveDraft(nonEmptyId, now: now)

        let rows = model.draftRows(for: "g1", now: now)
        XCTAssertEqual(rows.count, 1)
        XCTAssertEqual(rows[0].title, "New chat · draft")
        XCTAssertEqual(rows[0].subtitle, "ops / Nimbus · on this device")
        XCTAssertEqual(rows[0].preview, "Audit alerts")

        // After 7 days, draft expires and is omitted.
        let expiredNow = Date(timeIntervalSince1970: now.timeIntervalSince1970 + Double(draftTtlSecs()))
        XCTAssertTrue(model.draftRows(for: "g1", now: expiredNow).isEmpty)

        // Discard removes immediately.
        model.discardDraft(id: rows[0].id)
        XCTAssertTrue(model.draftRows(for: "g1", now: now).isEmpty)
    }

    func testRestartAfterCreateResumesWithoutSecondCreateAndSkipsReupload() async throws {
        let store = LocalDraftStore(directory: tempDir)
        model.localDraftStore = store

        model.newSession(gatewayId: "g1", profile: "default")
        let tabId = try XCTUnwrap(model.selectedTabId)
        model.addAttachment(ComposerAttachment(filename: "shot.png", data: Data([1, 2, 3, 4]), mime: "image/png"), to: tabId)
        model.setDraft("Survive restart", for: tabId)

        fake.fail["submitPrompt"] = .Rpc(code: 500, message: "boom")
        let first = await model.submit("Survive restart", in: tabId)
        XCTAssertFalse(first)
        XCTAssertEqual(fake.calls("createSession").count, 1)
        XCTAssertEqual(fake.calls("attachImage").count, 1)

        // Cold restart: fresh HermesAppModel reading the same LocalDraftStore in init.
        let fake2 = FakeGatewayClient()
        let defaults2 = UserDefaults(suiteName: "hermes-draft-tests-restart-\(UUID().uuidString)")!
        let model2 = HermesAppModel(
            manager: try MultiGatewayManager(configDir: tempDir.appendingPathComponent("config-2").path),
            client: fake2,
            defaults: defaults2,
            localDraftStore: store
        )
        defer { model2.shutdown() }
        try model2.addGateway(GatewayConfig(
            id: "g1", name: "G1", endpoint: "wss://gw.example/api/ws", authToken: nil, operatorName: "ops", isActive: false,
            mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil, credentialKind: "session_token"
        ))
        for _ in 0..<400 where !model2.isConnected("g1") { try? await Task.sleep(for: .milliseconds(5)) }
        XCTAssertTrue(model2.isConnected("g1"))

        let rows = model2.draftRows(for: "g1")
        XCTAssertEqual(rows.count, 1)
        let reopenedId = try XCTUnwrap(model2.reopenDraft(id: rows[0].id))
        XCTAssertEqual(model2.tab(reopenedId)?.sessionId, "created-1")
        XCTAssertEqual(model2.attachments[reopenedId]?.count, 1)
        if case .failed(let step, let sid, _) = model2.draftPhases[reopenedId] {
            XCTAssertEqual(step, .submit)
            XCTAssertEqual(sid, "created-1")
        } else {
            XCTFail("Expected restored failed phase with created sessionId")
        }

        let retry = await model2.submit("Survive restart", in: reopenedId)
        XCTAssertTrue(retry, "calls: \(fake2.calls) phase: \(String(describing: model2.draftPhases[reopenedId])) tab: \(String(describing: model2.tab(reopenedId)))")
        XCTAssertEqual(fake2.calls("createSession").count, 0)
        XCTAssertEqual(fake2.calls("attachImage").count, 0)
        XCTAssertEqual(fake2.calls("submitPrompt").count, 1)
    }

    func testDoubleSendWhileCreateInFlightCreatesOnlyOneSession() async throws {
        model.newSession(gatewayId: "g1", profile: "default")
        let tabId = try XCTUnwrap(model.selectedTabId)
        model.setDraft("Double tap", for: tabId)

        let gate = FakeGatewayClient.ReadGate()
        fake.createSessionGate = { await gate.wait() }

        let t1 = Task { @MainActor in await model.submit("Double tap", in: tabId) }
        for _ in 0..<200 where !gate.isWaiting { try? await Task.sleep(for: .milliseconds(2)) }
        let original = model.tab(tabId)
        model.setDraftProfile("other", tabId: tabId)
        model.setDraftModel(tabId, model: "changed", provider: nil)
        model.setDraftReasoning(tabId, effort: "high")
        model.setDraftFast(tabId, enabled: true)
        XCTAssertEqual(model.tab(tabId), original)
        let t2 = Task { @MainActor in await model.submit("Double tap", in: tabId) }
        let r2 = await t2.value
        gate.open()
        let r1 = await t1.value

        XCTAssertTrue(r1)
        XCTAssertFalse(r2)
        XCTAssertEqual(fake.calls("createSession").count, 1)
    }

    func testRemovingGatewayPurgesPersistedDraftsAndAttachments() async throws {
        model.newSession(gatewayId: "g1", profile: "default")
        let tabId = try XCTUnwrap(model.selectedTabId)
        model.addAttachment(ComposerAttachment(filename: "pic.png", data: Data([7, 8, 9]), mime: "image/png"), to: tabId)
        model.setDraft("Going away", for: tabId)
        model.leaveDraft(tabId)
        XCTAssertEqual(model.draftRows(for: "g1").count, 1)
        let recordId = try XCTUnwrap(model.draftRows(for: "g1").first?.id)

        try model.removeGateway(id: "g1")
        XCTAssertTrue(model.draftRows(for: "g1").isEmpty)
        XCTAssertTrue(model.persistedDrafts.isEmpty)
        if let root = model.localDraftStore.attachmentsRootURL {
            XCTAssertFalse(FileManager.default.fileExists(atPath: root.appendingPathComponent(recordId).path))
        }
    }
}
