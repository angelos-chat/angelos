import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// Typed slash commands follow the core's registry: the app's own actions, pickers, gateway runs
/// (`slash.exec`) and commands with no surface here.
@MainActor
final class SlashCommandTests: XCTestCase {
    private var configDir: URL!
    private var suite: String!
    private var defaults: UserDefaults!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-slash-tests-\(UUID().uuidString)"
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

    /// A connected gateway with session `s1` open; its tab's id.
    private func openSession() async throws -> (SessionRef, HermesAppModel.ChatTab.ID) {
        try model.addGateway(GatewayConfig(
            id: "g1", name: "G1", endpoint: "wss://gw.example/api/ws", authToken: nil, operatorName: "ops", isActive: false,
            mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil, sshRemotePort: nil, credentialKind: "session_token"
        ))
        await eventually("connected") { model.isConnected("g1") }
        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        model.openSession(gatewayId: "g1", sessionId: "s1", profile: "default", title: nil)
        await eventually("s1 loaded") { model.sessions[ref]?.historyLoaded == true }
        return (ref, try XCTUnwrap(model.tabs.first { $0.ref == ref }).id)
    }

    private func notices(_ ref: SessionRef) -> [String] {
        model.sessions[ref]?.entries.compactMap { entry -> String? in if case .notice(let n) = entry { n.text } else { nil } } ?? []
    }

    private func userMessages(_ ref: SessionRef) -> [String] {
        model.sessions[ref]?.entries.compactMap { entry -> String? in
            if case .message(let m) = entry, m.role == .user { m.text } else { nil }
        } ?? []
    }

    func testReplyRetryLeavesStagedFilesAlone() async throws {
        let (ref, tab) = try await openSession()
        let file = ComposerAttachment(filename: "later.txt", data: Data("later".utf8))
        model.addAttachment(file, to: tab)
        await model.retry(model.target(ref, profile: "default", title: nil), in: tab)
        XCTAssertTrue(fake.calls.contains("submitPrompt s1 the undone message"))
        XCTAssertEqual(model.attachments[tab]?.map(\.id), [file.id])
    }

    func testRetryAfterTabRetargetKeepsUndoneTextInOriginalSession() async throws {
        let (ref, tab) = try await openSession()
        let model = try XCTUnwrap(self.model)
        let fake = try XCTUnwrap(self.fake)
        model.setDraft("Later", for: tab)
        fake.resumeSessionGate = { @Sendable in
            fake.resumeSessionGate = nil
            await model.retargetTabs(ref, to: "s2", title: nil)
        }
        await model.retry(model.target(ref, profile: "default", title: nil), in: tab)
        XCTAssertFalse(fake.calls.contains { $0.hasPrefix("submitPrompt ") })
        XCTAssertEqual(model.draft(for: tab), "Later")
        XCTAssertEqual(model.selectedTabId, tab)
        XCTAssertEqual(model.tab(tab)?.ref?.sessionId, "s2")
        XCTAssertEqual(model.lastNotice, "Couldn't resend; the message was undone.")
        XCTAssertTrue(notices(SessionRef(gatewayId: "g1", sessionId: "s2")).isEmpty)

        let recovered = try XCTUnwrap(model.openChat(ref, profile: "default", title: nil))
        model.setDraft("New draft", for: recovered)
        await eventually("original session shows undo notice") {
            self.notices(ref).contains("Couldn't resend; the message was undone.")
        }
        XCTAssertEqual(model.draft(for: recovered), "New draft\nthe undone message")
        XCTAssertEqual(model.draft(for: tab), "Later")
    }

    func testRetryDefiniteResendFailureRestoresDraftButAmbiguousDoesNot() async throws {
        let (ref, tab) = try await openSession()
        let file = ComposerAttachment(filename: "later.txt", data: Data("later".utf8))
        model.addAttachment(file, to: tab)
        model.setDraft("Later", for: tab)
        fake.fail["submitPrompt"] = .Refused(reason: "session_busy", message: "busy")
        await model.retry(model.target(ref, profile: "default", title: nil), in: tab)
        XCTAssertEqual(model.draft(for: tab), "Later\nthe undone message")
        XCTAssertEqual(model.attachments[tab]?.map(\.id), [file.id])
        XCTAssertEqual(model.lastNotice, "Couldn't resend; the message was undone.")
        XCTAssertTrue(notices(ref).contains("Couldn't resend; the message was undone."))

        model.setDraft("", for: tab)
        fake.fail["submitPrompt"] = .Connection(message: "socket dropped")
        await model.retry(model.target(ref, profile: "default", title: nil), in: tab)
        XCTAssertEqual(model.draft(for: tab), "")
    }

    func testTheAppsOwnCommandsRunItsActionsNotSlashExec() async throws {
        let (ref, tab) = try await openSession()
        await model.submit("/undo 2", in: tab)
        XCTAssertTrue(fake.calls.contains("undoTurns s1 2"))
        await model.submit("/retry", in: tab)
        XCTAssertTrue(fake.calls.contains("submitPrompt s1 the undone message"), "the rewound turn's text goes again")
        await model.submit("/compact keep the plan", in: tab)
        XCTAssertTrue(fake.calls.contains("compressSession s1 focus=keep the plan"))
        await model.submit("/title New name", in: tab)
        XCTAssertTrue(fake.calls.contains("renameSession s1 New name"))
        await model.submit("/yolo", in: tab)
        XCTAssertTrue(fake.calls.contains("setApprovalMode off"))
        XCTAssertEqual(model.sessions[ref]?.info.approvalMode, "off")
        await model.submit("/reasoning high", in: tab)
        XCTAssertTrue(fake.calls.contains("setReasoning high"))
        await model.submit("/reasoning loud", in: tab)
        XCTAssertTrue(notices(ref).last?.hasPrefix("“loud” is not a reasoning level.") == true)
        let before = model.tabs.count
        await model.submit("/clear", in: tab)
        XCTAssertEqual(model.tabs.count, before + 1, "/clear is /new: a new chat")
        await model.submit("/model", in: tab)
        XCTAssertEqual(model.modelPickerRequest, tab, "/model opens this tab's picker")
        XCTAssertEqual(fake.calls("slashExec"), [], "none of these reached slash.exec")
    }

    func testGatewayCommandsRunThereAndTheirAnswersAreActedOn() async throws {
        let (ref, tab) = try await openSession()
        await model.submit("/usage", in: tab)
        XCTAssertEqual(fake.calls("slashExec"), ["slashExec /usage"])
        // `/usage` output is shown as its own report card (`UsageReport`).
        guard case .usage(let report) = model.sessions[ref]?.entries.last else { return XCTFail("no usage card") }
        XCTAssertEqual(report.text, "done")

        // A skill comes back as a prompt for this client to send; the chat shows the invocation.
        fake.slashOutcome = SlashOutcome(kind: "skill", output: nil, message: "EXPANDED SKILL BODY", notice: nil, warning: nil,
                                         confirmRequired: false, target: nil, display: "/my-skill do it")
        await model.submit("/my-skill do it", in: tab)
        XCTAssertTrue(fake.calls.contains("submitPrompt s1 EXPANDED SKILL BODY"))
        XCTAssertEqual(userMessages(ref).last, "/my-skill do it")

        // The gateway's hint for a command it will not run from a client is kept.
        fake.fail["slashExec"] = .Refused(reason: "unsupported_command", message: "Run it in a terminal.")
        await model.submit("/tools", in: tab)
        XCTAssertEqual(notices(ref).last, "/tools can't run from this app. Run it in a terminal.")
    }

    func testCommandsWithNoSurfaceHereSaySoAndSendNothing() async throws {
        let (ref, tab) = try await openSession()
        await model.submit("/toolsets", in: tab)
        XCTAssertEqual(notices(ref).last, "/toolsets is only available in the terminal interface.")
        await model.submit("/skin", in: tab)
        XCTAssertEqual(notices(ref).last, "/skin isn't available in this app yet.")
        await model.submit("/skills install x", in: tab)
        XCTAssertTrue(notices(ref).last?.hasPrefix("/skills install is not available in this app.") == true)
        XCTAssertEqual(fake.calls("slashExec"), [])
    }
}
