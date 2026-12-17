import HermesCore
import PhotosUI
import SwiftUI
import UIKit
import UniformTypeIdentifiers

struct ComposerScrollRow<Content: View>: View {
    var margin: CGFloat = 12
    @ViewBuilder let content: () -> Content
    @State private var edges = ComposerRowEdges()

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) { content() }
            .contentMargins(.horizontal, margin, for: .scrollContent)
            .onScrollGeometryChange(for: ComposerRowEdges.self) { geometry in
                let insets = geometry.contentInsets
                return ComposerRowEdges(
                    offset: geometry.contentOffset.x + insets.leading,
                    content: geometry.contentSize.width + insets.leading + insets.trailing,
                    viewport: geometry.containerSize.width
                )
            } action: { _, next in edges = next }
            .mask {
                HStack(spacing: 0) {
                    LinearGradient(colors: [edges.leading ? .clear : .black, .black],
                                   startPoint: .leading, endPoint: .trailing).frame(width: 14)
                    Color.black
                    LinearGradient(colors: [.black, edges.trailing ? .clear : .black],
                                   startPoint: .leading, endPoint: .trailing).frame(width: 14)
                }
            }
    }
}

/// The message box under a chat, ported from the Mac's `PromptInputBar` and laid out like
/// Android's `ChatComposerBox`: one rounded box with the pills (profile, model, approval mode,
/// context) on top, then staged files, the field (up to six lines), and a row with attach,
/// dictation and read aloud at the start and Steer, Stop and Send at the end. `/` and `@`
/// completions sit just above the box.
struct ComposerBar<Latest: View>: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.colorScheme) private var colorScheme
    let tab: HermesAppModel.ChatTab
    @ViewBuilder let latest: () -> Latest
    @FocusState private var focused: Bool
    @State private var completions: [CompletionItem] = []
    @State private var completionTask: Task<Void, Never>?
    @State private var showingPhotos = false
    @State private var showingFiles = false
    @State private var photoItems: [PhotosPickerItem] = []
    @State private var sending = false
    @State private var pasteboardHasImages = false
    @State private var focusTask: Task<Void, Never>?
    /// Bumped by each tap on Stop: the haptic answers the owner's Stop, not every turn's end.
    @State private var stopTaps = 0

    private var draft: String { model.draft(for: tab.id) }
    private var staged: [ComposerAttachment] { model.attachments[tab.id] ?? [] }
    private var running: Bool { tab.ref.flatMap { model.sessionMarks[$0] }?.isRunning == true }
    private var connected: Bool { model.isConnected(tab.gatewayId) }
    private var hasText: Bool { !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
    private var isCommand: Bool { draft.trimmingCharacters(in: .whitespaces).hasPrefix("/") }
    /// Plain text typed while a turn runs: Send queues it, Steer sends it into the turn. Files
    /// wait for the turn to end (Android's `composerActions`).
    private var duringTurn: Bool { running && !isCommand && hasText && staged.isEmpty }

    private var canSend: Bool {
        // §3o.B: a chat's copy is read-only until its live history is in; §3o.C: and what was
        // picked meanwhile is applied.
        guard connected, model.sendReady(for: tab) else { return false }
        if isCommand { return true }
        if running { return duringTurn }
        return hasText || !staged.isEmpty
    }

    /// The trailing action is Send (or Queue); otherwise, while a turn runs, Stop.
    private var showsSend: Bool { !running || isCommand || duringTurn }

    var body: some View {
        VStack(spacing: 6) {
            if let bannerMessage = model.voiceBannerMessage(for: tab.id) {
                let hasClip = model.hasPendingDictationClip(for: tab.id)
                let isError = model.voice.voiceError != nil
                HStack(spacing: 8) {
                    Label(bannerMessage, systemImage: isError ? "mic.slash" : "waveform")
                        .font(AppFont.caption)
                        .foregroundStyle(isError ? AppTheme.danger : AppTheme.muted)
                    Spacer(minLength: 0)
                    if hasClip {
                        Button("Transcribe") {
                            Task { await model.retryPendingDictationTranscription(for: tab.id) }
                        }
                        .font(AppFont.ui(.caption, .semibold))
                        .disabled(!connected || model.voice.transcribing)
                    }
                    Button("Dismiss", systemImage: "xmark") { model.dismissVoiceError(for: tab.id) }
                        .labelStyle(.iconOnly)
                        .font(AppFont.caption)
                }
                .padding(.horizontal, 8)
            }
            if !completions.isEmpty {
                CompletionList(items: completions, choose: accept).zIndex(1)
            }
            box.overlay(alignment: .top) {
                latest().alignmentGuide(.top) { $0[.bottom] }
            }
        }
        .padding(.horizontal, 10)
        .padding(.top, 6)
        .padding(.bottom, 6)
        .photosPicker(isPresented: $showingPhotos, selection: $photoItems, maxSelectionCount: 10, matching: .images)
        .fileImporter(isPresented: $showingFiles, allowedContentTypes: [.item], allowsMultipleSelection: true, onCompletion: attachFiles)
        .onChange(of: photoItems) { _, items in
            guard !items.isEmpty else { return }
            photoItems = []
            Task { await attachPhotos(items) }
        }
        .onChange(of: draft) { scheduleCompletions() }
        .onChange(of: model.composerFocusRequest, initial: true) { _, request in
            guard request == tab.id else { return }
            model.composerFocusRequest = nil
            // Focus set while the chat still slides in shows a caret but takes no keys.
            focusTask?.cancel()
            focusTask = Task {
                try? await Task.sleep(for: .milliseconds(450))
                guard !Task.isCancelled else { return }
                focused = true
            }
        }
        .onAppear {
            pasteboardHasImages = UIPasteboard.general.hasImages
        }
        .onReceive(NotificationCenter.default.publisher(for: UIPasteboard.changedNotification)) { _ in
            pasteboardHasImages = UIPasteboard.general.hasImages
        }
        .onReceive(NotificationCenter.default.publisher(for: UIApplication.didBecomeActiveNotification)) { _ in
            pasteboardHasImages = UIPasteboard.general.hasImages
        }
        .onDisappear {
            completionTask?.cancel()
            completionTask = nil
            focusTask?.cancel()
            focusTask = nil
        }
    }

    private var box: some View {
        VStack(alignment: .leading, spacing: 0) {
            ComposerScrollRow {
                ComposerPills(tab: tab)
            }
            .padding(.top, 10)

            if !staged.isEmpty {
                ComposerScrollRow {
                    HStack(spacing: 6) {
                        ForEach(staged) { file in
                            AttachmentChip(file: file) { model.removeAttachment(file.id, from: tab.id) }
                        }
                    }
                }
                .padding(.top, 8)
            }

            DebouncedConnectionView(gatewayId: tab.gatewayId, isRunning: running, transport: .none) { banner in
                let isDraftSending = model.draftPhases[tab.id].map { draftIsSending(phase: $0) } ?? false
                TextField(placeholder(for: banner), text: draftBinding, axis: .vertical)
                    .lineLimit(1...6)
                    .focused($focused)
                    .disabled(isDraftSending)
                    .opacity(isDraftSending ? 0.55 : 1.0)
                    .animation(reduceMotion ? .easeInOut(duration: 0.12) : .easeInOut(duration: 0.15), value: isDraftSending)
                    .padding(.horizontal, 16)
                    .padding(.top, 10)
                    .padding(.bottom, 6)
            }

            HStack(spacing: 2) {
                attachMenu
                dictationButton
                readAloudButton
                Spacer(minLength: 8)
                if duringTurn, let ref = tab.ref {
                    // README §Over the composer: a SURFACE_ALT pill, 32 high, caption SemiBold,
                    // only while a turn runs and there is text; the trailing arrow queues.
                    Button {
                        guard !sending else { return }
                        let text = draft
                        sending = true
                        Task {
                            let accepted = await model.steer(ref, text: text)
                            if accepted, model.draft(for: tab.id) == text {
                                model.setDraft("", for: tab.id)
                            }
                            sending = false
                        }
                    } label: {
                        Label("Steer", systemImage: "arrow.turn.down.right")
                            .font(AppFont.ui(.caption, .semibold))
                            .foregroundStyle(AppTheme.text)
                            .padding(.horizontal, 12)
                            .frame(height: 32)
                            .background(AppTheme.surfaceAlt, in: Capsule())
                            .contentShape(Capsule())
                            .frame(minHeight: 44)
                    }
                    .buttonStyle(.plain)
                    .disabled(sending || model.sendLoading(for: tab))
                    .transition(.opacity)
                    .accessibilityHint("Sends the message into the running turn instead of after it")
                }
                // Stop steps aside only while Send (or Queue), or its loading mark, holds the
                // trailing place.
                if running, showsSend || model.sendLoading(for: tab), tab.ref != nil {
                    stopButton
                        .transition(reduceMotion ? AnyTransition.opacity : AnyTransition.scale(scale: 0.4).combined(with: .opacity))
                }
                trailingAction
            }
            .padding(.horizontal, 8)
            .padding(.bottom, 8)
            // Reduce Motion: the buttons change in place, nothing turns or slides.
            .animation(reduceMotion ? nil : Motion.bounce, value: showsSend)
            .animation(Motion.reduced(reduceMotion, Motion.smooth), value: canSend && !sending)
            // Felt when the owner taps Stop (not when a turn ends by itself).
            .sensoryFeedback(.impact, trigger: stopTaps)
        }
        .composerSurface(focused: focused, dark: colorScheme == .dark, animation: Motion.reduced(reduceMotion, Motion.smooth))
    }

    /// The composer's trailing action (§7.2): Send (an up arrow on ACCENT; on SURFACE_ALT while
    /// there is nothing to send), or Stop (a rounded square on ACCENT) while a turn runs. One
    /// button: its glyph swaps in place with `bounce`.
    @ViewBuilder
    private var trailingAction: some View {
        let isDraftSending = model.draftPhases[tab.id].map { draftIsSending(phase: $0) } ?? false
        if isDraftSending {
            sendRing
        } else if model.sendLoading(for: tab) {
            // §3o.C: while the chat's new messages load (and what was picked meanwhile is
            // applied), Send's place shows the same ring; there is nothing to press.
            sendRing
                .accessibilityElement(children: .ignore)
                .accessibilityLabel("Loading new messages")
        } else if showsSend || tab.ref != nil {
            ComposerActionButton(
                systemImage: showsSend ? "arrow.up" : "stop.fill",
                label: showsSend ? (duringTurn ? "Queue" : "Send") : "Stop",
                enabled: showsSend ? canSend && !sending : connected,
                halo: !showsSend,
                action: showsSend ? send : interrupt
            )
        }
    }

    /// The ring in Send's place: a draft's first message on its way, or a chat loading.
    @ViewBuilder
    private var sendRing: some View {
        if reduceMotion {
            Circle()
                .trim(from: 0, to: 0.72)
                .stroke(AppTheme.accent, style: StrokeStyle(lineWidth: 2, lineCap: .round))
                .frame(width: 18, height: 18)
                .frame(width: 44, height: 44)
                .transition(.opacity)
        } else {
            ProgressView()
                .controlSize(.small)
                .frame(width: 44, height: 44)
                .transition(.opacity)
        }
    }

    private var stopButton: some View {
        ComposerActionButton(systemImage: "stop.fill", label: "Stop", enabled: connected, halo: true, action: interrupt)
    }

    private func interrupt() {
        guard let ref = tab.ref else { return }
        stopTaps &+= 1
        Task { await model.interrupt(ref) }
    }

    private var draftBinding: Binding<String> {
        Binding(get: { model.draft(for: tab.id) }, set: { model.setDraft($0, for: tab.id) })
    }

    private func placeholder(for banner: ConnectionDisplay.Presentation) -> String {
        switch banner.level {
        // README §2 Notices and banners: the banner says why; the composer says "Not connected".
        case .paused, .offline, .disconnected, .failed:
            "Not connected"
        case .quiet, .escalated:
            model.state(for: tab.gatewayId) == .connecting ? "Connecting…" : "Reconnecting…"
        case .hidden:
            running ? ChatWords.runningPlaceholder : ChatWords.placeholder
        }
    }

    private func send() {
        guard canSend, !sending else { return }
        let text = draft
        completions = []
        // The keyboard goes, so the message and its reply have the screen (`ChatView` pins it).
        focused = false
        sending = true
        Task {
            let sent = await model.submit(text, in: tab.id)
            if sent, model.draft(for: tab.id) == text {
                model.setDraft("", for: tab.id)
            }
            sending = false
        }
    }

    // MARK: Voice

    private var dictationButton: some View {
        let recording = model.isRecordingDictation(in: tab.id)
        return Button {
            Task { await model.toggleDictation(for: tab.id) }
        } label: {
            Group {
                if model.voice.transcribing {
                    ProgressView().controlSize(.small)
                } else {
                    Image(systemName: recording ? "mic.fill" : "mic")
                        .foregroundStyle(recording ? AppTheme.danger : AppTheme.muted)
                        .symbolEffect(.pulse, isActive: recording && !reduceMotion)
                }
            }
            .frame(minWidth: 44, minHeight: 44)
            .contentShape(Rectangle())
        }
        .disabled(!connected || model.voice.transcribing)
        .accessibilityLabel(recording ? "Stop dictation" : "Dictate")
    }

    private var readAloudButton: some View {
        let on = model.voice.readAloudEnabled
        return Button {
            Task {
                if model.voice.speaking {
                    model.stopSpeaking()
                } else {
                    await model.toggleReadAloud(gatewayId: tab.gatewayId, profile: tab.profile)
                }
            }
        } label: {
            Image(systemName: model.voice.speaking ? "speaker.wave.2.bubble.fill" : on ? "speaker.wave.2.fill" : "speaker.slash")
                .foregroundStyle(on ? AppTheme.accent : AppTheme.muted)
                .frame(minWidth: 44, minHeight: 44)
                .contentShape(Rectangle())
        }
        .disabled(!connected)
        .accessibilityLabel(model.voice.speaking ? "Stop reading aloud" : "Read replies aloud")
        .accessibilityValue(on ? "On" : "Off")
    }

    // MARK: Attachments

    private var attachMenu: some View {
        Menu {
            Button("Photos", systemImage: "photo.on.rectangle") { showingPhotos = true }
            Button("Files", systemImage: "folder") { showingFiles = true }
            if pasteboardHasImages {
                Button("Paste Image", systemImage: "doc.on.clipboard") { pasteImages() }
            }
        } label: {
            // A plain glyph like dictation and read aloud beside it, inside the box.
            Image(systemName: "plus")
                .font(AppFont.symbol(.body, .medium))
                .foregroundStyle(AppTheme.muted)
                .frame(minWidth: 44, minHeight: 44)
                .contentShape(Rectangle())
        }
        // §3o.C: files wait while the chat's new messages load, as Send does.
        .disabled(!connected || model.sendLoading(for: tab))
        .accessibilityLabel("Attach")
    }

    private func attachPhotos(_ items: [PhotosPickerItem]) async {
        for (index, item) in items.enumerated() {
            guard let data = try? await item.loadTransferable(type: Data.self) else {
                model.lastError = "A photo could not be read."
                continue
            }
            let type = item.supportedContentTypes.first
            // The gateway reads JPEG and PNG; HEIC and the rest become JPEG off the main actor.
            if type == .png || type == .jpeg {
                stage(ComposerAttachment(filename: "Photo \(index + 1).\(type?.preferredFilenameExtension ?? "jpg")", data: data))
            } else {
                let jpeg = await Task.detached(priority: .userInitiated) {
                    GatewayImage.jpeg(data)
                }.value
                if let jpeg {
                    stage(ComposerAttachment(filename: "Photo \(index + 1).jpg", data: jpeg, mime: "image/jpeg"))
                } else {
                    model.lastError = "A photo could not be read."
                }
            }
        }
    }

    private func attachFiles(_ result: Result<[URL], Error>) {
        switch result {
        case .success(let urls):
            let maxBytes = ComposerAttachment.maxBytes
            let maxTotal = ComposerAttachment.maxTotalBytes
            let existingBytes = (model.attachments[tab.id] ?? []).reduce(0) { $0 + $1.data.count }
            Task {
                let batch = await Task.detached(priority: .userInitiated) {
                    BoundedFileReader.readBatch(
                        urls: urls,
                        maxFileBytes: maxBytes,
                        maxTotalBytes: maxTotal,
                        existingTotalBytes: existingBytes
                    )
                }.value
                if !batch.errors.isEmpty {
                    model.lastError = batch.errors.joined(separator: "\n")
                }
                for file in batch.files {
                    stage(ComposerAttachment(filename: file.name, data: file.data))
                }
            }
        case .failure(let error):
            model.lastError = error.localizedDescription
        }
    }

    private func pasteImages() {
        let images = UIPasteboard.general.images ?? []
        guard !images.isEmpty else { return }
        Task {
            let encoded = await Task.detached(priority: .userInitiated) {
                images.enumerated().compactMap { index, image -> ComposerAttachment? in
                    guard let data = image.pngData() else { return nil }
                    return ComposerAttachment(filename: "Pasted image \(index + 1).png", data: data, mime: "image/png")
                }
            }.value
            for attachment in encoded {
                stage(attachment)
            }
        }
    }

    private func stage(_ attachment: ComposerAttachment) {
        guard attachment.data.count <= ComposerAttachment.maxBytes else {
            let limit = ByteCountFormatter.string(fromByteCount: Int64(ComposerAttachment.maxBytes), countStyle: .file)
            model.lastError = "\(attachment.filename) is \(attachment.sizeLabel); the gateway takes files up to \(limit)."
            return
        }
        model.addAttachment(attachment, to: tab.id)
    }

    // MARK: Completion

    private func scheduleCompletions() {
        completionTask?.cancel()
        let text = draft
        guard CompletionTrigger.detect(in: text) != nil else {
            if !completions.isEmpty { completions = [] }
            return
        }
        completionTask = Task {
            try? await Task.sleep(for: .milliseconds(120))
            guard !Task.isCancelled else { return }
            let items = await model.completions(for: text, in: tab.id)
            guard !Task.isCancelled, draft == text else { return }
            completions = Array(items.prefix(8))
        }
    }

    private func accept(_ item: CompletionItem) {
        guard let trigger = CompletionTrigger.detect(in: draft) else { return }
        model.setDraft(CompletionTrigger.apply(item.text, to: draft, trigger: trigger), for: tab.id)
        completions = []
        focused = true
    }
}

/// A round Send or Stop (§7.2): ACCENT with an on-accent glyph when it can act, SURFACE_ALT with
/// a muted glyph when it can't; Stop wears a soft halo. A new glyph turns and grows in (`bounce`,
/// from the caller's animation) while the circle stays; Reduce Motion: a fade.
private struct ComposerActionButton: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let systemImage: String
    let label: String
    let enabled: Bool
    var halo = false
    let action: () -> Void

    var body: some View {
        let size = CGFloat(ShapeTokens.composerAction)
        Button(action: action) {
            ZStack {
                Circle()
                    .fill(enabled ? AppTheme.accent : AppTheme.surfaceAlt)
                Image(systemName: systemImage)
                    .font(AppFont.symbol(size: 15, weight: .bold))
                    .foregroundStyle(enabled ? AppTheme.onAccent : AppTheme.muted)
                    .id(systemImage)
                    .transition(Motion.glyphSwap(reduceMotion: reduceMotion))
            }
            .frame(width: size, height: size)
            .background {
                if halo && enabled {
                    Circle()
                        .fill(AppTheme.accent.opacity(ShapeTokens.stopHaloOpacity))
                        .padding(-CGFloat(ShapeTokens.haloWidth))
                }
            }
            // The circle stays 36 pt; the tap area is the 44 pt minimum.
            .frame(width: 44, height: 44)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!enabled)
        .accessibilityLabel(label)
    }
}

/// `/` commands and `@` paths for the word being typed; a tap puts one in the field.
private struct CompletionList: View {
    let items: [CompletionItem]
    let choose: (CompletionItem) -> Void

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                ForEach(Array(items.enumerated()), id: \.offset) { index, item in
                    if index > 0 { Divider().padding(.leading, 12) }
                    Button {
                        choose(item)
                    } label: {
                        HStack(spacing: 10) {
                            Text(item.display ?? item.text)
                                .font(AppFont.mono(.callout))
                                .lineLimit(1)
                            Spacer(minLength: 8)
                            if let meta = item.meta {
                                Text(meta).font(AppFont.caption).foregroundStyle(AppTheme.muted).lineLimit(1)
                            }
                        }
                        .padding(.horizontal, 12)
                        .padding(.vertical, 9)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                }
            }
        }
        .scrollBounceBehavior(.basedOnSize)
        .frame(maxHeight: 220)
        .fixedSize(horizontal: false, vertical: true)
        .background(AppTheme.surface, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
        .overlay {
            RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(AppTheme.border, lineWidth: 1)
        }
    }
}

/// A staged file: a thumbnail for images, its name and size, and a way to drop it.
private struct AttachmentChip: View {
    let file: ComposerAttachment
    let remove: () -> Void
    @State private var thumbnail: UIImage?

    var body: some View {
        HStack(spacing: 6) {
            if let thumbnail {
                Image(uiImage: thumbnail)
                    .resizable()
                    .scaledToFill()
                    .frame(width: 30, height: 30)
                    .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
                    .accessibilityHidden(true)
            } else {
                Image(systemName: file.kind == .pdf ? "doc.richtext" : file.kind == .image ? "photo" : "doc")
                    .foregroundStyle(AppTheme.muted)
            }
            VStack(alignment: .leading, spacing: 0) {
                Text(file.filename).lineLimit(1)
                Text(file.sizeLabel).foregroundStyle(AppTheme.muted)
            }
            .font(AppFont.caption)
            Button(action: remove) {
                Image(systemName: "xmark.circle.fill").foregroundStyle(AppTheme.muted)
            }
            .buttonStyle(.plain)
            .accessibilityLabel("Remove \(file.filename)")
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 6)
        .background(AppTheme.surfaceAlt, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
        .task(id: file.id) {
            guard file.kind == .image else { return }
            let data = file.data
            let decoded = await Task.detached(priority: .userInitiated) {
                UIImage(data: data)?.preparingThumbnail(of: CGSize(width: 84, height: 84))
            }.value
            guard !Task.isCancelled else { return }
            thumbnail = decoded
        }
    }
}

/// The turn's to-do list over the message box (README §Over the composer, To-dos): a card r16 on
/// SURFACE, the checklist glyph, "To-dos 2/4" (rule R6) and, folded, the item in progress in
/// MUTED, with a chevron that points up while folded. Folded by default; opened, the rows, up to
/// 170 high and then scrolling.
struct TodoPanel: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let todos: [TodoItem]
    @State private var expanded = false

    var body: some View {
        let header = TodoWords.header(todos)
        VStack(alignment: .leading, spacing: 0) {
            Button {
                withAnimation(reduceMotion ? nil : Motion.spring) { expanded.toggle() }
            } label: {
                OverComposerRow(systemImage: "checklist", title: header.title, detail: expanded ? nil : header.current) {
                    DisclosureChevron(open: expanded, foldsUp: true)
                }
            }
            .buttonStyle(.plain)
            .accessibilityValue(expanded ? "Expanded" : "Collapsed")
            if expanded {
                ScrollView {
                    VStack(alignment: .leading, spacing: 6) {
                        ForEach(todos) { TodoRow(todo: $0) }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .frame(maxHeight: 170)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.horizontal, 14)
                .padding(.bottom, 12)
                .transition(.opacity)
            }
        }
        .monoCard(radius: ShapeTokens.workRowRadius)
    }
}

/// One row of the cards over the composer (README §Over the composer): a MUTED glyph, the title in
/// Medium, a MUTED detail on one line, then what trails it; at least 42 high, 9 × 14.
struct OverComposerRow<Trailing: View>: View {
    let systemImage: String
    let title: String
    var detail: String?
    var monoDetail = false
    @ViewBuilder let trailing: () -> Trailing

    var body: some View {
        HStack(spacing: 10) {
            Image(systemName: systemImage)
                .font(AppFont.symbol(.subheadline))
                .foregroundStyle(AppTheme.muted)
                .accessibilityHidden(true)
            Text(title)
                .font(AppFont.ui(.subheadline, .medium).monospacedDigit())
                .foregroundStyle(AppTheme.text)
                .lineLimit(1)
                .fixedSize()
            Text(detail ?? "")
                .font(monoDetail ? AppFont.mono(.caption) : AppFont.subheadline)
                .foregroundStyle(AppTheme.muted)
                .lineLimit(1)
                .frame(maxWidth: .infinity, alignment: .leading)
            trailing()
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 9)
        .frame(minHeight: 42)
        .contentShape(Rectangle())
    }
}

/// Messages waiting behind the running turn (README §Over the composer, Queue): a card with the
/// tray, "1 queued" and the first message in MUTED; a tap opens the queue's sheet.
struct QueuePanel: View {
    @Environment(HermesAppModel.self) private var model
    let ref: SessionRef
    let pending: [PendingSubmission]
    @State private var showing = false

    var body: some View {
        Button {
            guard model.opensSheetsNow else { return }
            showing = true
        } label: {
            OverComposerRow(systemImage: "tray", title: "\(pending.count) queued", detail: pending.first?.text) {
                DisclosureChevron(open: false, foldsUp: true)
            }
        }
        .buttonStyle(.plain)
        .monoCard(radius: ShapeTokens.workRowRadius)
        .accessibilityHint("Shows the queued messages")
        .sheet(isPresented: $showing) {
            QueueSheet(ref: ref)
        }
    }
}

/// The queue as a sheet (README §Over the composer: phones open a sheet with the same rows as
/// desktop's): each message with Steer now (send it into the running turn), Edit and Remove.
private struct QueueSheet: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    let ref: SessionRef
    @State private var editing: PendingSubmission?
    @State private var editText = ""

    var body: some View {
        let pending = model.sessionBox(for: ref)?.queued ?? []
        NavigationStack {
            ScrollView {
                VStack(spacing: 0) {
                    ForEach(Array(pending.enumerated()), id: \.element.id) { index, row in
                        if index > 0 {
                            Rectangle().fill(AppTheme.border).frame(height: 1)
                        }
                        HStack(spacing: 4) {
                            Text(row.text)
                                .font(AppFont.subheadline)
                                .foregroundStyle(AppTheme.text)
                                .lineLimit(2)
                                .frame(maxWidth: .infinity, alignment: .leading)
                            if row.controls.contains("steer") {
                                iconButton("Steer now", "arrow.turn.down.right") {
                                    Task { await model.steerQueued(ref, admissionId: row.admissionId) }
                                }
                            }
                            if row.controls.contains("replace") {
                                iconButton("Edit", "pencil") {
                                    editText = row.text
                                    editing = row
                                }
                            }
                            iconButton("Remove", "xmark") {
                                Task { await model.cancelQueued(ref, admissionId: row.admissionId) }
                            }
                        }
                        .padding(.leading, 12)
                        .padding(.trailing, 4)
                        .frame(minHeight: 52)
                    }
                }
                .background(AppTheme.surfaceAlt, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
                .padding(16)
            }
            .background(AppTheme.surface)
            .navigationTitle("Queued")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
        }
        .presentationDetents([.medium, .large])
        .presentationDragIndicator(.visible)
        .presentationCornerRadius(30)
        .onChange(of: pending.isEmpty) { _, empty in
            if empty { dismiss() }
        }
        .alert("Edit Queued Message", isPresented: Binding(get: { editing != nil }, set: { if !$0 { editing = nil } }), presenting: editing) { row in
            TextField("Message", text: $editText)
            Button("Save") {
                let text = editText
                Task { await model.replaceQueued(ref, admissionId: row.admissionId, text: text) }
            }
            Button("Cancel", role: .cancel) {}
        }
    }

    private func iconButton(_ label: String, _ systemImage: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: systemImage)
                .font(AppFont.symbol(.subheadline))
                .foregroundStyle(AppTheme.muted)
                .frame(width: 44, height: 44)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(label)
    }
}
