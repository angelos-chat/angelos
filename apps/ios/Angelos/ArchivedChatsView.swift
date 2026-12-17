import HermesCore
import SwiftUI

/// Archived Chats (desktop's Settings → Sessions list): every archived chat of each connected
/// gateway and profile, each list with its own loading, error and empty state. A chat can be
/// unarchived, or deleted for good after a question. Ported from the Mac's `ArchivedChatsSheet`;
/// the phone shows it as a screen of the Chats tab.
struct ArchivedChatsView: View {
    @Environment(HermesAppModel.self) private var model

    var body: some View {
        List {
            Group {
                Section {
                    Text("Archived chats are hidden from the list but keep all their messages.")
                        .font(AppFont.footnote)
                        .foregroundStyle(.secondary)
                }
                if model.archivedChatScopes.isEmpty {
                    Text("Connect a gateway to see its archived chats.").foregroundStyle(.secondary)
                }
                ForEach(model.archivedChatScopes, id: \.self) { scope in
                    Section(titled: header(scope)) {
                        ArchivedChatsList(scope: scope)
                    }
                }
            }
            .monoListRows()
        }
        .monoListBackground()
        .navigationTitle("Archived Chats")
        .navigationBarTitleDisplayMode(.inline)
        .refreshable { await model.reloadArchivedChats() }
        .onAppear {
            model.archivedChatsShown = true
            Task { await model.reloadArchivedChats() }
        }
        .onDisappear { model.archivedChatsShown = false }
        .confirmationDialog(
            model.archivedDeletion.map(HermesAppModel.archivedDeletionQuestion) ?? "",
            isPresented: Binding(get: { model.archivedDeletion != nil }, set: { if !$0 { model.archivedDeletion = nil } }),
            titleVisibility: .visible,
            presenting: model.archivedDeletion
        ) { target in
            // The binding clears `archivedDeletion` as the dialog closes, before the task runs, so
            // the target travels with the call.
            Button("Delete Permanently", role: .destructive) { Task { await model.confirmArchivedDeletion(target) } }
            Button("Cancel", role: .cancel) { model.archivedDeletion = nil }
        }
    }

    private func header(_ scope: ProfileScope) -> String {
        let gateway = model.gateway(scope.gatewayId)?.name ?? scope.gatewayId
        return model.archivedChatScopes.count > 1 ? "\(gateway) · \(scope.profile)" : gateway
    }
}

private struct ArchivedChatsList: View {
    @Environment(HermesAppModel.self) private var model
    let scope: ProfileScope

    var body: some View {
        switch model.archivedChats[scope] {
        case .none, .loading:
            Label { Text("Loading archived chats…") } icon: { ProgressView() }
                .foregroundStyle(.secondary)
        case .failed(let message):
            RetryRow(message: "Could not load archived chats: \(message)") {
                Task { await model.loadArchivedChats(scope) }
            }
        case .loaded(let rows):
            if rows.isEmpty {
                Text("Nothing archived").foregroundStyle(.secondary)
            }
            ForEach(rows, id: \.sessionId) { row in
                ArchivedChatRow(scope: scope, row: row)
            }
        }
    }
}

private struct ArchivedChatRow: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.showChat) private var showChat
    let scope: ProfileScope
    let row: SessionSummary

    var body: some View {
        let target = model.archivedChatTarget(row, in: scope)
        let busy = model.busySessions.contains(target.ref)
        Button {
            if let tabId = model.openChat(target.ref, profile: scope.profile, title: row.title) { showChat?(tabId) }
        } label: {
            HStack(alignment: .firstTextBaseline) {
                VStack(alignment: .leading, spacing: 3) {
                    Text(target.title).lineLimit(1)
                    if let preview = row.preview, !preview.isEmpty {
                        Text(preview).font(AppFont.subheadline).foregroundStyle(.secondary).lineLimit(2)
                    }
                    Text(row.messageCount == 1 ? "1 message" : "\(row.messageCount) messages")
                        .font(AppFont.caption)
                        .foregroundStyle(.tertiary)
                }
                Spacer(minLength: 0)
                if busy { ProgressView().controlSize(.small) }
            }
            .contentShape(Rectangle())
        }
        .foregroundStyle(.primary)
        .swipeActions(edge: .trailing, allowsFullSwipe: false) {
            Button("Delete", systemImage: "trash") { model.requestDeleteArchivedChat(row, in: scope) }
                .tint(.red)
            Button("Unarchive", systemImage: "tray.and.arrow.up") { Task { await model.restoreArchivedChat(row, in: scope) } }
                .tint(.indigo)
        }
        .contextMenu {
            Button("Unarchive", systemImage: "tray.and.arrow.up") { Task { await model.restoreArchivedChat(row, in: scope) } }
            Button("Delete Permanently…", systemImage: "trash", role: .destructive) { model.requestDeleteArchivedChat(row, in: scope) }
        }
        .disabled(busy)
    }
}
