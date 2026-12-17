import Foundation
import HermesCore
import XCTest
@testable import Angelos

final class ShareBridgeTests: XCTestCase {
    private var tempDir: URL!

    override func setUpWithError() throws {
        tempDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("angelos-share-tests-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: tempDir, withIntermediateDirectories: true)
    }

    override func tearDownWithError() throws {
        if let tempDir {
            try? FileManager.default.removeItem(at: tempDir)
        }
    }

    func testSnapshotWriteReadAndDelete() throws {
        let store = ShareSnapshotStore(baseDirectory: tempDir)
        let bots = [
            RosterBot(
                gatewayId: "gw-1",
                gatewayName: "casa",
                profile: ProfileSummary(
                    name: "default",
                    displayName: "Hermes",
                    isDefault: true,
                    model: nil,
                    provider: nil
                )
            ),
            RosterBot(
                gatewayId: "gw-1",
                gatewayName: "casa",
                profile: ProfileSummary(
                    name: "ops",
                    displayName: "ops",
                    isDefault: false,
                    model: nil,
                    provider: nil,
                    botMeta: BotMeta(title: "ops")
                )
            ),
        ]
        let sessions = [
            SessionSummary(
                sessionId: "s-1",
                profile: "default",
                title: "Renegociar crédito habitação",
                updatedAt: 200,
                startedAt: 100,
                messageCount: 3,
                running: false,
                preview: nil,
                model: nil,
                source: nil
            ),
            SessionSummary(
                sessionId: "s-ops",
                profile: "ops",
                title: "Deploy checks",
                updatedAt: 180,
                startedAt: 100,
                messageCount: 2,
                running: false,
                preview: nil,
                model: nil,
                source: nil
            ),
            SessionSummary(
                sessionId: "s-tg",
                profile: "ops",
                title: "Telegram alerts",
                updatedAt: 160,
                startedAt: 100,
                messageCount: 2,
                running: false,
                preview: nil,
                model: nil,
                source: "telegram"
            ),
            SessionSummary(
                sessionId: "s-live",
                profile: "default",
                title: "Running Hermes",
                updatedAt: 140,
                startedAt: 100,
                messageCount: 2,
                running: true,
                preview: nil,
                model: nil,
                source: nil
            ),
            SessionSummary(
                sessionId: "s-arch",
                profile: "default",
                title: "Archived chat",
                updatedAt: 500,
                startedAt: 100,
                messageCount: 1,
                running: false,
                preview: nil,
                model: nil,
                source: nil,
                archived: true
            ),
        ]

        let snapshot = ShareDestinationSnapshot.build(
            gatewayId: "gw-1",
            gatewayName: "casa",
            sessions: sessions,
            bots: bots
        )
        XCTAssertEqual(snapshot.recent.map(\.sessionId), ["s-1", "s-ops", "s-tg", "s-live"])
        XCTAssertEqual(snapshot.recent.map(\.rowMark), ["plain", "face", "mail", "face"])
        XCTAssertEqual(snapshot.bots.map(\.profile), ["default", "ops"])

        try store.write(snapshot)
        let loaded = store.read()
        XCTAssertEqual(loaded, snapshot)

        store.delete()
        XCTAssertNil(store.read())
    }

    func testPendingShareHandoffURLParsing() {
        XCTAssertEqual(
            PendingShareStore.parseHandoffURL(URL(string: "angelos://share/abc-123_DEF")!),
            "abc-123_DEF"
        )
        XCTAssertNil(PendingShareStore.parseHandoffURL(URL(string: "angelos://share/../secret")!))
        XCTAssertNil(PendingShareStore.parseHandoffURL(URL(string: "hermes-p2p://pair?code=123")!))
        XCTAssertNil(PendingShareStore.parseHandoffURL(URL(string: "angelos://other/123")!))
    }

    func testPendingShareConsumeLoadsAttachmentsAndDeletesFolder() throws {
        let store = PendingShareStore(baseDirectory: tempDir)
        let now = Date(timeIntervalSince1970: 1_700_000_000)
        let manifest = PendingShareManifest(
            id: "share-001",
            createdAt: now.timeIntervalSince1970 - 60,
            destination: .existingChat(
                gatewayId: "gw-1",
                sessionId: "cred",
                profile: "default",
                title: "Renegociar crédito"
            ),
            items: [
                PendingShareManifest.StagedItem(
                    id: "f1",
                    filename: "note.txt",
                    mimeType: "text/plain",
                    relativePath: "files/note.txt",
                    sizeBytes: 5
                ),
            ],
            composerText: "Title\nhttps://example.com"
        )
        let folder = try XCTUnwrap(store.write(manifest: manifest))
        let filesDir = folder.appendingPathComponent("files", isDirectory: true)
        try FileManager.default.createDirectory(at: filesDir, withIntermediateDirectories: true)
        try Data("hello".utf8).write(to: filesDir.appendingPathComponent("note.txt"))

        let consumed = try XCTUnwrap(store.consume(id: "share-001", now: now))
        XCTAssertEqual(consumed.manifest, manifest)
        XCTAssertEqual(consumed.attachments.count, 1)
        XCTAssertEqual(consumed.attachments[0].filename, "note.txt")
        XCTAssertEqual(consumed.attachments[0].data, Data("hello".utf8))
        XCTAssertFalse(FileManager.default.fileExists(atPath: folder.path))
    }

    func testUnavailableBotKeepsPendingShareForRetry() throws {
        let store = PendingShareStore(baseDirectory: tempDir)
        let manifest = PendingShareManifest(
            id: "bot-share", createdAt: Date().timeIntervalSince1970,
            destination: .botChat(gatewayId: "gw", profile: "scout", canonicalSessionId: "chat", label: "Scout"),
            items: [], composerText: "Hello"
        )
        _ = try XCTUnwrap(store.write(manifest: manifest))
        XCTAssertNil(store.consume(id: manifest.id, remainingCapacity: { _ in nil }))
        XCTAssertEqual(store.consume(id: manifest.id)?.manifest, manifest)
    }

    func testImportReportsFilesOverLimitAndKeepsSmallerSiblings() throws {
        let store = PendingShareStore(baseDirectory: tempDir)
        let manifest = PendingShareManifest(
            id: "partial", createdAt: Date().timeIntervalSince1970,
            destination: .newChat(gatewayId: "gw-1", profile: nil),
            items: [
                .init(id: "a", filename: "large.zip", mimeType: "application/zip", relativePath: "a", sizeBytes: 4),
                .init(id: "b", filename: "b.txt", mimeType: "text/plain", relativePath: "b", sizeBytes: 2)
            ], composerText: "caption"
        )
        let folder = try XCTUnwrap(store.write(manifest: manifest))
        try Data(count: 4).write(to: folder.appendingPathComponent("a"))
        try Data(count: 2).write(to: folder.appendingPathComponent("b"))
        let consumed = try XCTUnwrap(store.consume(id: "partial", remainingCapacity: { _ in 3 }))
        XCTAssertEqual(consumed.failures, ["large.zip exceeds the attachment size limit."])
        XCTAssertEqual(consumed.attachments.map(\.filename), ["b.txt"])
        XCTAssertEqual(consumed.manifest.composerText, "caption")
    }

    func testExpiredPendingShareIsDiscarded() throws {
        let store = PendingShareStore(baseDirectory: tempDir)
        let now = Date(timeIntervalSince1970: 1_700_000_000)
        let oldManifest = PendingShareManifest(
            id: "share-old",
            createdAt: now.timeIntervalSince1970 - (25 * 60 * 60),
            destination: .newChat(gatewayId: "gw-1", profile: nil),
            items: [],
            composerText: "stale"
        )
        let folder = try XCTUnwrap(store.write(manifest: oldManifest))
        XCTAssertTrue(FileManager.default.fileExists(atPath: folder.path))

        let consumed = store.consume(id: "share-old", now: now)
        XCTAssertNil(consumed)
        XCTAssertFalse(FileManager.default.fileExists(atPath: folder.path))
    }

    func testPurgeRemovesPendingSharesForRemovedGatewayOnly() throws {
        let store = PendingShareStore(baseDirectory: tempDir)
        let now = Date(timeIntervalSince1970: 1_700_000_000)
        let gw1Manifest = PendingShareManifest(
            id: "share-gw1",
            createdAt: now.timeIntervalSince1970,
            destination: .existingChat(gatewayId: "gw-1", sessionId: "s1", profile: "default", title: "One"),
            items: [],
            composerText: "one"
        )
        let gw2Manifest = PendingShareManifest(
            id: "share-gw2",
            createdAt: now.timeIntervalSince1970,
            destination: .newChat(gatewayId: "gw-2", profile: nil),
            items: [],
            composerText: "two"
        )
        let f1 = try XCTUnwrap(store.write(manifest: gw1Manifest))
        let f2 = try XCTUnwrap(store.write(manifest: gw2Manifest))

        store.purge(gatewayId: "gw-1")
        XCTAssertFalse(FileManager.default.fileExists(atPath: f1.path))
        XCTAssertTrue(FileManager.default.fileExists(atPath: f2.path))

        store.purgeAll()
        XCTAssertFalse(FileManager.default.fileExists(atPath: f2.path))
    }

    func testSnapshotAndManifestSupportProjectsAndNewDraftDestination() throws {
        let store = ShareSnapshotStore(baseDirectory: tempDir)
        let projects = [
            ProjectNode(
                id: "p1", label: "Nimbus", path: "/srv/nimbus", color: nil, icon: nil,
                isAuto: false, isNoProject: false, sessionCount: 2, lastActive: 500,
                sessionIds: ["s-1"]
            ),
            ProjectNode(
                id: "p2", label: "Weatherly", path: "/srv/meteo", color: nil, icon: nil,
                isAuto: false, isNoProject: false, sessionCount: 0, lastActive: 200,
                sessionIds: []
            ),
            ProjectNode(
                id: "none", label: "No project", path: nil, color: nil, icon: nil,
                isAuto: false, isNoProject: true, sessionCount: 1, lastActive: 600,
                sessionIds: ["s-2"]
            ),
        ]
        let sessions = [
            SessionSummary(
                sessionId: "s-1", profile: "default", title: "Pricing rewrite",
                updatedAt: 500, startedAt: 100, messageCount: 2, running: false,
                preview: nil, model: nil, source: nil
            ),
            SessionSummary(
                sessionId: "s-2", profile: "default", title: "General",
                updatedAt: 400, startedAt: 100, messageCount: 1, running: false,
                preview: nil, model: nil, source: nil
            ),
        ]
        let snapshot = ShareDestinationSnapshot.build(
            gatewayId: "gw-1",
            gatewayName: "casa",
            sessions: sessions,
            bots: [],
            projects: projects
        )
        try store.write(snapshot)
        let readBack = try XCTUnwrap(store.read())
        XCTAssertEqual(readBack.projects.map(\.projectId), ["p1", "p2"])
        XCTAssertEqual(readBack.projects[0].countLabel, "2 chats")
        XCTAssertEqual(readBack.recent[0].projectId, "p1")
        XCTAssertEqual(readBack.recent[0].projectName, "Nimbus")
        XCTAssertNil(readBack.recent[1].projectId)

        let pendingStore = PendingShareStore(baseDirectory: tempDir)
        let now = Date(timeIntervalSince1970: 1_700_000_000)
        let manifest = PendingShareManifest(
            id: "share-draft-proj",
            createdAt: now.timeIntervalSince1970,
            destination: .newDraft(
                gatewayId: "gw-1",
                profile: "marketing",
                projectId: "p1",
                projectName: "Nimbus",
                projectPath: "/srv/nimbus"
            ),
            items: [],
            composerText: "https://nimbus.com"
        )
        _ = try XCTUnwrap(pendingStore.write(manifest: manifest))
        let consumed = try XCTUnwrap(pendingStore.consume(id: "share-draft-proj", now: now))
        XCTAssertEqual(
            consumed.manifest.destination,
            .newDraft(gatewayId: "gw-1", profile: "marketing", projectId: "p1", projectName: "Nimbus", projectPath: "/srv/nimbus")
        )
    }
}
