import Foundation
import HermesCore
import XCTest
@testable import Angelos

/// Settings ▸ Storage (`HermesAppModel+SettingsStorage.swift`, Android's `ChatCacheSettings.kt`):
/// each part's size, its clear and what that freed, and folders measured without following links.
@MainActor
final class SettingsStorageTests: XCTestCase {
    private var fake: FakeGatewayClient!
    private var model: HermesAppModel!
    private var defaults: UserDefaults!
    private var suiteName: String!
    private var configDir: URL!
    private var scratch: URL!
    private var cacheDir: URL!
    /// Stands in for the app's temporary folder.
    private var tmpBase: URL!

    override func setUp() async throws {
        fake = FakeGatewayClient()
        suiteName = "test.settings.storage.\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suiteName)!
        configDir = FileManager.default.temporaryDirectory
            .appendingPathComponent("hermes-storage-config-\(UUID().uuidString)")
        scratch = FileManager.default.temporaryDirectory
            .appendingPathComponent("hermes-storage-\(UUID().uuidString)", isDirectory: true)
        cacheDir = scratch.appendingPathComponent("cache-v1", isDirectory: true)
        tmpBase = scratch.appendingPathComponent("tmp", isDirectory: true)
        try FileManager.default.createDirectory(at: tmpBase, withIntermediateDirectories: true)
        model = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.path), client: fake,
                               defaults: defaults, localCache: LocalCacheStore(directory: cacheDir))
    }

    override func tearDown() async throws {
        model.shutdown()
        defaults.removePersistentDomain(forName: suiteName)
        try? FileManager.default.removeItem(at: configDir)
        try? FileManager.default.removeItem(at: scratch)
    }

    private func write(_ count: Int, to url: URL) throws {
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        try Data(repeating: 7, count: count).write(to: url)
    }

    /// A folder holding 100 + 250 bytes, and links to a 10 000-byte file and a folder outside it.
    private func folderWithLinksOut() throws -> (folder: URL, outside: URL) {
        let folder = scratch.appendingPathComponent("folder", isDirectory: true)
        let outside = scratch.appendingPathComponent("outside", isDirectory: true)
        try write(100, to: folder.appendingPathComponent("a"))
        try write(250, to: folder.appendingPathComponent("sub/b"))
        try write(10_000, to: outside.appendingPathComponent("big"))
        try FileManager.default.createSymbolicLink(at: folder.appendingPathComponent("to-folder"), withDestinationURL: outside)
        try FileManager.default.createSymbolicLink(at: folder.appendingPathComponent("to-file"),
                                                   withDestinationURL: outside.appendingPathComponent("big"))
        return (folder, outside)
    }

    func testAFolderCountsEveryFileButNotWhatALinkPointsTo() async throws {
        let (folder, _) = try folderWithLinksOut()
        XCTAssertEqual(DeviceFolder.size(folder), 350)
        XCTAssertEqual(DeviceFolder.size(scratch.appendingPathComponent("missing")), 0)
    }

    /// A clear frees what the folder held, keeps the folder, and never reaches through a link.
    func testClearingAFolderFreesWhatItHeldAndKeepsTheFolder() async throws {
        let (folder, outside) = try folderWithLinksOut()
        XCTAssertEqual(DeviceFolder.clear(folder), 350)
        XCTAssertTrue(FileManager.default.fileExists(atPath: folder.path))
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: folder.path), [])
        XCTAssertEqual(DeviceFolder.size(outside), 10_000, "what a link pointed to stays")
        XCTAssertEqual(DeviceFolder.clear(scratch.appendingPathComponent("missing")), 0)
    }

    /// Clear cached chats: every cached list and chat goes (memory and disk), the page says what
    /// that freed, and chats are kept again as they are used.
    func testClearingCachedChatsDropsEveryCopyAndSaysWhatItFreed() async throws {
        let cache = model.localCache
        let lists = [ProfileSessions(profile: FakeGatewayClient.profile("default"),
                                     sessions: [FakeGatewayClient.summary("s1")], error: nil)]
        let ref = SessionRef(gatewayId: "g1", sessionId: "s1")
        cache.saveSidebar(lists, gatewayId: "g1")
        cache.saveSession(FakeGatewayClient.snapshot("s1"), for: ref)
        cache.flush()
        let before = cache.diskBytes()
        XCTAssertGreaterThan(before, 0)

        await model.loadStorageSizes(temporaryBase: tmpBase)
        XCTAssertEqual(model.settings.storage.cachedChats.size, before)
        XCTAssertNil(model.settings.storage.cachedChats.freed, "nothing cleared yet")

        await model.clearCachedChats()
        XCTAssertEqual(model.settings.storage.cachedChats.freed, before)
        XCTAssertEqual(model.settings.storage.cachedChats.size, 0)
        XCTAssertFalse(model.settings.storage.cachedChats.clearing)
        XCTAssertNil(cache.loadSidebar(gatewayId: "g1"))
        XCTAssertNil(cache.loadSession(ref))
        XCTAssertTrue(FileManager.default.fileExists(atPath: cacheDir.path), "the folder stays for what comes next")

        cache.saveSidebar(lists, gatewayId: "g1")
        cache.flush()
        XCTAssertNotNil(LocalCacheStore(directory: cacheDir).loadSidebar(gatewayId: "g1"), "kept again as used")
        XCTAssertEqual(model.settings.storage.downloadedFiles, StoragePart(size: 0), "the other part is its own")
    }

    /// Clear downloaded files: the copies of files opened from chats go; a save still being handed
    /// to the owner (`Hermes Downloads`) is not touched.
    func testClearingDownloadedFilesDropsTheOpenedCopiesOnly() async throws {
        let opened = HermesAppModel.openedMessageFilesFolder(in: tmpBase)
        XCTAssertEqual(opened.lastPathComponent, "Hermes Files")
        try write(2048, to: opened.appendingPathComponent("A1/report.pdf"))
        try write(512, to: opened.appendingPathComponent("B2/notes.txt"))
        let staging = tmpBase.appendingPathComponent("Hermes Downloads/C3/movie.mov")
        try write(4096, to: staging)

        await model.loadStorageSizes(temporaryBase: tmpBase)
        XCTAssertEqual(model.settings.storage.downloadedFiles.size, 2560)

        await model.clearDownloadedFiles(temporaryBase: tmpBase)
        XCTAssertEqual(model.settings.storage.downloadedFiles.freed, 2560)
        XCTAssertEqual(model.settings.storage.downloadedFiles.size, 0)
        XCTAssertEqual(model.settings.storage.downloadedFiles.clears, 1)
        XCTAssertTrue(FileManager.default.fileExists(atPath: staging.path))
        XCTAssertNil(model.settings.storage.cachedChats.freed, "the other part is its own")
    }

    /// With no cache folder (as in previews and tests) nothing is counted or freed.
    func testWithoutACacheFolderNothingIsCountedOrFreed() async throws {
        let bare = HermesAppModel(manager: try MultiGatewayManager(configDir: configDir.appendingPathComponent("bare").path),
                                  client: FakeGatewayClient(), defaults: defaults)
        defer { bare.shutdown() }
        await bare.loadStorageSizes(temporaryBase: tmpBase)
        XCTAssertEqual(bare.settings.storage.cachedChats.size, 0)
        await bare.clearCachedChats()
        XCTAssertEqual(bare.settings.storage.cachedChats.freed, 0)
    }

    /// Storage is this device's: the row opens with no gateway and shows no value (a size would
    /// need a read).
    func testStorageIsTheDevicesPage() async {
        XCTAssertEqual(SettingsPageId.storage.info.scope, .device)
        XCTAssertFalse(SettingsPageId.storage.info.holdsSecrets)
        XCTAssertTrue(model.gateways.isEmpty)
        XCTAssertTrue(model.settingsRowEnabled(.storage))
        XCTAssertNil(model.settingsRowValue(.storage))
    }
}
