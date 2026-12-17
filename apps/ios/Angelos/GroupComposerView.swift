import SwiftUI
import UniformTypeIdentifiers

struct GroupComposerView: View {
    @Environment(HermesAppModel.self) private var model
    @FocusState private var focused: Bool
    @State private var importing = false
    @State private var reading = false
    let ref: GroupRoomRef
    let screen: GroupRoomScreen

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            if let reply = screen.reply {
                HStack {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Replying to \(reply.name)").font(AppFont.ui(.caption, .semibold))
                        if !reply.quote.isEmpty {
                            Text(reply.quote).font(AppFont.caption).foregroundStyle(.secondary).lineLimit(1)
                        }
                    }
                    Spacer()
                    Button("Cancel Reply", systemImage: "xmark.circle") { model.cancelGroupReply() }
                        .labelStyle(.iconOnly)
                        .disabled(screen.composerLocked)
                }
            }
            if screen.restoredPending {
                hint("An unconfirmed send was restored. Retry it before sending another message.")
            }
            if let message = screen.sendHint { hint(message) }
            if !screen.attachments.isEmpty {
                ScrollView(.horizontal) {
                    HStack {
                        ForEach(screen.attachments, id: \.attachmentId) { attachment in
                            HStack {
                                Label(attachment.name, systemImage: "doc")
                                    .lineLimit(1)
                                Button("Remove \(attachment.name)", systemImage: "xmark.circle.fill") {
                                    model.removeGroupAttachment(attachment.attachmentId)
                                }
                                .labelStyle(.iconOnly)
                                .disabled(screen.composerLocked)
                            }
                            .font(AppFont.footnote)
                            .padding(6)
                            .background(.regularMaterial, in: Capsule())
                        }
                    }
                }
                .scrollIndicators(.hidden)
            }
            HStack(alignment: .bottom, spacing: 8) {
                if reading || screen.uploading {
                    ProgressView().frame(width: 44, height: 44).accessibilityLabel("Attaching files")
                } else {
                    Button("Attach Files", systemImage: "paperclip") { importing = true }
                        .labelStyle(.iconOnly)
                        .frame(minWidth: 44, minHeight: 44)
                        .disabled(screen.composerLocked || !model.isConnected(ref.gatewayId)
                                  || !model.groupSupports("groups.attachment.upload", on: ref.gatewayId))
                }
                TextField("Message the group", text: draft, axis: .vertical)
                    .textFieldStyle(.roundedBorder)
                    .lineLimit(1...5)
                    .frame(minHeight: 44)
                    .focused($focused)
                    .disabled(screen.composerLocked)
                Button(screen.pending == nil ? "Send" : "Retry Send",
                       systemImage: screen.pending == nil ? "arrow.up.circle.fill" : "arrow.clockwise.circle.fill") {
                    Task { await model.sendToGroup() }
                }
                .labelStyle(.iconOnly)
                .font(AppFont.title2)
                .frame(minWidth: 44, minHeight: 44)
                .disabled(!screen.canSend || reading || !model.isConnected(ref.gatewayId))
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
        .background(.bar)
        .fileImporter(isPresented: $importing, allowedContentTypes: [.item], allowsMultipleSelection: true, onCompletion: attach)
        .onChange(of: screen.reply) { _, reply in
            if reply != nil, !screen.composerLocked { focused = true }
        }
    }

    private var draft: Binding<String> {
        Binding(get: { model.groupScreen(ref).draft }, set: { model.setGroupDraft($0) })
    }

    private func hint(_ text: String) -> some View {
        Text(text).font(AppFont.footnote).foregroundStyle(.secondary)
    }

    private func attach(_ result: Result<[URL], Error>) {
        switch result {
        case .failure(let error):
            model.lastError = error.localizedDescription
        case .success(let urls):
            reading = true
            Task {
                defer { reading = false }
                let picked = await Task.detached(priority: .userInitiated) { Self.readFiles(urls) }.value
                guard model.groups.open == ref else { return }
                if !picked.errors.isEmpty { model.lastError = picked.errors.joined(separator: "\n") }
                if !picked.files.isEmpty { await model.attachToGroup(picked.files) }
            }
        }
    }

    nonisolated private static func readFiles(_ urls: [URL]) -> (files: [(name: String, data: Data)], errors: [String]) {
        let batch = BoundedFileReader.readBatch(
            urls: urls,
            maxFileBytes: GroupPhoneRules.maxAttachmentBytes,
            maxTotalBytes: ComposerAttachment.maxTotalBytes,
            maxCount: GroupPhoneRules.maxFilesPerPick
        )
        return (batch.files, batch.errors)
    }
}
