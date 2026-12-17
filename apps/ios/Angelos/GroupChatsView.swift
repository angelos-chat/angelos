import HermesCore
import SwiftUI

struct GroupChatsSection: View {
    @Environment(HermesAppModel.self) private var model

    var body: some View {
        let query = model.bots.query.trimmingCharacters(in: .whitespacesAndNewlines)
        let rooms = model.groupListings(matching: query)
        // A gateway whose room list could not be read says so, with Retry, instead of vanishing.
        // Only the gateways the switch lists (`listedGateways`).
        let hosts = model.groupHosts.filter { model.isListed($0.id) }
        let several = model.listedGateways.count > 1
        let failed = hosts.compactMap { host in model.groups.rooms[host.id]?.error.map { (host, $0) } }
        if !rooms.isEmpty || (query.isEmpty && !hosts.isEmpty) {
            Section(titled: "Group Chats") {
                ForEach(rooms) { listing in
                    GroupRoomRow(listing: listing, showsGateway: several)
                }
                if query.isEmpty {
                    ForEach(failed, id: \.0.id) { host, message in
                        RetryRow(message: several ? "\(host.name): \(message)" : message) {
                            Task { await model.refreshGroupRooms(gatewayId: host.id) }
                        }
                    }
                }
                if query.isEmpty, !hosts.isEmpty {
                    Button("New Group Chat", systemImage: "plus") { model.requestNewGroupChat() }
                        .disabled(!model.opensSheetsNow || model.groups.createBusy)
                }
            }
        }
    }
}

private struct GroupRoomRow: View {
    @Environment(HermesAppModel.self) private var model
    @State private var disbanding = false
    let listing: GroupRoomListing
    let showsGateway: Bool

    var body: some View {
        let screen = model.groupScreen(listing.ref)
        NavigationLink(value: ChatRoute.groupRoom(listing.ref)) {
            HStack(spacing: 10) {
                Image(systemName: "person.2.fill")
                    .foregroundStyle(AppTheme.accent)
                    .frame(width: 32)
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 3) {
                    Text(listing.room.name)
                    Text(subtitle)
                        .font(AppFont.subheadline)
                        .foregroundStyle(.secondary)
                }
                Spacer()
                if screen.driver?.pendingActions.isEmpty == false {
                    Image(systemName: "exclamationmark.circle")
                        .foregroundStyle(AppTheme.text)
                        .accessibilityLabel("Needs your attention")
                } else if screen.working {
                    BusyRing(size: 14, label: "Working")
                }
            }
        }
        .contextMenu {
            Button("Disband…", systemImage: "trash", role: .destructive) { disbanding = true }
        }
        .modifier(GroupDisbandQuestion(ref: listing.ref, presented: $disbanding))
    }

    private var subtitle: String {
        let count = listing.room.members.count
        let time = listing.room.updatedAt > 0
            ? RelativeTime.string(for: Date(timeIntervalSince1970: listing.room.updatedAt)) : nil
        return [count == 1 ? "1 bot" : "\(count) bots", showsGateway ? listing.gatewayName : nil, time]
            .compactMap { $0 }
            .joined(separator: " · ")
    }
}

/// The New Group Chat sheet; the room it made opens on `stack`.
struct GroupCreatePresenter: ViewModifier {
    @Environment(HermesAppModel.self) private var model
    @Environment(ShownChats.self) private var navigation
    var stack: String = RootTabKind.chatsStack
    @State private var created: GroupRoomRef?

    func body(content: Content) -> some View {
        content.sheet(isPresented: presenting, onDismiss: openCreatedRoom) {
            GroupCreateSheet { ref in
                created = ref
                model.groups.creating = false
            }
        }
    }

    private var presenting: Binding<Bool> {
        Binding(get: { model.groups.creating }, set: { model.groups.creating = $0 })
    }

    private func openCreatedRoom() {
        guard let ref = created else { return }
        created = nil
        if model.gateway(ref.gatewayId) != nil { navigation.push(.groupRoom(ref), on: stack) }
    }
}

private struct GroupCreateSheet: View {
    @Environment(HermesAppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var hostId = ""
    @State private var picked: Set<String> = []
    @State private var name = ""
    @State private var error: String?
    let created: (GroupRoomRef) -> Void

    private var host: GatewayConfig? {
        let hosts = model.groupHosts
        return hosts.first { $0.id == hostId } ?? hosts.first { $0.isActive } ?? hosts.first
    }

    var body: some View {
        let candidates = host.map { model.groupCandidates(hostId: $0.id) } ?? []
        let chosen = candidates.filter { picked.contains($0.id) }
        NavigationStack {
            Form {
                if let host {
                    Section {
                        if model.groupHosts.count > 1 {
                            Picker("Runs on", selection: Binding(get: { host.id }, set: { hostId = $0 })) {
                                ForEach(model.groupHosts) { gateway in
                                    Text(gateway.name).tag(gateway.id)
                                }
                            }
                        } else {
                            LabeledContent("Runs on", value: host.name)
                        }
                        TextField("Name", text: $name, prompt: Text(chosen.isEmpty
                            ? "Group name" : model.defaultGroupName(chosen, hostId: host.id)))
                    }
                    Section(titled: "Choose Two to Six Bots") {
                        if candidates.isEmpty {
                            Text("No bots are available for this group chat.").foregroundStyle(.secondary)
                        }
                        ForEach(candidates) { bot in
                            Toggle(isOn: selection(for: bot.id)) {
                                HStack(spacing: 10) {
                                    BotAvatar(bot: bot, size: 32)
                                    VStack(alignment: .leading) {
                                        Text(model.botDisplayName(bot))
                                        if bot.gatewayId != host.id {
                                            Text(bot.gatewayName).font(AppFont.caption).foregroundStyle(.secondary)
                                        }
                                    }
                                }
                            }
                            .disabled(chosen.count >= 6 && !picked.contains(bot.id))
                        }
                    }
                } else {
                    Text("Connect a gateway that runs group chats.").foregroundStyle(.secondary)
                }
                if let error { Text(error).foregroundStyle(.red) }
            }
            .scrollDismissesKeyboard(.interactively)
            .disabled(model.groups.createBusy)
            .navigationTitle("New Group Chat")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }.disabled(model.groups.createBusy)
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button(model.groups.createBusy ? "Creating…" : "Create") {
                        guard let host else { return }
                        let name = name
                        Task {
                            do {
                                created(try await model.createGroupRoom(hostId: host.id, name: name, bots: chosen))
                            } catch {
                                self.error = error.hermesMessage
                            }
                        }
                    }
                    .disabled(!(2...6).contains(chosen.count) || model.groups.createBusy)
                }
            }
        }
        .interactiveDismissDisabled(model.groups.createBusy)
        .onChange(of: host?.id) { picked.removeAll() }
    }

    private func selection(for id: String) -> Binding<Bool> {
        Binding(get: { picked.contains(id) }, set: { on in
            if on { picked.insert(id) } else { picked.remove(id) }
        })
    }
}

struct GroupDisbandQuestion: ViewModifier {
    @Environment(HermesAppModel.self) private var model
    let ref: GroupRoomRef
    @Binding var presented: Bool
    var ended: () -> Void = {}

    func body(content: Content) -> some View {
        content.alert("Disband “\(model.groupName(ref))”?", isPresented: $presented) {
            Button("Disband", role: .destructive) {
                Task {
                    if let error = await model.disbandGroup(ref) {
                        model.lastError = error
                    } else {
                        ended()
                    }
                }
            }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("Its bots stop and the group chat ends for everyone. Its history stays on the gateway.")
        }
    }
}
