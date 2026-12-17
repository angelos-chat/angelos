import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// Batch 9 Slice 2: workspace text editing (`POST /api/fs/write-text`) with stale-on-host detection
/// and confirmation, plus review ship bar actions (`ship-info`, `commit-context`, `commit`, `push`,
/// `create-pr`).
@MainActor
final class Batch9FilesGitShipTests: XCTestCase {
    private var configDir: URL!
    private var defaults: UserDefaults!
    private var suite: String!
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!

    override func setUp() async throws {
        configDir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        suite = "hermes-batch9-slice2-\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suite)
        fake = FakeGatewayClient()
        model = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.path), client: fake, defaults: defaults)
    }

    override func tearDown() async throws {
        model.shutdown()
        defaults.removePersistentDomain(forName: suite)
        try? FileManager.default.removeItem(at: configDir)
    }

    private func gateway(_ id: String = "g1") -> GatewayConfig {
        GatewayConfig(
            id: id, name: id.uppercased(), endpoint: "wss://gw.example/api/ws", authToken: nil, operatorName: "ops",
            isActive: false, mode: "remote", sshHost: nil, sshUser: nil, sshPort: nil, sshKeyPath: nil,
            sshRemotePort: nil, credentialKind: "session_token"
        )
    }

    private func eventually(_ what: String, _ condition: () -> Bool) async {
        for _ in 0..<400 {
            if condition() { return }
            try? await Task.sleep(for: .milliseconds(5))
        }
        XCTFail("timed out waiting for \(what)")
    }

    private func connectedGateway(_ id: String = "g1") async throws {
        // Files and Review show only a stored project's folders: the chat is in one.
        fake.putInProject(["s1"], gatewayId: id)
        try model.addGateway(gateway(id))
        await eventually("\(id) connected") { model.isConnected(id) }
    }

    private func open(_ sessionId: String, on gatewayId: String = "g1", cwd: String? = "/srv/app") async -> SessionRef {
        let ref = SessionRef(gatewayId: gatewayId, sessionId: sessionId)
        model.openSession(gatewayId: gatewayId, sessionId: sessionId, profile: "default", title: sessionId.uppercased())
        await eventually("\(sessionId) loaded") { model.sessions[ref]?.historyLoaded == true }
        if let cwd {
            var info = SessionInfoUpdate.empty
            info.cwd = cwd
            model.apply(.session(ref, .info(info: info)))
        }
        return ref
    }

    private func target(_ ref: SessionRef) -> SessionTarget {
        SessionTarget(ref: ref, profile: "default", title: ref.sessionId.uppercased())
    }

    func testFileEditingRequiresConfirmationWritesThroughGatewayAndGuardsStaleHostContent() async throws {
        try await connectedGateway("g1")
        let ref = await open("s1")
        let t = target(ref)
        fake.textFiles["/srv/app/note.txt"] = "v1\n"

        await model.openFile(t, path: "/srv/app/note.txt", root: "/srv/app")
        XCTAssertEqual(model.rail.openFile?.isEditable, true)

        model.beginEditingOpenFile()
        XCTAssertEqual(model.rail.openFile?.isEditing, true)
        XCTAssertEqual(model.rail.openFile?.draftText, "v1\n")

        // Saving opens confirmation first and does not write prematurely.
        model.requestSaveOpenFile(content: "v2\n")
        let stalePending = try XCTUnwrap(model.pendingConfirmation)
        XCTAssertEqual(fake.writtenFiles.count, 0)

        // Gateway file changes on disk before confirm -> abort write and ask to reload.
        fake.textFiles["/srv/app/note.txt"] = "external\n"
        await model.confirm(stalePending)
        XCTAssertEqual(fake.writtenFiles.count, 0)
        XCTAssertEqual(model.rail.openFile?.isEditing, true)
        XCTAssertTrue(model.rail.openFile?.saveError?.contains("Reload") == true)

        // Reload picks up new host text, then edit -> confirm writes through gateway.
        await model.reloadOpenFile()
        XCTAssertEqual(model.rail.openFile?.loadedText, "external\n")
        model.beginEditingOpenFile()
        model.requestSaveOpenFile(content: "v3\n")
        let pending = try XCTUnwrap(model.pendingConfirmation)
        await model.confirm(pending)

        XCTAssertEqual(fake.writtenFiles.count, 1)
        XCTAssertEqual(fake.writtenFiles.first?.path, "/srv/app/note.txt")
        XCTAssertEqual(fake.writtenFiles.first?.content, "v3\n")
        XCTAssertEqual(model.rail.openFile?.isEditing, false)
        XCTAssertEqual(model.rail.openFile?.loadedText, "v3\n")
    }

    func testTruncatedFilesRemainReadOnlyAndDisconnectBlocksSave() async throws {
        try await connectedGateway("g1")
        let ref = await open("s1")
        let t = target(ref)
        fake.textFiles["/srv/app/big.log"] = "partial\n"
        fake.truncatedFiles.insert("/srv/app/big.log")

        await model.openFile(t, path: "/srv/app/big.log", root: "/srv/app")
        XCTAssertEqual(model.rail.openFile?.isEditable, false)
        model.beginEditingOpenFile()
        XCTAssertEqual(model.rail.openFile?.isEditing, false)
        model.requestSaveOpenFile(content: "overwrite\n")
        XCTAssertNil(model.pendingConfirmation)

        // Normal file edited, then gateway disconnects -> write refused before confirmation.
        fake.textFiles["/srv/app/small.txt"] = "hello\n"
        await model.openFile(t, path: "/srv/app/small.txt", root: "/srv/app")
        model.beginEditingOpenFile()
        model.apply(.connection(gatewayId: "g1", status: .disconnected))
        model.requestSaveOpenFile(content: "world\n")
        XCTAssertNil(model.pendingConfirmation)
        XCTAssertTrue(model.rail.openFile?.saveError?.contains("disconnected") == true)
        XCTAssertEqual(fake.writtenFiles.count, 0)
    }

    func testLossyNonUtf8FilesRemainReadOnlyAndRefuseSave() async throws {
        try await connectedGateway("g1")
        let ref = await open("s1")
        let t = target(ref)
        // Upstream decodes with `errors="replace"` (`files.py:1080`), turning each invalid byte into
        // a 3-byte U+FFFD so `text.utf8.count` differs from raw `byteSize`.
        fake.textFiles["/srv/app/latin1.txt"] = "caf\u{FFFD}\n"
        fake.textByteSizes["/srv/app/latin1.txt"] = 5

        await model.openFile(t, path: "/srv/app/latin1.txt", root: "/srv/app")
        XCTAssertEqual(model.rail.openFile?.hasLossyUtf8, true)
        XCTAssertEqual(model.rail.openFile?.isEditable, false)
        model.beginEditingOpenFile()
        XCTAssertEqual(model.rail.openFile?.isEditing, false)
        model.requestSaveOpenFile(content: "cafe\n")
        XCTAssertNil(model.pendingConfirmation)
        XCTAssertEqual(fake.writtenFiles.count, 0)
    }

    func testReviewShipBarCommitContextAndConfirmedShipActions() async throws {
        try await connectedGateway("g1")
        let ref = await open("s1")
        let t = target(ref)
        fake.gitRoot = "/srv/app"
        fake.repoStatus = GitRepoStatus(
            branch: "feat/batch9", defaultBranch: "main", detached: false, ahead: 1, behind: 0,
            staged: 1, unstaged: 0, untracked: 0, conflicted: 0, changed: 1, added: 5, removed: 1, files: []
        )
        fake.reviewFiles = [ReviewFile(path: "src/app.swift", added: 5, removed: 1, status: "M", staged: true)]
        fake.shipInfo = GitShipInfo(ghReady: true, pr: nil)

        await model.refreshReview(t)
        XCTAssertEqual(model.rail.reviews[ref]?.shipInfo?.value, fake.shipInfo)

        await model.loadCommitContext(t)
        XCTAssertEqual(model.rail.reviews[ref]?.commitContext?.value, fake.commitContext)

        // Whitespace-only commit messages are rejected client-side before requesting confirmation.
        model.requestGitCommit(t, message: "   \n ", push: false)
        XCTAssertNil(model.pendingConfirmation)

        model.requestGitCommit(t, message: "feat: add ship bar", push: true)
        let commitConfirm = try XCTUnwrap(model.pendingConfirmation)
        XCTAssertEqual(fake.committedMessages.count, 0)
        await model.confirm(commitConfirm)
        XCTAssertEqual(fake.committedMessages.count, 1)
        XCTAssertEqual(fake.committedMessages.first?.repo, "/srv/app")
        XCTAssertEqual(fake.committedMessages.first?.message, "feat: add ship bar")
        XCTAssertEqual(fake.committedMessages.first?.push, true)
        XCTAssertEqual(model.rail.reviews[ref]?.commitDraft, "")

        model.requestGitPush(t)
        let pushConfirm = try XCTUnwrap(model.pendingConfirmation)
        await model.confirm(pushConfirm)
        XCTAssertEqual(fake.calls("gitPush"), ["gitPush /srv/app"])

        model.requestGitCreatePr(t)
        let prConfirm = try XCTUnwrap(model.pendingConfirmation)
        await model.confirm(prConfirm)
        XCTAssertEqual(fake.calls("gitCreatePr"), ["gitCreatePr /srv/app"])
        XCTAssertEqual(model.lastNotice, "Created PR: https://github.com/nous/hermes/pull/42")
    }
}
