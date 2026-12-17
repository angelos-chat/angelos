import HermesCore
import SwiftUI

/// Settings ▸ SSH host keys (Android's `SshHostKeysPane`): the SSH hosts this device trusts, each
/// with its key's type and SHA-256 fingerprint. A swipe or a long press forgets one, once
/// confirmed; its next connection asks to verify the key again.
struct SshHostKeysSettingsView: View {
    @Environment(HermesAppModel.self) private var model
    /// The key the owner asked to forget, until they confirm.
    @State private var forgetting: SshHostKey?

    var body: some View {
        let state = model.settings.hostKeys
        List {
            Group {
                if let error = state.error {
                    Section {
                        Label(error, systemImage: "exclamationmark.triangle")
                            .foregroundStyle(AppTheme.danger)
                            .textSelection(.enabled)
                    }
                }
                if let keys = state.keys, !keys.isEmpty {
                    Section {
                        ForEach(keys, id: \.hostAndPort) { key in
                            SshHostKeyRow(key: key)
                                .swipeActions(edge: .trailing) {
                                    Button("Forget", systemImage: "trash", role: .destructive) { forgetting = key }
                                }
                                .contextMenu {
                                    Button("Forget", systemImage: "trash", role: .destructive) { forgetting = key }
                                }
                        }
                    } footer: {
                        Text("Hosts this device trusts for SSH gateways. Forget one, and its next connection asks you to verify its key again.")
                            .font(AppFont.footnote)
                    }
                }
            }
            .monoListRows()
        }
        .listStyle(.insetGrouped)
        .monoListBackground()
        .overlay {
            if state.error == nil {
                if state.keys == nil {
                    ProgressView()
                } else if state.keys?.isEmpty == true {
                    ContentUnavailableView("No trusted SSH host keys yet", systemImage: "key")
                }
            }
        }
        .navigationTitle(SettingsPageId.sshHostKeys.title)
        .task { model.loadSshHostKeys() }
        .alert(
            "Forget \(forgetting?.hostAndPort ?? "this host")?",
            isPresented: Binding(get: { forgetting != nil }, set: { if !$0 { forgetting = nil } }),
            presenting: forgetting
        ) { key in
            Button("Forget", role: .destructive) { _ = model.forgetSshHostKey(key) }
            Button("Cancel", role: .cancel) {}
        } message: { _ in
            Text("The next connection will ask you to verify its host key again.")
        }
    }
}

/// A pinned host: where, the key's type, and its fingerprint on one line.
private struct SshHostKeyRow: View {
    let key: SshHostKey

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(verbatim: key.hostAndPort)
                .foregroundStyle(AppTheme.text)
            Text(verbatim: key.algorithm)
                .font(AppFont.caption)
                .foregroundStyle(AppTheme.muted)
            Text(verbatim: key.fingerprintSha256)
                .font(AppFont.mono(.caption))
                .foregroundStyle(AppTheme.text)
                .lineLimit(1)
                .truncationMode(.middle)
        }
        .padding(.vertical, 2)
        .accessibilityElement(children: .combine)
    }
}
