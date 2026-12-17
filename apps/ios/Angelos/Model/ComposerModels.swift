import Foundation
import HermesCore

/// A file the user dropped or pasted into the composer, staged on the gateway at send time:
/// images with `image.attach_bytes`, PDFs with `pdf.attach`, anything else with `file.attach`.
struct ComposerAttachment: Identifiable, Equatable, Sendable {
    enum Kind: Sendable {
        case image
        case pdf
        case file
    }

    let id = UUID()
    let filename: String
    let data: Data
    let kind: Kind
    let mime: String

    /// Gateway limit guard for one upload (the owner refuses larger ones anyway).
    static var maxBytes: Int { Int(composerMaxAttachmentBytes()) }
    /// Gateway limit on images per message (`session_ingress_media.py _ATTACHMENT_LIMIT = 10`).
    static let maxImages = 10
    /// Aggregate memory budget across all staged attachments in one tab.
    static let maxTotalBytes = 50 * 1024 * 1024

    init(filename: String, data: Data, mime: String? = nil) {
        self.filename = filename
        self.data = data
        let detected = mime ?? Self.mime(forFilename: filename)
        self.mime = detected
        if detected.hasPrefix("image/") {
            kind = .image
        } else if detected == "application/pdf" {
            kind = .pdf
        } else {
            kind = .file
        }
    }

    var dataURL: String { "data:\(mime);base64,\(data.base64EncodedString())" }

    var sizeLabel: String {
        ByteCountFormatter.string(fromByteCount: Int64(data.count), countStyle: .file)
    }

    static func mime(forFilename name: String) -> String { composerAttachmentMime(filename: name) }
}

/// The reasoning effort words the picker and `/reasoning` offer.
enum ReasoningEffort {
    static var levels: [String] { composerReasoningLevels() }
}

/// One provider's models as the model picker lists them.
struct ModelPickerSection: Identifiable, Equatable, Sendable {
    let provider: ModelProvider
    let models: [String]

    var id: String { provider.slug }
}

/// What the model picker lists (Android's `ChatComposerControls.kt`).
extension ModelOptions {
    /// The slug `model.options` gives Nous Research's provider. Hiding Nous Research's models tells
    /// that provider apart by this alone, as Android does: a model named after Nous under another
    /// provider stays listed.
    static let nousProviderSlug = "nous"

    /// The providers with a model matching `query` (every model when it is blank), each with those
    /// models, in the gateway's order; Nous Research's left out when `hidingNous`.
    func pickerSections(matching query: String, hidingNous: Bool) -> [ModelPickerSection] {
        let query = query.trimmingCharacters(in: .whitespacesAndNewlines)
        return providers.compactMap { provider in
            guard !(hidingNous && provider.slug == Self.nousProviderSlug) else { return nil }
            let models = provider.models.filter { query.isEmpty || $0.localizedCaseInsensitiveContains(query) }
            return models.isEmpty ? nil : ModelPickerSection(provider: provider, models: models)
        }
    }

    /// How many models Nous Research's provider offers: what hiding it leaves out, so a picker
    /// with nothing else to list can say why.
    var nousModelCount: Int {
        providers.filter { $0.slug == Self.nousProviderSlug }.reduce(0) { $0 + $1.models.count }
    }

    /// The chat's own model is one the picker leaves out because it is Nous Research's. A chat that
    /// has reported no provider yet goes by the gateway's current one. Hiding never changes a model.
    func hidesCurrentModel(provider: String?, hidingNous: Bool) -> Bool {
        hidingNous && (provider ?? self.provider) == Self.nousProviderSlug
    }
}

/// What the composer's completion popover shows for the word being typed: `/command` at the start
/// of the input, or the `@path` word. The rules live in the core (`core/src/composer.rs`).
extension CompletionTrigger {
    /// The trigger for `text` (completion follows the end of the input).
    static func detect(in text: String) -> CompletionTrigger? { completionTriggerDetect(text: text) }

    /// `text` with the completed `item` in place of the trigger word. A command name comes without
    /// its slash (`complete.slash` answers `usage` with `replace_from` 1, after the slash), so it
    /// keeps the one typed.
    static func apply(_ item: String, to text: String, trigger: CompletionTrigger) -> String {
        completionTriggerApply(trigger: trigger, item: item, text: text)
    }
}

/// One row of the ⌘K command palette.
struct PaletteItem: Identifiable, Equatable, Sendable {
    enum Action: Equatable, Sendable {
        case newSession(gatewayId: String?)
        case focusGateway(String)
        case switchGateway
        case reconnect(String)
        case setPaused(String, Bool)
        case openSession(SessionRef, profile: String, title: String?)
        case insertCommand(String)
        case stop
        case openSettings
        case openSettingsPane(SettingsPaneId)
        case renameSession
        case branchSession
        case compressSession
        case undoTurn
        case archiveSession
        case deleteSession
        case toggleSplit
        case newProject(ProfileScope)
        /// Hermes Bots' "New bot…" (`plugin.tsx:738-752`).
        case newBot
        /// Desktop's Capabilities page (sidebar nav row, `sidebar/index.tsx:224-248`).
        case openCapabilities
        /// Batch 9 Slice 3: Command Center & external Session Import.
        case openCommandCenter
        case openSessionImport
        /// Batch 9 Slice 6: Learning Star Map.
        case openStarmap
        /// Batch 9 Slice 4: Quick Entry & HUD floating overlays.
        case openQuickEntry
        case openHud
    }

    let id: String
    let title: String
    let subtitle: String?
    let systemImage: String
    let action: Action

    /// Rows whose title or subtitle contain every word of `query` (case-insensitive), in order.
    static func filter(_ items: [PaletteItem], query: String) -> [PaletteItem] {
        let words = query.lowercased().split(whereSeparator: \.isWhitespace)
        guard !words.isEmpty else { return items }
        return items.filter { item in
            let haystack = (item.title + " " + (item.subtitle ?? "")).lowercased()
            return words.allSatisfy { haystack.contains($0) }
        }
    }
}

struct ComposerRowEdges: Equatable {
    let leading: Bool
    let trailing: Bool

    init(offset: CGFloat = 0, content: CGFloat = 0, viewport: CGFloat = 0) {
        let overflow = content - viewport
        leading = overflow > 0.5 && offset > 0.5
        trailing = overflow > 0.5 && offset < overflow - 0.5
    }
}
