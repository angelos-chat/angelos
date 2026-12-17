import HermesCore
import SwiftUI

/// Settings ▸ Storage (Android's `ChatCacheSettings.kt`): what this device keeps of the chats, each
/// part with its size and a clear that says what it freed. Clearing drops copies only; the gateway
/// keeps everything and what is on screen stays.
struct StorageSettingsView: View {
    @Environment(HermesAppModel.self) private var model

    var body: some View {
        let storage = model.settings.storage
        List {
            Group {
                StoragePartSection(
                    title: "Cached chats",
                    description: "Your chat lists and the chats you opened most recently are kept on this device, so they show as soon as the app opens. The gateway's copy replaces them each time it answers.",
                    clearTitle: "Clear cached chats",
                    part: storage.cachedChats,
                    cleared: { String(localized: "Cleared \($0). Chats you open are kept again as you use the app.") },
                    clear: { await model.clearCachedChats() }
                )
                StoragePartSection(
                    title: "Downloaded files",
                    description: "Files you open from chats are copied to this device to show them, and removed when Angelos next starts. Copies you saved elsewhere stay.",
                    clearTitle: "Clear downloaded files",
                    part: storage.downloadedFiles,
                    cleared: { String(localized: "Cleared \($0).") },
                    clear: { await model.clearDownloadedFiles() }
                )
            }
            .monoListRows()
        }
        .listStyle(.insetGrouped)
        .monoListBackground()
        .navigationTitle(SettingsPageId.storage.title)
        .task { await model.loadStorageSizes() }
    }
}

/// One part: how much it takes, its Clear (waiting while it runs), and what the last clear freed,
/// which VoiceOver reads out.
private struct StoragePartSection: View {
    let title: LocalizedStringKey
    let description: LocalizedStringKey
    let clearTitle: LocalizedStringKey
    let part: StoragePart
    let cleared: (String) -> String
    let clear: () async -> Void

    var body: some View {
        Section {
            LabeledContent("On this device") {
                if let size = part.size {
                    Text(verbatim: Self.bytes(size))
                } else {
                    ProgressView()
                }
            }
            Button(clearTitle) {
                Task { await clear() }
            }
            .disabled(part.clearing)
            // On the row rather than the section, which a list may hand to each of its rows.
            .onChange(of: part.clearing) { wasClearing, clearing in
                if wasClearing, !clearing, let freed = part.freed {
                    AccessibilityNotification.Announcement(cleared(Self.bytes(freed))).post()
                }
            }
        } header: {
            Text(title)
                .font(AppFont.footnote)
        } footer: {
            Group {
                VStack(alignment: .leading, spacing: 6) {
                    Text(description)
                    if let freed = part.freed {
                        Text(verbatim: cleared(Self.bytes(freed)))
                            .foregroundStyle(AppTheme.text)
                    }
                }
            }
            .font(AppFont.footnote)
        }
    }

    /// A size as Files and Finder say it.
    static func bytes(_ count: Int64) -> String {
        ByteCountFormatter.string(fromByteCount: count, countStyle: .file)
    }
}
