import Foundation

/// Settings ▸ Storage (Android's `ChatCacheSettings.kt`): what this device keeps of the chats, each
/// part with its size and a clear that says what it freed. Cached chats are `LocalCacheStore`'s
/// lists and recent chats; downloaded files are the copies of files opened from chats. Clearing
/// only drops copies: the gateway keeps everything, and what is on screen stays.
struct SettingsStorageState: Equatable {
    var cachedChats = StoragePart()
    var downloadedFiles = StoragePart()
}

/// One of Storage's parts: its size once read, and what its last clear freed.
struct StoragePart: Equatable, Sendable {
    var size: Int64?
    var freed: Int64?
    var clearing = false
    /// Counts the clears, so a size read that began before one is not shown after it.
    var clears = 0
}

/// Sizes and clears one of this device's folders. A link is counted and deleted as itself, never
/// followed out of the folder.
enum DeviceFolder {
    /// The bytes of the files under `folder`; 0 when it is missing.
    static func size(_ folder: URL) -> Int64 {
        size(atPath: folder.path)
    }

    /// Deletes everything under `folder`, keeping the folder itself, and returns the bytes of what
    /// it deleted. What can't be deleted stays (and still counts in its size).
    static func clear(_ folder: URL) -> Int64 {
        let fm = FileManager.default
        guard let names = try? fm.contentsOfDirectory(atPath: folder.path) else { return 0 }
        var freed: Int64 = 0
        for name in names {
            let path = (folder.path as NSString).appendingPathComponent(name)
            let bytes = size(atPath: path)
            if (try? fm.removeItem(atPath: path)) != nil {
                freed += bytes
            }
        }
        return freed
    }

    private static func size(atPath path: String) -> Int64 {
        let fm = FileManager.default
        // `attributesOfItem` reads a link itself, not what it points to.
        guard let attributes = try? fm.attributesOfItem(atPath: path) else { return 0 }
        let type = attributes[.type] as? FileAttributeType
        if type == .typeRegular {
            return (attributes[.size] as? NSNumber)?.int64Value ?? 0
        }
        guard type == .typeDirectory else { return 0 }
        let names = (try? fm.contentsOfDirectory(atPath: path)) ?? []
        return names.reduce(0) { $0 + size(atPath: (path as NSString).appendingPathComponent($1)) }
    }
}

extension HermesAppModel {
    /// Where a file opened from a chat is copied to show it (`openMessageFile`); the launch sweep
    /// (`sweepMessageFilePreviews`) empties it.
    static func openedMessageFilesFolder(in base: URL = FileManager.default.temporaryDirectory) -> URL {
        base.appendingPathComponent("Hermes Files", isDirectory: true)
    }

    /// Read both parts' sizes (the page shows). A part cleared meanwhile keeps the size its clear read.
    func loadStorageSizes(temporaryBase: URL = FileManager.default.temporaryDirectory) async {
        let cache = localCache
        let files = Self.openedMessageFilesFolder(in: temporaryBase)
        let chatClears = settings.storage.cachedChats.clears
        let fileClears = settings.storage.downloadedFiles.clears
        let (chatBytes, fileBytes) = await Task.detached(priority: .userInitiated) {
            (cache.diskBytes(), DeviceFolder.size(files))
        }.value
        if settings.storage.cachedChats.clears == chatClears {
            settings.storage.cachedChats.size = chatBytes
        }
        if settings.storage.downloadedFiles.clears == fileClears {
            settings.storage.downloadedFiles.size = fileBytes
        }
    }

    /// Settings ▸ Clear cached chats: every cached list and chat goes, and the page says how much
    /// that freed. Chats are kept again as they are opened.
    func clearCachedChats() async {
        guard !settings.storage.cachedChats.clearing else { return }
        settings.storage.cachedChats.clearing = true
        settings.storage.cachedChats.clears += 1
        let cache = localCache
        let (freed, left) = await Task.detached(priority: .userInitiated) {
            let freed = cache.clear()
            return (freed, cache.diskBytes())
        }.value
        settings.storage.cachedChats.freed = freed
        settings.storage.cachedChats.size = left
        settings.storage.cachedChats.clearing = false
    }

    /// Settings ▸ Clear downloaded files: the copies of files opened from chats go, and the page
    /// says how much that freed. Copies the owner saved elsewhere are theirs, and stay.
    func clearDownloadedFiles(temporaryBase: URL = FileManager.default.temporaryDirectory) async {
        guard !settings.storage.downloadedFiles.clearing else { return }
        settings.storage.downloadedFiles.clearing = true
        settings.storage.downloadedFiles.clears += 1
        let files = Self.openedMessageFilesFolder(in: temporaryBase)
        let (freed, left) = await Task.detached(priority: .userInitiated) {
            let freed = DeviceFolder.clear(files)
            return (freed, DeviceFolder.size(files))
        }.value
        settings.storage.downloadedFiles.freed = freed
        settings.storage.downloadedFiles.size = left
        settings.storage.downloadedFiles.clearing = false
    }
}
