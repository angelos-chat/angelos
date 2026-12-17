import HermesCore
import SwiftUI

/// An SSH gateway's question (`HermesAppModel.sshPrompts`): trust a new host key, forget a changed
/// one, or unlock the private key. It stays up while the answer is tried, so a host key followed
/// by a passphrase reads as one exchange; a connect or an error closes it.
struct SshPromptView: View {
    @Environment(HermesAppModel.self) private var model
    let gatewayId: String
    @State private var passphrase = ""
    @State private var savePassphrase = false
    @State private var busy = false

    private var prompt: HermesAppModel.SshPrompt? { model.sshPrompts[gatewayId] }
    private var gateway: GatewayConfig? { model.gateway(gatewayId) }

    var body: some View {
        NavigationStack {
            Form {
                switch prompt {
                case let .hostKeyUnknown(algorithm, fingerprint):
                    Section {
                        Text("This is the first connection to \(host). Check that the fingerprint below is the host's before you trust it.")
                        fingerprintRow(algorithm: algorithm, fingerprint: fingerprint)
                    } footer: {
                        Text("On the host, \(Text(verbatim: "ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub").font(AppFont.mono(.footnote))) prints it.")
                            .font(AppFont.footnote)
                    }
                    Section {
                        Button("Trust and Connect") {
                            answer(SshAnswers(acceptedFingerprint: fingerprint))
                        }
                    }
                case let .hostKeyChanged(algorithm, fingerprint):
                    Section {
                        Text("\(host) now shows a different key from the one you trusted. Someone may be in the middle of the connection, or the host was set up again.")
                        fingerprintRow(algorithm: algorithm, fingerprint: fingerprint)
                    } footer: {
                        Text("Only forget the old key if you know why it changed. You can then review the new one.")
                            .font(AppFont.footnote)
                    }
                    Section {
                        Button("Forget Old Key", role: .destructive) {
                            run { await model.forgetSshHostKeyAndReconnect(gatewayId: gatewayId) }
                        }
                    }
                case let .passphraseRequired(_, incorrect):
                    Section {
                        SecureField("Passphrase", text: $passphrase)
                            .textContentType(.password)
                            .onSubmit(unlock)
                        Toggle("Remember on this device", isOn: $savePassphrase)
                    } header: {
                        Text("The key for \(host) is locked")
                            .font(AppFont.footnote)
                    } footer: {
                        Group {
                            if incorrect {
                                Text("That passphrase was wrong. Try again.").foregroundStyle(.red)
                            } else {
                                Text("Remembered passphrases stay in this device's Keychain.")
                            }
                        }
                        .font(AppFont.footnote)
                    }
                    Section {
                        Button("Unlock and Connect", action: unlock)
                            .disabled(passphrase.isEmpty)
                    }
                case nil:
                    EmptyView()
                }
            }
            .disabled(busy)
            .navigationTitle(title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { model.cancelSshPrompt(gatewayId: gatewayId) }
                }
                if busy {
                    ToolbarItem(placement: .confirmationAction) { ProgressView() }
                }
            }
        }
        .presentationDetents([.medium, .large])
        .interactiveDismissDisabled()
    }

    private var title: String {
        switch prompt {
        case .hostKeyUnknown: "Trust This Host?"
        case .hostKeyChanged: "Host Key Changed"
        case .passphraseRequired: "Unlock SSH Key"
        case nil: ""
        }
    }

    private var host: String {
        gateway?.sshHost ?? gateway?.name ?? "the host"
    }

    private func fingerprintRow(algorithm: String, fingerprint: String) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            // One line: a wrapped fingerprint gets a hyphen at the break that is not in the key.
            Text(verbatim: fingerprint)
                .font(AppFont.mono(.callout))
                .lineLimit(1)
                .minimumScaleFactor(0.5)
                .textSelection(.enabled)
            Text(algorithm)
                .font(AppFont.caption)
                .foregroundStyle(.secondary)
        }
    }

    private func unlock() {
        guard !passphrase.isEmpty else { return }
        answer(SshAnswers(passphrase: passphrase, savePassphrase: savePassphrase))
        passphrase = ""
    }

    private func answer(_ answers: SshAnswers) {
        run { await model.answerSshPrompt(gatewayId: gatewayId, answers: answers) }
    }

    private func run(_ work: @escaping () async -> Void) {
        busy = true
        Task {
            await work()
            busy = false
        }
    }
}
