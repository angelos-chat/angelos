import SwiftUI

struct GroupRelaySettingsSection: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.scenePhase) private var scenePhase

    var body: some View {
        Section {
            Toggle("Relay messages between gateways", isOn: Binding(
                get: { model.groups.relayEnabled },
                set: { model.setBotRelayEnabled($0) }
            ))
            .task(id: scenePhase == .active && model.groups.relayEnabled) {
                guard scenePhase == .active, model.groups.relayEnabled else { return }
                while !Task.isCancelled {
                    model.refreshBotRelayStatus()
                    try? await Task.sleep(for: .seconds(3))
                }
            }
            if model.groups.relayEnabled {
                if let status = model.groups.relayStatus, status.enabled {
                    Text(GroupPhoneRules.relayStatusLine(status)).font(AppFont.footnote).foregroundStyle(.secondary)
                    if let error = status.lastError {
                        Text(error).font(AppFont.footnote).foregroundStyle(.orange).textSelection(.enabled)
                    }
                } else {
                    Label { Text("Starting relay…") } icon: { ProgressView() }
                        .font(AppFont.footnote)
                        .foregroundStyle(.secondary)
                }
            }
        } footer: {
            Text("Lets bots on different gateways message each other while Angelos runs. Leave it off when Hermes Desktop is relaying the same gateways. A gateway without SSH tickets can relay only for its default bot.")
                .font(AppFont.footnote)
        }
    }
}
